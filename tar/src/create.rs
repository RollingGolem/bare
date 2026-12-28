// Inspect before opening output. A named archive becomes visible only after the last padded record.
use super::*;
use alloc::collections::BTreeMap;
use bare::{ids, path};

struct Node {
    name: Vec<u8>, link: Vec<u8>, root: usize, stat: Stat, kind: u8,
}
struct Target { dir: Fd, leaf: Arg, id: Id }
#[derive(Default)]
struct Tree {
    target: Option<Target>, nodes: Vec<Node>, roots: Vec<Fd>, links: BTreeMap<Id, usize>, cost: usize,
    users: ids::Names, groups: ids::Names, self_names: Vec<Vec<u8>>, uid: u32,
}
fn relative(p: &[u8]) -> &[u8] { p.strip_prefix(b"/").unwrap_or(p) }

pub fn run(f: &mut Flags) -> Option<i32> {
    f.strip = 0;
    let target = if f.archive == b"-" {
        if unsafe { sys::isatty(1) } != 0 { return None; }
        None
    } else {
        let dir = open(CWD, path::dir(f.archive), PATH | DIRECTORY, 0).ok()?;
        let leaf = cli::base(f.archive);
        if leaf.is_empty() || !matches!(sys::stat_at(dir.0, &sys::cstr(leaf), false), Err(sys::ENOENT)) { return None; }
        Some(Target { id: id(&dir.stat().ok()?), dir, leaf })
    };
    if !f.numeric && !ids::local(false) { return None; }
    let mut tree = Tree { target, uid: unsafe { sys::geteuid() }, ..Tree::default() };
    tree.roots.push(Fd(CWD));
    for p in &f.dirs {
        tree.roots.push(open(tree.roots.last()?.0, p, PATH | DIRECTORY, 0).ok()?);
    }
    let abs = tree.roots.len();
    if f.files.iter().any(|(name, _)| name.starts_with(b"/")) {
        tree.roots.push(open(CWD, b"/", PATH | DIRECTORY, 0).ok()?);
    }
    for &(name, index) in &f.files {
        if f.excluded(trim(name)) { continue; }
        if name == b"/" || name.starts_with(b"//") || name.split(|&c| c == b'/').any(|p| p == b"..") { return None; }
        let index = if name.starts_with(b"/") { abs } else { index };
        let p = relative(trim(name));
        let parent = tree.roots[index].source_dir(path::dir(p), PATH).ok()?;
        let at = tree.nodes.len();
        tree.visit(f, index, &parent, path::base(p), trim(name).to_vec(), 0)?;
        if name.ends_with(b"/") && tree.nodes[at].kind != b'5' { return None; }
    }
    if tree.target.is_none() {
        let to = id(&sys::do_fstat(1)?);
        if tree.nodes.iter().any(|n| id(&n.stat) == to) { return None; }
    }
    if let Some(n) = tree.nodes.iter().find(|n| n.kind == b'0') {
        regular(tree.roots[n.root].0, relative(&n.name), true).ok()?;
    }
    let out = if let Some(t) = &tree.target {
        open(t.dir.0, b".", 0o20200000 | sys::O_WRONLY, 0o666).ok()? // O_TMPFILE
    } else { Fd(sys::dup_high(1)) };
    if out.0 < 0 { return None; }
    if let Some(input) = f.input {
        if let Err(e) = input.commit_stdin()? { return Some(fatal(f, b"Cannot read", e)); }
    }
    Some(match tree.write(f, &out).and_then(|_| out.finish()) {
        Ok(()) => 0,
        Err(0) => failure(),
        Err(e) => fatal(f, b"Cannot write", e),
    })
}

