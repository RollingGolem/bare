use super::*;
use crate::Buf;

fn dev(s: &[u8]) -> Option<Device> {
    let mut values = s.split(|&c| c == b':');
    let mut next = || u32::from_str_radix(core::str::from_utf8(values.next()?).ok()?, 16).ok();
    Some([next()?, next()?])
}
fn ids(entries: &[u8]) -> impl Iterator<Item = u32> + '_ {
    sys::entries(entries).filter_map(|(_, _, s)| number(&s[..s.len() - 1]))
}
fn field<'a>(buf: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    buf.split(|&c| c == b'\n').find_map(|s| s.strip_prefix(key).map(<[u8]>::trim_ascii))
}

// The process keys and the first 32 epoll entries fit in one page.
fn read_proc<'a>(buf: &'a mut Buf, path: &[u8]) -> Result<&'a [u8], i32> {
    let fd = crate::open(path)?;
    let data = buf.fill(fd, 4096);
    unsafe { sys::close(fd); }
    data
}

type Locks = BTreeMap<(u32, Key), u8>;

fn locks() -> Option<Locks> {
    let mut table = Locks::new();
    for line in sys::read_file(b"/proc/locks").ok()?.split(|&c| c == b'\n') {
        let mut w = words(line);
        let Some(mode) = w.nth(3) else { continue };
        let mut lock = match mode { b"READ" => b'r', b"WRITE" => b'w', _ => continue };
        let Some(pid) = w.next().and_then(number) else { continue };
        let key = w.next()?;
        let ino = decimal(key.rsplit(|&c| c == b':').next()?)?;
        if w.next()? == b"0" && w.next()? == b"EOF" { lock = lock.to_ascii_uppercase(); }
        table.insert((pid, (dev(key)?, ino)), lock);
    }
    Some(table)
}

fn stat(s: &[u8]) -> Option<(&[u8], u32, u32)> {
    let start = rt::memchr(s, b'(')? + 1;
    let mut depth = 1;
    let n = s[start..].iter().position(|&c| {
        if c == b'(' { depth += 1; }
        if c == b')' { depth -= 1; }
        depth == 0
    })? + start;
    let rest = s[n + 1..].split(|&c| c == b'\n').next()?;
    let mut w = rest.split(|&c| matches!(c, b' ' | b'\t')).filter(|s| !s.is_empty());
    if w.next()? == b"Z" { return None; }
    let id = |s: &[u8]| s.trim_ascii_start().iter().take_while(|c| c.is_ascii_digit())
        .fold(0u32, |n, c| n.wrapping_mul(10).wrapping_add((c - b'0') as u32));
    Some((&s[start..n], id(w.next()?), id(w.next()?)))
}

pub(super) fn run(opts: &mut Options, paths: &mut Paths, out: &mut Report, worker: u32) -> Option<()> {
    let sockets = sockets::Tables::new(&opts.net, paths, &out.fmt);
    let mut scan = Scan { paths, out, worker, locks: None, sockets, info: Buf::new(4096) };
    let direct = opts.direct();
    if let Some(pids) = &direct {
        inspect(&mut scan, opts, pids, true)?;
        // An ANDed user or group ID can still be found outside the PID list.
        if !opts.other_ids_missing() || opts.quiet && !opts.verbose { return Some(()); }
    }
    let pids: Vec<_> = ids(&directory(b"/proc").ok()?)
        .filter(|pid| direct.as_ref().is_none_or(|v| v.binary_search(pid).is_err())).collect();
    inspect(&mut scan, opts, &pids, false)
}

