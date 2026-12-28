use super::*;
use fs::Id;

struct Source<'a> {
    name: &'a [u8], header: Header, file: Option<Fd>, target: Vec<u8>,
}
struct Destination { dir: Fd, leaf: Arg }
#[derive(Default)]
struct Plan<'a> {
    items: Vec<Source<'a>>, order: Vec<usize>, messages: Vec<u8>,
    numbers: BTreeMap<Id, u32>, next: u32, groups: BTreeMap<Id, Vec<usize>>,
}

fn member(mut p: &[u8]) -> &[u8] {
    if p == b"./" { return p; }
    while let Some(mut rest) = p.strip_prefix(b"./") {
        while rest.starts_with(b"/") { rest = &rest[1..]; }
        p = rest;
    }
    p
}

impl<'a> Plan<'a> {
    fn add(&mut self, f: &Flags, root: &Fd, fmt: Format, name: &'a [u8], conflict: Option<Id>) -> Option<()> {
        if name.is_empty() || name.len() >= 4096 || name.contains(&0)
            || traverses(name) || f.relative && name.starts_with(b"/") { return None; }
        let path = if let Some(dest) = &f.pass {
            if name.starts_with(b".") && name[1..].iter().all(|&b| b == b'/') { return Some(()); }
            if dest.len() + name.len() + 1 >= 4096 { return None; }
            let mut p = name;
            while let Some(rest) = p.strip_prefix(b"/") { p = rest; }
            p
        } else {
            let path = member(name);
            if path == b"TRAILER!!!" { return None; }
            path
        };
        let confined = !f.follow && !name.starts_with(b"/");
        let mut file = if confined || f.follow { fs::regular(root.0, name, confined).ok() } else { None };
        let s = if let Some(fd) = &file { fd.stat().ok()? } else { sys::stat_at(root.0, &sys::cstr(name), f.follow).ok()? };
        let id = fs::id(&s);
        if Some(id) == conflict { return None; }
        let kind = fs::kind(&s);
        let mut target = Vec::new();
        let size = match kind {
            REG => {
                if file.is_none() {
                    if confined || f.follow { return None; }
                    let fd = fs::regular(root.0, name, false).ok()?;
                    let st = fd.stat().ok()?;
                    if fs::id(&st) != id || st.size != s.size || st.ctime != s.ctime || st.ctimensec != s.ctimensec { return None; }
                    file = Some(fd);
                }
                u32::try_from(s.size).ok()?
            }
            SYM => {
                target = root.readlink(name).ok()?;
                if target.len() as i64 != s.size { return None; }
                target.shrink_to_fit();
                target.len() as u32
            }
            DIR | FIFO => 0,
            _ => return None,
        };
        let links = if kind == DIR && f.dir_links { 2 } else { s.nlink.try_into().ok()? };
        let ino = if f.renumber || f.pass.is_some() {
            let next = self.next;
            let keep = s.nlink > 1 || kind == DIR && f.pass.is_some();
            let n = if keep { *self.numbers.entry(id).or_insert(next) } else { next };
            if n == next { self.next += 1; }
            n
        } else { s.ino as u32 };
        let header = Header {
            ino, mode: s.mode, links, size, uid: f.uid.unwrap_or(s.uid), gid: f.gid.unwrap_or(s.gid),
            mtime: s.mtime.try_into().ok()?, dev: if f.no_dev { (0, 0) } else { format::device(s.dev) },
            rdev: format::device(s.rdev), check: 0,
        };
        let i = self.items.len();
        self.items.push(Source { name: path, header, file, target });
        if f.pass.is_some() { return Some(()); }
        f.progress(&mut self.messages, name);
        // SVR4 emits the deferred names newest first, followed by the data-bearing link.
        if kind == REG && links > 1 && fmt.modern() {
            let pending = self.groups.entry(id).or_default();
            if pending.len() + 1 < links as usize { pending.push(i); return Some(()); }
            for j in pending.drain(..).rev() {
                self.items[j].header.size = 0;
                self.order.push(j);
            }
        }
        self.order.push(i);
        Some(())
    }

    fn prepare(f: &Flags, root: &Fd, fmt: Format, names: &'a [u8], conflict: Option<Id>) -> Option<Self> {
        let mut plan = Self::default();
        let sep = if f.null { 0 } else { b'\n' };
        for s in names.split_inclusive(|&b| b == sep) {
            if plan.items.len() >= 65536 { return None; }
            plan.add(f, root, fmt, s.strip_suffix(&[sep]).unwrap_or(s), conflict)?;
        }
        let end = plan.order.len();
        for pending in plan.groups.values() {
            for (j, &i) in pending.iter().enumerate() {
                if j != 0 { plan.items[i].header.size = 0; }
                plan.order.push(i);
            }
        }
        plan.order[end..].sort_unstable_by(|a, b| b.cmp(a));
        if fmt == Format::Crc {
            let mut buf = Vec::new();
            for item in &mut plan.items {
                let Some(file) = &item.file else { continue };
                let size = item.header.size as usize;
                for pos in (0..size).step_by(BUFFER) {
                    buf.resize((size - pos).min(BUFFER), 0);
                    fs::pread(file.0, pos, &mut buf).ok()?;
                    item.header.check = item.header.check.wrapping_add(byte_sum(&buf));
                }
            }
        }
        Some(plan)
    }

