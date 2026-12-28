use super::*;
use alloc::collections::BTreeMap;
use bare::path;
use read::Archive;

struct Member {
    name: Vec<u8>, leading: usize, link: Vec<u8>, kind: u8, mode: u32, time: sys::Timespec,
    pos: usize, size: usize, end: usize, date_width: usize, skip: bool, identity: Option<Id>, pin: bool,
}
#[derive(Default)]
pub struct Plan {
    list: Listing, items: Vec<Member>, parents: Vec<(usize, Vec<u8>)>, cost: usize,
}

// Retain selected gzip payloads only. Large selections make a second pass after preflight.
#[derive(Default)]
pub struct Capture { bytes: Vec<u8>, next: usize, full: bool }
impl Capture {
    pub fn collect(&mut self, plan: &Plan, base: usize, chunk: &[u8]) {
        if self.full { return; }
        while let Some(m) = plan.items.get(self.next) {
            if m.size != 0 {
                let start = m.pos.saturating_sub(base);
                if start >= chunk.len() { break; }
                let end = m.pos + m.size - base;
                if self.bytes.len() + end - start > CACHE {
                    self.bytes = Vec::new();
                    self.full = true;
                    return;
                }
                if self.bytes.is_empty() { self.bytes.reserve_exact(m.size); }
                self.bytes.extend_from_slice(&chunk[start..end.min(chunk.len())]);
                if end > chunk.len() { break; }
            }
            self.next += 1;
        }
    }
    pub fn finish(self, plan: &mut Plan) -> Option<Vec<u8>> {
        if self.full || self.next != plan.items.len() { return None; }
        let mut at = 0;
        for m in &mut plan.items { m.pos = at; at += m.size; }
        Some(self.bytes)
    }
}

fn clean(mut name: &[u8]) -> Option<&[u8]> {
    while let Some(p) = name.strip_prefix(b"./") { name = p; }
    if name != b"." && name.split(|&c| c == b'/').any(|p| matches!(p, b"" | b".." | b".") || p.len() > 255) { return None; }
    Some(name)
}
fn existing(root: &Fd, name: &[u8]) -> Option<Option<Stat>> {
    match root.beneath(name, PATH, 0) {
        Ok(fd) => {
            let st = fd.stat().ok()?;
            if kind(&st) == DIR { fd.plain()?; }
            Some(Some(st))
        }
        Err(sys::ENOENT) => Some(None),
        Err(_) => None,
    }
}

impl Plan {
    pub fn add(&mut self, f: &Flags, h: &Entry, pos: usize) -> Option<()> {
        let name = stripped(trim(h.name), f.strip);
        if f.op == b'x' && name.is_empty() { return Some(()); }
        if f.op == b't' || f.verbose != 0 {
            self.list.line(f, h);
            if self.list.buf.len() > MAX_PLAN / 2 { return None; }
        }
        if f.op == b't' || f.stdout && h.size == 0 && f.verbose == 0 { return Some(()); }
        let (path, link) = if f.stdout { (name, &b""[..]) } else {
            let path = clean(name)?;
            if path == b"." && h.kind != b'5' || h.mode & 0o6000 != 0 { return None; }
            let link = match h.kind {
                b'1' => clean(stripped(h.link, f.strip))?,
                b'2' => {
                    if h.link.starts_with(b"/") || h.link.split(|&c| c == b'/').any(|p| p == b"..") { return None; }
                    h.link
                }
                _ => &[],
            };
            (path, link)
        };
        self.cost += 192 + name.len() + link.len();
        if self.cost > MAX_PLAN { return None; }
        self.items.push(Member { name: name.to_vec(), leading: name.len() - path.len(), link: link.to_vec(), kind: h.kind, mode: h.mode, time: h.time,
            pos, size: h.size, end: self.list.buf.len(), date_width: self.list.date_width, skip: false, identity: None, pin: false });
        Some(())
    }