impl Tree {
    fn visit(&mut self, f: &Flags, root: usize, parent: &Fd, leaf: &[u8], mut name: Vec<u8>, depth: usize) -> Option<()> {
        if depth > 96 || name.len() >= 4095 { return None; }
        let st = sys::stat_at(parent.0, &sys::cstr(leaf), false).ok()?;
        let mut k = match kind(&st) { DIR => b'5', REG => b'0', SYM => b'2', sys::S_IFIFO => b'6', _ => return None };
        if k == b'5' { name.push(b'/'); }
        let mut link = Vec::new();
        if k != b'5' && !f.hard && (st.nlink > 1 || f.files.len() > 1) {
            let first = *self.links.entry(id(&st)).or_insert(self.nodes.len());
            if first < self.nodes.len() { k = b'1'; link = self.nodes[first].name.clone(); }
        }
        if k == b'2' { link = parent.readlink(leaf).ok()?; }
        if k == b'0' && (st.size < 0 || (st.uid != self.uid || st.mode & 0o400 == 0)
            && unsafe { sys::faccessat(parent.0, sys::cstr(leaf).as_ptr(), 4, 0x200) } != 0) { return None; }
        if !f.numeric && (self.users.name(false, f.uid.unwrap_or(st.uid)).is_some_and(|s| s.len() > 31)
            || self.groups.name(true, f.gid.unwrap_or(st.gid)).is_some_and(|s| s.len() > 31)) { return None; }
        if f.ustar && (split(relative(&name)).is_none() || link.len() > 100 || st.size >= 1 << 33
            || !(0..1 << 33).contains(&f.mtime.unwrap_or(st.mtime))
            || f.uid.unwrap_or(st.uid) >= 1 << 21 || f.gid.unwrap_or(st.gid) >= 1 << 21) { return None; }
        self.cost += 256 + name.len() + link.len();
        if self.cost > MAX_PLAN { return None; }
        let index = self.nodes.len();
        self.nodes.push(Node { name, link, root, stat: st, kind: k });
        if k != b'5' { return Some(()); }
        if let Some(t) = self.target.as_ref().filter(|t| t.id == id(&st)) {
            if f.gzip { return None; }
            let path = [self.nodes[index].name.as_slice(), t.leaf].concat();
            if !f.flat && !f.excluded(&path) { self.self_names.push(path); }
        }
        if f.flat { return Some(()); }
        let dir = parent.source_dir(leaf, 0).ok()?;
        if id(&dir.stat().ok()?) != id(&st) { return None; }
        let raw = dir.entries(MAX_PLAN - self.cost)?;
        let mut children: Vec<_> = sys::entries(&raw).map(|(_, _, z)| &z[..z.len() - 1]).filter(|p| !matches!(*p, b"." | b"..")).collect();
        let temporary = raw.capacity() + children.capacity() * core::mem::size_of::<&[u8]>();
        self.cost += temporary;
        if self.cost > MAX_PLAN { return None; }
        if f.sort { children.sort_unstable(); }
        for child in children {
            let path = [self.nodes[index].name.as_slice(), child].concat();
            if !f.excluded(&path) { self.visit(f, root, &dir, child, path, depth + 1)?; }
        }
        self.cost -= temporary;
        Some(())
    }

    fn write(&mut self, f: &Flags, out: &Fd) -> Io<()> {
        let mut stream = Stream {
            tree: self, flags: f, started: sys::now(0),
            writer: Writer { buf: Vec::with_capacity(BUFFER), total: 0 }, list: Listing::default(),
            index: 0, file: None, finished: false, absolute: false, hard: false, offset: 0, error: None, crc: 0,
        };
        if f.gzip {
            sys::write_all(out.0, b"\x1f\x8b\x08\0\0\0\0\0\0\x03")?;
            let mut error = 5;
            zip::Encoder::default().deflate(&mut stream, 6, &mut |b| sys::write_all(out.0, b).map_err(|e| error = e).ok())
                .ok_or(stream.error.unwrap_or(error))?;
            sys::write_all(out.0, &stream.crc.to_le_bytes())?;
            sys::write_all(out.0, &(stream.writer.total as u32).to_le_bytes())?;
        } else {
            while !stream.finished {
                stream.fill(Some(out.0))?;
                stream.writer.flush(out.0)?;
            }
        }
        if let Some(t) = &self.target { out.link(&t.dir, t.leaf)?; }
        Ok(())
    }
}