fn inspect(scan: &mut Scan, opts: &mut Options, pids: &[u32], direct: bool) -> Option<()> {
    let mut buf = Buf::new(4096);
    let mut task_buf = Buf::new(if opts.tasks { 4096 } else { 0 });
    let mut base = b"/proc/".to_vec();
    for &pid in pids {
        if pid == scan.worker { continue; }
        base.truncate(6);
        num(&mut base, pid as u64);
        let Ok(st) = metadata(&base, false) else { continue };
        if opts.skip(pid, st.uid) { continue; }
        if direct {
            // /proc/TID also exists but isn't a process in lsof's PID list.
            let Ok(status) = read_proc(&mut buf, &[&*base, b"/status"].concat()) else { continue };
            if number(field(status, b"Tgid:")?)? != pid { continue; }
        }
        let Ok(data) = read_proc(&mut buf, &[&*base, b"/stat"].concat()) else { continue };
        let Some((command, ppid, pgid)) = stat(data) else { continue };
        let p = Process { pid, ppid, pgid, uid: st.uid, command, tid: 0, task: b"" };
        let tasks = if opts.tasks { directory(&[&*base, b"/task"].concat()).ok() } else { None };
        let mut tasks = tasks.iter().flat_map(|list| ids(list)).filter(|&t| t != pid).filter_map(|tid| {
            let mut dir = [&*base, b"/task/", digits(tid as u64, &mut [0; 20]), b"/stat"].concat();
            let (name, ppid, _) = stat(read_proc(&mut task_buf, &dir).ok()?)?;
            dir.truncate(dir.len() - 5);
            Some((tid, ppid, name.to_vec(), dir))
        }).peekable();
        let has_tasks = opts.select_tasks && tasks.peek().is_some();
        let Some((main, all)) = opts.process(&p, has_tasks) else { continue };
        if main { scan.process(opts, &p, &base, all)?; }
        if scan.out.fmt.terse && scan.done(opts, &p) { continue; }
        for (tid, ppid, name, dir) in tasks {
            let p = Process { tid, task: &name, ppid, ..p };
            scan.process(opts, &p, &dir, all || opts.select_tasks && !opts.and)?;
        }
    }
    Some(())
}

struct Scan<'a> {
    paths: &'a mut Paths, out: &'a mut Report, worker: u32, locks: Option<Locks>, info: Buf,
    sockets: sockets::Tables,
}

impl File<'_> {
    fn new(fd: Fd, key: Key) -> Self {
        Self { fd, key, kind: b"REG", raw: None, size: None, links: None, offset: None, flags: None,
            access: b' ', lock: b' ', name: b"", socket: None }
    }

    fn metadata(&mut self, st: &fs::File) {
        self.links = Some(st.links);
        self.kind = match st.mode as u32 & sys::S_IFMT {
            sys::S_IFREG => b"REG", sys::S_IFDIR => b"DIR", sys::S_IFIFO => b"FIFO",
            0o020000 => b"CHR", 0o060000 => b"BLK", 0o120000 => b"LINK", 0o140000 => b"sock",
            _ => b"a_inode",
        };
        if matches!(self.kind, b"CHR" | b"BLK") { self.raw = Some(st.rdev); }
        else if self.kind == b"sock" { self.links = None; }
        else if self.kind != b"FIFO" { self.size = Some(st.size); }
    }

    fn info(&mut self, data: &[u8]) -> Option<()> {
        let flags = u32::from_str_radix(core::str::from_utf8(field(data, b"flags:")?).ok()?, 8).ok()?;
        self.flags = Some(flags);
        self.offset = decimal(field(data, b"pos:")?);
        self.access = match flags & 0x200003 { 0 => b'r', 1 => b'w', _ => b'u' };
        Some(())
    }
}

fn special(name: &mut Vec<u8>, data: &[u8]) {
    if name.starts_with(b"pipe:[") {
        name.truncate(4);
    } else if name.starts_with(b"anon_inode:") {
        name.drain(..11);
        let id = match name.as_slice() {
            b"[eventfd]" => field(data, b"eventfd-id:"),
            b"[pidfd]" => field(data, b"Pid:"),
            b"[eventpoll]" => {
                let mut fds: Vec<u32> = data.split(|&c| c == b'\n').filter_map(|s| number(words(s.strip_prefix(b"tfd:")?).next()?)).take(32).collect();
                if !fds.is_empty() {
                    fds.sort_unstable();
                    name.pop();
                    for (i, &n) in fds.iter().enumerate() { name.push(if i == 0 { b':' } else { b',' }); num(name, n as u64); }
                    if fds.len() == 32 { name.extend(b"..."); }
                    name.push(b']');
                }
                None
            }
            _ => None,
        };
        if let Some(id) = id { name.pop(); name.push(b':'); name.extend(id); name.push(b']'); }
    }
}