    // Account for implicit parents as well as members. Only probe the filesystem above the first missing component.
    pub fn check(&mut self, f: &Flags, root: &Fd) -> Option<()> {
        root.plain()?;
        let mask = unsafe { sys::umask(0o777) };
        unsafe { sys::umask(mask); }
        if mask & 0o300 != 0 { return None; }
        let now = sys::now(0);
        let uid = unsafe { sys::geteuid() };
        let mut paths: BTreeMap<&[u8], (u8, bool, usize)> = BTreeMap::new();
        let mut pins = Vec::new();
        for (i, m) in self.items.iter_mut().enumerate() {
            if !f.touch && (m.time.sec < 0 || (m.time.sec, m.time.nsec) > (now.sec, now.nsec)) { return None; }
            let path = &m.name[m.leading..];
            let mut present = true;
            for (j, _) in path.iter().enumerate().filter(|(_, c)| **c == b'/') {
                let p = &path[..j];
                if let Some(&(k, exists, _)) = paths.get(p) {
                    if k != b'5' { return None; }
                    present = exists;
                } else {
                    if present {
                        match existing(root, p)? {
                            Some(s) if kind(&s) == DIR => {}
                            None => present = false,
                            _ => return None,
                        }
                    }
                    self.cost += p.len() + 96;
                    if self.cost > MAX_PLAN { return None; }
                    if !present { self.parents.push((i, p.to_vec())); }
                    paths.insert(p, (b'5', present, i));
                }
            }
            let old = if present { existing(root, path)? } else { None };
            if let Some(s) = old {
                if f.skip || f.keep && kind(&s) == REG && m.kind == b'0' { m.skip = true; }
                else if kind(&s) != DIR || m.kind != b'5' || s.uid != uid || s.mode & 0o6000 != 0 { return None; }
                else { m.skip = f.keep_dirs || f.keep; }
                m.identity = Some(id(&s));
            }
            if m.kind == b'1' {
                let &(b'0', false, j) = paths.get(m.link.as_slice())? else { return None };
                pins.push(j);
                m.pos = j;
            }
            if paths.insert(path, (m.kind, old.is_some(), i)).is_some() { return None; }
        }
        drop(paths);
        for i in pins { self.items[i].pin = true; }
        Some(())
    }

