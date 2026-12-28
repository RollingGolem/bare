use super::*;
use sys::Timespec;

const TMPFILE: i32 = 0o20200000 | sys::O_RDWR;
const BLOCK: usize = 64 << 10;

pub(super) enum Action {
    Folder(Folder),
    File { src: Fd, size: usize, changed: (i64, i64) },
    Link(Box<[u8]>),
}

struct Entry {
    name: Box<[u8]>, mode: u32, mtime: Option<Timespec>, action: Action,
}

#[derive(Default)]
pub(super) struct Folder {
    pub fd: Option<Fd>,
    pub dirty: bool,
    entries: Vec<Entry>,
}

pub(super) fn regular(dir: &Fd, name: &[u8], s: &Stat) -> Option<Fd> {
    let fd = fs::regular(dir.0, name, true).ok()?;
    stable(&fd, s).then_some(fd)
}

pub(super) fn equal(a: &Fd, b: &Fd, size: usize) -> Io<bool> {
    let n = size.min(BLOCK);
    let mut data = vec![0; 2 * n];
    let (x, y) = data.split_at_mut(n);
    for offset in (0..size).step_by(BLOCK) {
        let len = n.min(size - offset);
        fs::pread(a.0, offset, &mut x[..len])?;
        fs::pread(b.0, offset, &mut y[..len])?;
        if x[..len] != y[..len] { return Ok(false); }
    }
    Ok(true)
}

fn writable(dir: &Fd) -> Option<()> {
    let s = dir.stat().ok()?;
    if s.uid != unsafe { sys::geteuid() } || s.mode & 0o7022 != 0 { return None; }
    dir.plain()
}

impl Folder {
    pub fn existing(fd: Fd) -> Self { Self { fd: Some(fd), ..Self::default() } }

    pub fn add(&mut self, name: &[u8], mode: u32, mtime: Option<Timespec>, action: Action) -> Option<()> {
        let new = match &action {
            Action::Folder(dir) if dir.fd.is_some() => {
                if dir.entries.is_empty() && mtime.is_none() { return Some(()); }
                if !dir.dirty { writable(dir.fd.as_ref()?)?; }
                false
            }
            _ => true,
        };
        if new && !self.dirty {
            if let Some(fd) = &self.fd { writable(fd)?; }
            self.dirty = true;
        }
        self.entries.push(Entry { name: name.into(), mode, mtime, action });
        Some(())
    }

    // Probe the filesystem only after the complete transfer has passed preflight.
    pub fn temporary(&self) -> Option<(i32, Fd)> {
        if self.dirty {
            let parent = self.fd.as_ref()?.0;
            return Some((parent, fs::open(parent, b".", TMPFILE, 0o600).ok()?));
        }
        self.entries.iter().find_map(|e| if let Action::Folder(dir) = &e.action { dir.temporary() } else { None })
    }

    pub fn empty(&self) -> bool { self.entries.is_empty() }

    pub fn write(&self, f: &Flags, first: &mut Option<(i32, Fd)>) -> Io<()> {
        self.apply(self.fd.as_ref().ok_or(116)?, f, first)
    }

    fn apply(&self, parent: &Fd, f: &Flags, first: &mut Option<(i32, Fd)>) -> Io<()> {
        for e in &self.entries {
            let stamp = |fd: &Fd| -> Io<()> {
                if let Some(t) = e.mtime {
                    if matches!(e.action, Action::File { .. }) || f.nanos || fd.stat()?.mtime != t.sec { fd.mtime(t)?; }
                }
                Ok(())
            };
            let leaf = &e.name;
            match &e.action {
                Action::Folder(dir) => {
                    if let Some(fd) = &dir.fd {
                        if fs::id(&parent.dir(leaf)?.stat()?) != fs::id(&fd.stat()?) { return Err(116); }
                        dir.apply(fd, f, first)?;
                        stamp(fd)?;
                    } else {
                        parent.mkdir(leaf, e.mode)?;
                        let fd = parent.dir(leaf)?;
                        let s = fd.stat()?;
                        if s.uid != unsafe { sys::geteuid() } || s.gid != unsafe { sys::getegid() }
                            || s.mode & 0o7777 != e.mode { return Err(116); }
                        let data = fd.beneath(b".", fs::DIRECTORY, 0)?.entries(8192).ok_or(116)?;
                        if source::entries(&data).next().is_some() { return Err(116); }
                        dir.apply(&fd, f, first)?;
                        stamp(&fd)?;
                    }
                }
                Action::File { src, size, changed } => {
                    let fd = match first.take() {
                        Some((p, fd)) if p == parent.0 => fd,
                        _ => fs::open(parent.0, b".", TMPFILE, 0o600)?,
                    };
                    let size = *size;
                    let mut pos = fs::send(src.0, fd.0, 0, size)?;
                    if pos < size {
                        let mut buf = vec![0; BLOCK.min(size-pos)];
                        while pos < size {
                            let n = buf.len().min(size-pos);
                            fs::pread(src.0, pos, &mut buf[..n])?;
                            sys::write_all(fd.0, &buf[..n])?;
                            pos += n;
                        }
                    }
                    if fd.stat()?.size as usize != size || f.checksum && !equal(src, &fd, size)? { return Err(116); }
                    let now = src.stat()?;
                    if now.size as usize != size || *changed != (now.ctime, now.ctimensec) { return Err(116); }
                    fd.chmod(e.mode)?;
                    stamp(&fd)?;
                    // Never unlink or replace a competing name, even after preflight.
                    fd.link(parent, leaf)?;
                    fd.finish()?;
                }
                Action::Link(target) => {
                    parent.symlink(target, leaf)?;
                    if e.mtime.is_some() {
                        let fd = parent.beneath(leaf, PATH | NOFOLLOW, 0)?;
                        let s = fd.stat()?;
                        if kind(&s) != SYM || s.nlink != 1 || s.uid != unsafe { sys::geteuid() }
                            || &*fd.readlink(b"")? != &**target { return Err(116); }
                        stamp(&fd)?;
                    }
                }
            }
        }
        Ok(())
    }
}