struct Stream<'a> {
    tree: &'a mut Tree, flags: &'a Flags, started: sys::Timespec, writer: Writer, list: Listing,
    index: usize, file: Option<(Fd, usize)>, finished: bool, absolute: bool, hard: bool,
    offset: usize, error: Option<i32>, crc: u32,
}
impl zip::Input for Stream<'_> {
    fn chunk(&mut self, used: usize, want: usize) -> Option<&[u8]> {
        let buf = &mut self.writer.buf;
        self.crc = bare::crc::Mode::new(false, true).crc32b(self.crc, buf.get(self.offset..self.offset + used)?);
        self.offset += used;
        let left = buf.len() - self.offset;
        if left < want && !self.finished {
            buf.copy_within(self.offset.., 0);
            buf.truncate(left);
            self.offset = 0;
            if let Err(e) = self.fill(None) { self.error = Some(e); return None; }
        }
        self.writer.buf.get(self.offset..)
    }
}

impl Stream<'_> {
    // Plain output can send large payloads directly. Compression pulls the same records in chunks.
    fn fill(&mut self, direct: Option<i32>) -> Io<()> {
        let (tree, f, writer, list) = (&mut self.tree, self.flags, &mut self.writer, &mut self.list);
        let verbose = if tree.target.is_some() { 1 } else { 2 };
        loop {
            if let Some((src, pos)) = self.file.take() {
                let n = &tree.nodes[self.index - 1];
                let size = n.stat.size as usize;
                let at = writer.buf.len();
                let len = (size - pos).min(BUFFER.saturating_sub(at));
                if len != 0 {
                    writer.zeros(len);
                    pread(src.0, pos, &mut writer.buf[at..])?;
                }
                if pos + len < size { self.file = Some((src, pos + len)); return Ok(()); }
                n.same(&src.stat()?)?;
                writer.zeros(padded(size) - size);
            }
            if writer.buf.len() >= BUFFER { return Ok(()); }
            let Some(n) = tree.nodes.get(self.index) else { break };
            self.index += 1;
            let s = &n.stat;
            let name = relative(&n.name);
            let link = if n.kind == b'1' { relative(&n.link) } else { &n.link };
            if !self.absolute && n.name.starts_with(b"/") {
                if !list.flush(verbose) { return Err(0); }
                cli::say(&[b"Removing leading \x60/' from member names"]);
                self.absolute = true;
            }
            let uid = f.uid.unwrap_or(s.uid);
            let gid = f.gid.unwrap_or(s.gid);
            let own_parent = tree.target.as_ref().is_some_and(|t| t.id == id(s));
            let mut h = Entry {
                name, link, kind: n.kind, uid, gid, mode: s.mode & 0o7777,
                user: if f.numeric { b"" } else { tree.users.name(false, uid).unwrap_or_default() },
                group: if f.numeric { b"" } else { tree.groups.name(true, gid).unwrap_or_default() },
                size: if n.kind == b'0' { s.size as usize } else { 0 },
                time: sys::Timespec { sec: f.mtime.unwrap_or(if own_parent { self.started.sec } else { s.mtime }),
                    nsec: if own_parent { self.started.nsec } else { s.mtimensec } },
            };
            writer.member(&h, f);
            if f.verbose > 0 {
                if !f.show { h.name = &n.name; }
                list.line(f, &h);
                if list.buf.len() >= BUFFER && !list.flush(verbose) { return Err(0); }
            }
            if !self.hard && n.kind != b'5' && !f.hard && (s.nlink > 1 || f.files.len() > 1) && n.name.starts_with(b"/") {
                if !list.flush(verbose) { return Err(0); }
                cli::say(&[b"Removing leading \x60/' from hard link targets"]);
                self.hard = true;
            }
            if n.kind == b'0' {
                let src = regular(tree.roots[n.root].0, name, true).map_err(|e| { error(f, name, b"Cannot open", e); 0 })?;
                let mut pos = 0;
                if h.size >= BUFFER / 2 || writer.buf.len() + h.size > BUFFER { n.same(&src.stat()?)?; }
                if let Some(fd) = direct.filter(|_| h.size >= BUFFER / 2) {
                    writer.flush(fd)?;
                    pos = send(src.0, fd, 0, h.size)?;
                    writer.total += pos;
                }
                self.file = Some((src, pos));
            }
        }
        for n in tree.nodes.iter().filter(|n| n.kind == b'5' && !f.flat) {
            let d = tree.roots[n.root].source_dir(trim(relative(&n.name)), PATH)?;
            n.same(&d.stat()?)?;
        }
        for name in &tree.self_names {
            let mut msg = Vec::new();
            quote_name(f, name, &mut msg);
            cli::say(&[&msg, b": archive cannot contain itself; not dumped"]);
        }
        writer.zeros(2 * BLOCK);
        writer.zeros((f.record - writer.total % f.record) % f.record);
        if !list.flush(verbose) { return Err(0); }
        self.finished = true;
        Ok(())
    }
}
impl Node {
    fn same(&self, now: &Stat) -> Io<()> {
        let key = |s: &Stat| (id(s), s.size, s.ctime, s.ctimensec, s.mtime, s.mtimensec);
        if key(&self.stat) == key(now) { return Ok(()); }
        let mut msg = Vec::new();
        escaped(&self.name, &mut msg);
        cli::say(&[&msg, b": file changed as we read it"]);
        Err(0)
    }
}