    pub fn run(&mut self, f: &Flags, root: &Fd, archive: &mut Archive) -> bool {
        if f.op == b't' { return self.list.flush(if f.stdout { 2 } else { 1 }); }
        if self.items.is_empty() { return true; }
        let mask = if f.stdout { 0 } else { unsafe { sys::umask(0) } };
        let mut parents = self.parents.iter().peekable();
        let mut at = 0;
        let mut done = 0;
        let mut conflict = false;
        let mut pending: Option<(Option<Fd>, usize)> = None;
        let mut ok = archive.deliver(|mut data| {
            while done < self.items.len() {
                let i = done;
                let (previous, rest) = self.items.split_at_mut(i);
                let last = rest.len() == 1;
                let m = &mut rest[0];
                if pending.is_none() {
                    if f.verbose != 0 && (f.stdout || m.end - at >= BUFFER || last || f.skip && m.skip
                        || f.verbose > 1 && parents.peek().is_some_and(|(j, _)| *j == i)) {
                        if let Err(e) = sys::write_all(if f.stdout { 2 } else { 1 }, &self.list.buf[at..m.end]) {
                            cli::say(&[b"write error: ", &sys::strerr(e)]);
                            return false;
                        }
                        at = m.end;
                    }
                    while let Some((_, p)) = parents.next_if(|(j, _)| *j == i) {
                        if let Err(e) = mkdir(root, p, 0o777 & !mask) { error(f, p, b"Cannot mkdir", e); return false; }
                        if f.verbose > 1 {
                            let mut line = Vec::new();
                            sys::perms(DIR | 0o777 & !mask, true, &mut line);
                            line.resize(line.len() + m.date_width + 2, b' ');
                            line.extend(b"Creating directory: ");
                            quote_name(f, &m.name[..m.leading + p.len()], &mut line);
                            line.push(b'\n');
                            if sys::write_all(1, &line).is_err() { return false; }
                        }
                    }
                    if m.skip && (f.skip && f.verbose != 0 || f.keep && m.kind != b'5') {
                        if f.keep {
                            let mut name = Vec::new();
                            quote_name(f, &m.name, &mut name);
                            cli::say(&[&name, b": Cannot open: File exists"]);
                            conflict = true;
                        } else { cli::say(&[&m.name, b": skipping existing file"]); }
                    }
                    if f.stdout { pending = Some((None, 0)); }
                    else if !m.skip {
                        if !f.preserve { m.mode &= 0o777 & !mask; }
                        match m.make(root, previous, f.touch) {
                            Ok(Some(fd)) => pending = Some((Some(fd), 0)),
                            Ok(None) => {}
                            Err(e) => { error(f, &m.name, b"Cannot extract", e); return false; }
                        }
                    }
                }
                if let Some((file, offset)) = pending.take() {
                    let out = file.as_ref().map_or(1, |fd| fd.0);
                    let n = match data.copy(m.pos + offset, m.size - offset, out) {
                        Ok(n) => n,
                        Err(e) => { error(f, &m.name, b"Cannot write", e); return false; }
                    };
                    if offset + n < m.size { pending = Some((file, offset + n)); return true; }
                    if let Some(fd) = file {
                        if let Err(e) = m.finish(fd, f.touch) { error(f, &m.name, b"Cannot extract", e); return false; }
                    }
                }
                done += 1;
            }
            true
        }) && done == self.items.len();
        // Child creation changes parent mtimes. Reopen without following links and verify identity before restoring.
        for m in self.items[..done].iter().rev().filter(|m| !f.stdout && m.kind == b'5' && !m.skip) {
            if let Err(e) = m.restore(root, f.touch) { error(f, &m.name, b"Cannot restore directory", e); ok = false; }
        }
        if !f.stdout { unsafe { sys::umask(mask); } }
        ok && !conflict
    }
}
fn mkdir(root: &Fd, name: &[u8], mode: u32) -> Io<()> {
    root.dir(path::dir(name))?.mkdir(path::base(name), mode)
}

impl Member {
    fn make(&mut self, root: &Fd, previous: &[Member], touch: bool) -> Io<Option<Fd>> {
        let fd = match self.kind {
            b'0' => {
                let fd = root.beneath(&self.name, sys::O_WRONLY | sys::O_CREAT | sys::O_EXCL, self.mode)?;
                return Ok(Some(fd));
            }
            b'5' => {
                if self.identity.is_none() {
                    mkdir(root, &self.name, 0o700)?;
                    self.identity = Some(id(&root.dir(&self.name)?.stat()?));
                }
                return Ok(None);
            }
            k => {
                let dir = root.dir(path::dir(&self.name))?;
                let leaf = path::base(&self.name);
                if k == b'1' {
                    let src = root.beneath(&self.link, PATH, 0)?;
                    if previous[self.pos].identity != Some(id(&src.stat()?)) { return Err(116); }
                    src.link(&dir, leaf)?;
                    return Ok(None);
                }
                if k == b'2' { dir.symlink(&self.link, leaf)?; } else { dir.fifo(leaf, self.mode)?; }
                if touch { return Ok(None); }
                let fd = root.beneath(&self.name, PATH | 0o400000, 0)?; // O_NOFOLLOW
                if kind(&fd.stat()?) != if k == b'2' { SYM } else { sys::S_IFIFO } { return Err(116); }
                fd
            }
        };
        self.finish(fd, touch)?;
        Ok(None)
    }
    fn finish(&mut self, fd: Fd, touch: bool) -> Io<()> {
        if self.pin { self.identity = Some(id(&fd.stat()?)); }
        if !touch { fd.mtime(self.time)?; }
        fd.finish()
    }
    fn restore(&self, root: &Fd, touch: bool) -> Io<()> {
        let fd = root.dir(&self.name)?;
        if self.identity != Some(id(&fd.stat()?)) { return Err(116); }
        fd.chmod(self.mode)?;
        if !touch { fd.mtime(self.time)?; }
        Ok(())
    }
}