    fn pass(&self, f: &Flags, dest: &[u8], input: &Input, used: usize) -> Option<Io<()>> {
        let mut tree = extract::Plan::destination(dest, f.dirs, !self.items.is_empty())?;
        if self.numbers.contains_key(&tree.root) { return None; }
        for (i, s) in self.items.iter().enumerate() {
            tree.add(f, Format::Bin, s.header, s.name, &s.target, i, true)?;
        }
        tree.check(f, self.items.iter().filter(|s| s.file.is_some()).count())?;
        let mut buf = Vec::new();
        Some(input.consume(used).and_then(|_| tree.run(f, 0, &mut |out, i, size| {
            let src = self.items[i].file.as_ref().ok_or(5)?.0;
            let mut at = if f.sparse { 0 } else { fs::send(src, out, 0, size)? };
            while at < size {
                buf.resize((size - at).min(BUFFER), 0);
                fs::pread(src, at, &mut buf)?;
                at += buf.len();
                input::write_data(out, &buf, f.sparse, at == size)?;
            }
            Ok(())
        })))
    }

    fn write(&self, fmt: Format, block: usize, fd: i32) -> Io<usize> {
        let mut buf = Vec::with_capacity(BUFFER);
        let mut total = 0;
        for &i in &self.order {
            let item = &self.items[i];
            fmt.write(&item.header, item.name, &mut buf);
            let size = item.header.size as usize;
            let direct = size >= BUFFER;
            if direct || buf.len() >= BUFFER {
                sys::write_all(fd, &buf)?;
                total += buf.len();
                buf.clear();
            }
            if let Some(file) = &item.file {
                let mut sent = if direct { fs::send(file.0, fd, 0, size)? } else { 0 };
                total += sent;
                while sent < size {
                    let n = (size - sent).min(BUFFER);
                    let at = buf.len();
                    buf.resize(at + n, 0);
                    fs::pread(file.0, sent, &mut buf[at..])?;
                    sent += n;
                    if sent < size {
                        sys::write_all(fd, &buf)?;
                        total += buf.len();
                        buf.clear();
                    }
                }
            } else { buf.extend(&item.target); }
            buf.resize(buf.len() + fmt.align(size) - size, 0);
        }
        fmt.write(&Header { links: 1, ..Header::default() }, b"TRAILER!!!", &mut buf);
        let padded = (total + buf.len()).next_multiple_of(block);
        buf.resize(padded - total, 0);
        sys::write_all(fd, &buf)?;
        Ok(padded)
    }
}

pub(super) fn run(f: &Flags, root: &Fd) -> Option<i32> {
    let fmt = f.format.unwrap_or(Format::Bin);
    let (destination, conflict) = if f.pass.is_some() { (None, None) } else if let Some(p) = f.archive {
        let dir = directory(path::dir(p))?;
        let leaf = cli::base(p);
        if leaf.is_empty() || !matches!(sys::stat_at(dir.0, &sys::cstr(leaf), false), Err(sys::ENOENT)) { return None; }
        dir.plain()?;
        // GNU opens a named archive before statting its inputs, changing its parent's mtime.
        let id = fs::id(&dir.stat().ok()?);
        (Some(Destination { dir, leaf }), Some(id))
    } else {
        let s = sys::do_fstat(1)?;
        if unsafe { sys::fcntl(1, 3, 0) } & 3 == 0 { return None; }
        if !matches!(fs::kind(&s), REG | FIFO) && !(fs::kind(&s) == 0o020000 && format::device(s.rdev) == (1, 3)) { return None; }
        (None, Some(fs::id(&s)))
    };
    let mut input = Input::open(None)?;
    if input.same(2) || f.create && destination.is_none() && input.same(1) { return None; }
    input.load_names()?;
    let mut plan = Plan::prepare(f, root, fmt, input.names(), conflict)?;
    let used = input.ready(input.len)?;
    let result = if let Some(dest) = &f.pass { plan.pass(f, dest, &input, used)? } else {
        let out = if let Some(t) = &destination { fs::open(t.dir.0, b".", TMPFILE, 0o666).ok()? } else { Fd(sys::dup_high(1)) };
        if out.0 < 0 { return None; }
        input.consume(used).and_then(|_| {
            let size = plan.write(fmt, f.block, out.0)?;
            if let Some(t) = destination { out.link(&t.dir, t.leaf)?; }
            out.finish()?;
            f.finish(&mut plan.messages, size);
            Ok(())
        })
    };
    Some(match result {
        Ok(()) => 0,
        Err(e) => { cli::say(&[b"write error: ", &sys::strerr(e)]); 2 }
    })
}