fn split(name: &[u8]) -> Option<(&[u8], &[u8])> {
    if name.len() <= 100 { return Some((&[], name)); }
    let i = rt::memrchr(&name[..(name.len() - 1).min(156)], b'/')?;
    (name.len() - i <= 101).then_some((&name[..i], &name[i + 1..]))
}
fn put(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    dst[..n].copy_from_slice(&src[..n]);
}
fn octal(field: &mut [u8], mut value: i64) {
    let n = field.len() - 1;
    if value < 0 || value >= 1 << (3 * n) {
        field[0] = if value < 0 { 0xff } else { 0x80 };
        for b in field[1..].iter_mut().rev() { *b = value as u8; value >>= 8; }
    } else {
        for b in field[..n].iter_mut().rev() { *b = b'0' + (value as u8 & 7); value >>= 3; }
    }
}

struct Writer { buf: Vec<u8>, total: usize }
impl Writer {
    fn flush(&mut self, fd: i32) -> Io<()> { sys::write_all(fd, &self.buf)?; self.buf.clear(); Ok(()) }
    fn zeros(&mut self, n: usize) {
        self.buf.resize(self.buf.len() + n, 0);
        self.total += n;
    }
    fn header(&mut self, h: &Entry, ustar: bool) {
        let at = self.buf.len();
        self.zeros(BLOCK);
        let b: &mut [u8; BLOCK] = (&mut self.buf[at..]).try_into().unwrap();
        let (prefix, short) = if ustar { split(h.name).unwrap() } else { (&b""[..], h.name) };
        put(&mut b[..100], short);
        octal(&mut b[100..108], h.mode as i64);
        octal(&mut b[108..116], h.uid as i64);
        octal(&mut b[116..124], h.gid as i64);
        octal(&mut b[124..136], h.size as i64);
        octal(&mut b[136..148], h.time.sec);
        b[156] = h.kind;
        put(&mut b[157..257], h.link);
        b[257..265].copy_from_slice(if ustar { USTAR_MAGIC } else { GNU_MAGIC });
        put(&mut b[265..297], h.user);
        put(&mut b[297..329], h.group);
        put(&mut b[345..500], prefix);
        let sum = checksum(b);
        octal(&mut b[148..155], sum as i64);
        b[155] = b' ';
    }
    fn member(&mut self, h: &Entry, f: &Flags) {
        if !f.ustar {
            for (value, kind) in [(h.link, b'K'), (h.name, b'L')] {
                if value.len() <= 100 { continue; }
                let user: &[u8] = if f.numeric { b"" } else { b"root" };
                self.header(&Entry { name: b"././@LongLink", link: b"", kind, uid: 0, gid: 0, user, group: user,
                    mode: 0o644, time: sys::Timespec::default(), size: value.len() + 1 }, false);
                self.buf.extend_from_slice(value);
                self.total += value.len();
                self.zeros(padded(value.len() + 1) - value.len());
            }
        }
        self.header(h, f.ustar)
    }
}