impl Scan<'_> {
    fn done(&self, opts: &Options, p: &Process) -> bool {
        self.out.fmt.process_only() && self.out.seen(p) && self.paths.complete() && !opts.net.missing()
    }

    fn denied(&mut self, opts: &Options, p: &Process, all: bool, fd: Fd, link: &[u8]) -> Option<()> {
        let mut f = File::new(fd, ([0; 2], 0));
        if self.out.fmt.silent || !opts.file(&f, all, false, false) { return Some(()); }
        let directory = fd == Fd::Named(b"NOFD");
        f.kind = if directory { b"" } else { b"unknown" };
        let op = if directory { &b"opendir"[..] } else { b"readlink" };
        let message = [link, b" (", op, b": Permission denied)"].concat();
        self.out.file(p, &File { name: &message, ..f })
    }

    fn process(&mut self, opts: &Options, p: &Process, base: &[u8], all: bool) -> Option<()> {
        let sockets = opts.sockets_only(all);
        let maps = !sockets && (!self.paths.complete() || opts.fd(Fd::Named(b"mem"), all) || opts.fd(Fd::Named(b"DEL"), all));
        let mut exe = None;
        let mut link = base.to_vec();
        for (label, path) in [(&b"cwd"[..], &b"/cwd"[..]), (b"rtd", b"/root"), (b"txt", b"/exe")] {
            if sockets { break; }
            let fd = Fd::Named(label);
            if self.paths.complete() && !opts.fd(fd, all) && !(maps && label == b"txt") { continue; }
            link.truncate(base.len()); link.extend(path);
            if opts.proc_only(&self.out.fmt) {
                match path::readlink(&link) {
                    Ok(_) => return self.out.process(p),
                    Err(2 | 3) => continue,
                    Err(13) => { self.denied(opts, p, all, fd, &link)?; continue; }
                    Err(_) => return None,
                }
            }
            let st = match metadata(&link, true) {
                Ok(s) => s, Err(2 | 3) => continue,
                Err(13) => { self.denied(opts, p, all, fd, &link)?; continue; }
                Err(_) => return None,
            };
            let key = (st.dev, st.ino);
            if label == b"txt" { exe = Some(key); }
            let mut f = File::new(fd, key);
            f.metadata(&st);
            self.emit(opts, p, all, f, &link, base)?;
            if self.done(opts, p) { return Some(()); }
        }
        if maps { self.maps(opts, p, base, all, exe)?; }
        if self.done(opts, p) { return Some(()); }
        link.truncate(base.len()); link.extend(b"/fd");
        let n = link.len();
        let direct = opts.direct_fds(all).filter(|_| self.paths.complete() && !opts.fd(Fd::Named(b"NOFD"), all));
        let labels = direct.is_none() && !opts.net.active() && !opts.path_filter() && opts.links.is_none() && self.out.fmt.labels_only();
        let mut visit = |scan: &mut Self, id| {
            let fd = Fd::Number(id);
            if scan.paths.complete() && !opts.net.missing() && !opts.fd(fd, all) { return Some(()); }
            if labels { return scan.out.file(p, &File::new(fd, ([0; 2], 0))); }
            link.truncate(n);
            link.push(b'/');
            num(&mut link, id as u64);
            if sockets {
                // A socket-only search needn't stat unrelated, possibly remote files.
                let mut name = [0u8; 32];
                link.push(0);
                let r = unsafe { rt::call(89, link.as_ptr() as usize, name.as_mut_ptr() as usize, name.len(), 0, 0, 0) };
                link.pop();
                if matches!(r, -2 | -3 | -13) { return Some(()); }
                let Some(ino) = name.get(..r as usize)?.strip_prefix(b"socket:[") else { return Some(()); };
                let mut f = File::new(fd, ([0; 2], decimal(ino.strip_suffix(b"]")?)?));
                f.kind = b"sock";
                return scan.emit(opts, p, all, f, &link, base);
            }
            let st = match metadata(&link, true) { Ok(s) => s, Err(2 | 3 | 13) => return Some(()), Err(_) => return None };
            let mut f = File::new(fd, (st.dev, st.ino));
            f.metadata(&st);
            scan.emit(opts, p, all, f, &link, base)
        };
        if let Some(selected) = direct {
            for id in selected { visit(self, id)?; if self.done(opts, p) { break; } }
        } else {
            let dir = [base, b"/fd"].concat();
            let list = match directory(&dir) {
                Ok(l) => l, Err(2 | 3) => return Some(()),
                Err(13) => return self.denied(opts, p, all, Fd::Named(b"NOFD"), &dir),
                Err(_) => return None,
            };
            for id in ids(&list) { visit(self, id)?; if self.done(opts, p) { break; } }
        }
        Some(())
    }

    fn maps(&mut self, opts: &Options, p: &Process, base: &[u8], all: bool, exe: Option<Key>) -> Option<()> {
        let maps = match sys::read_file(&[base, b"/maps"].concat()) { Ok(b) => b, Err(2 | 3 | 13) => return Some(()), Err(_) => return None };
        let mut seen = BTreeSet::new();
        for mut line in maps.split(|&c| c == b'\n').filter(|s| !s.is_empty()) {
            let mut word = || {
                line = line.trim_ascii_start();
                let n = rt::memchr(line, b' ').unwrap_or(line.len());
                let s = &line[..n];
                line = &line[n..];
                s
            };
            word(); word(); word();
            let d = word();
            let ino = decimal(word())?;
            if ino == 0 { continue; }
            let key = (dev(d)?, ino);
            if Some(key) == exe || !seen.insert(key) { continue; }
            let name = line.trim_ascii_start().split(|&c| c == b'\t').next()?;
            let deleted = name.strip_suffix(b" (deleted)");
            let fd = Fd::Named(if deleted.is_some() { b"DEL" } else { b"mem" });
            if self.paths.complete() && !opts.fd(fd, all) { continue; }
            let mut f = File::new(fd, key);
            f.name = deleted.unwrap_or(name);
            self.emit(opts, p, all, f, b"", base)?;
            if self.done(opts, p) { break; }
        }
        Some(())
    }

    fn emit(&mut self, opts: &Options, p: &Process, all: bool, mut f: File, link: &[u8], base: &[u8]) -> Option<()> {
        let fmt = &self.out.fmt;
        let mapped = f.fd == Fd::Named(b"mem");
        let need_links = mapped && opts.links.is_some();
        let socket = if f.kind == b"sock" {
            let report = !fmt.labels_only() && opts.file(&f, all, false, false);
            self.sockets.lookup(link, f.key.1, &opts.net, report)?
        } else { None };
        let matched = self.paths.select(f.key, socket);
        let target = matched.filter(|n| !n.is_empty());
        let network = socket.is_some_and(|s| opts.net.select(s));
        if !need_links && !opts.file(&f, all, matched.is_some(), network) { return Some(()); }
        let mut note = Vec::new();
        if mapped && (opts.links.is_some() || !fmt.labels_only()) {
            if !f.name.starts_with(b"/") { return None; }
            match metadata(f.name, true) {
                Ok(st) if (st.dev, st.ino) == f.key => f.metadata(&st),
                _ if fmt.silent => (),
                result => {
                    note.extend(target.unwrap_or(f.name));
                    match result {
                        Ok(st) if st.dev != f.key.0 => { note.extend(b" (path dev="); device(&mut note, st.dev); }
                        Ok(st) => { note.extend(b" (path inode="); num(&mut note, st.ino); }
                        Err(e) => { note.extend(b" (stat: "); note.extend(sys::strerr(e)); }
                    }
                    note.push(b')');
                }
            }
            if need_links && !opts.file(&f, all, matched.is_some(), false) { return Some(()); }
        }
        if fmt.process_only() { return self.out.process(p); }
        if fmt.labels_only() { return self.out.file(p, &f); }
        if f.kind == b"sock" { f.kind = socket?.kind(); }
        if socket.is_none() && (fmt.table() || fmt.field(b'l')) {
            if self.locks.is_none() { self.locks = Some(locks()?); }
            if let Some(&lock) = self.locks.as_ref()?.get(&(p.pid, f.key)) {
                f.lock = lock;
                if fmt.table() && f.access == b' ' { f.access = b'-'; }
            }
        }
        let mut info = &b""[..];
        if let Fd::Number(n) = f.fd {
            if fmt.table() && (fmt.offset || fmt.flags != 0 || f.size.is_none() && !fmt.size)
                || fmt.field(b'o') || fmt.field(b'G') || f.kind == b"a_inode" {
                let path = [base, b"/fdinfo/", digits(n as u64, &mut [0; 20])].concat();
                info = match read_proc(&mut self.info, &path) { Ok(b) => b, Err(2 | 3) => return Some(()), Err(_) => return None };
                f.info(info)?;
            } else if fmt.table() || fmt.field(b'a') {
                let st = match metadata(link, false) { Ok(s) => s, Err(2 | 3) => return Some(()), Err(_) => return None };
                f.access = match st.mode & 0o600 { 0o400 => b'r', 0o200 => b'w', _ => b'u' };
            }
        }
        let mut symlink;
        let name = if !note.is_empty() { &note[..] }
        else if let Some(name) = target { name }
        else if socket.is_none() && !link.is_empty() && (fmt.table() || fmt.field(b'n')) {
            symlink = match path::readlink(link) { Ok(b) => b, Err(2 | 3) => return Some(()), Err(_) => return None };
            special(&mut symlink, info);
            &symlink
        } else { f.name };
        self.out.file(p, &File { name, socket, ..f })
    }
}
