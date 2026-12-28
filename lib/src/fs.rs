//! Owned file descriptors and operations relative to a pinned directory.
use crate::{prelude::*, rt, sys::{self, Stat}};

pub const CWD: i32 = -100;
pub const DIRECTORY: i32 = 0o200000;
pub const PATH: i32 = 0o10000000;
pub const SYM: u32 = 0o120000;
const REGULAR: u64 = 1 << 32; // OPENAT2_REGULAR, rejects devices and pipes at open
const BENEATH: u64 = 0x0d; // RESOLVE_BENEATH | NO_SYMLINKS | NO_XDEV
const AT_EMPTY: usize = 0x1000;
pub type Io<T> = Result<T, i32>;
pub type Id = (u64, u64);
pub fn id(s: &Stat) -> Id { (s.dev, s.ino) }
pub fn kind(s: &Stat) -> u32 { s.mode & sys::S_IFMT }
pub fn check(r: isize) -> Io<usize> { if r < 0 { Err(-r as i32) } else { Ok(r as usize) } }

/// Mirror a buffered pipe without consuming or resizing it. The flag records EOF.
pub fn peek_stdin() -> Option<(Vec<u8>, bool)> {
    peek_pipe(false)
}

/// Snapshot a complete pipe only if all writers have already closed it.
pub fn peek_closed_stdin() -> Option<Vec<u8>> {
    let (data, eof) = peek_pipe(true)?;
    eof.then_some(data)
}

fn peek_pipe(closed: bool) -> Option<(Vec<u8>, bool)> {
    // POLLHUP is final only on an anonymous pipe. A FIFO can acquire new writers.
    if sys::fstatfs(0).ok()?.kind != 0x50495045 { return None; }
    if sys::fcntl(0, 3, 0) & 0o4000 != 0 { return None; }
    let capacity = sys::fcntl(0, 1032, 0); // F_GETPIPE_SZ
    if !(1..=1 << 20).contains(&capacity) { return None; }
    let buffered = || {
        let mut n = 0i32;
        let rc = unsafe { rt::call(16, 0, 0x541b, &mut n as *mut i32 as usize, 0, 0, 0) }; // FIONREAD
        (rc == 0).then_some(n)
    };
    let mut p = sys::Pollfd { fd: 0, events: 1, revents: 0 };
    if p.poll(if closed { 0 } else { -1 }) != 1 { return None; }
    if p.revents & 16 == 0 {
        if closed { return None; }
        // A full pipe can block its writer. Otherwise allow a short burst to finish.
        p.events = 0;
        if buffered()? < capacity && p.poll(2) < 0 { return None; }
    }
    let mut pair = [0; 2];
    if sys::pipe2(&mut pair, sys::O_CLOEXEC) != 0 { return None; }
    let (r, w) = (Fd(pair[0]), Fd(pair[1]));
    if sys::fcntl(w.0, 1032, 0) < capacity && sys::fcntl(w.0, 1031, capacity) < capacity { return None; }
    let n = sys::tee(0, w.0, capacity as usize, 2);
    if n < 0 { return None; }
    drop(w);
    let mut data = vec![0; n as usize];
    if n > 0 && sys::read(r.0, &mut data) != n { return None; }
    let eof = p.revents & 16 != 0 && buffered()? as isize == n;
    Some((data, eof))
}

/// Commit a previous pipe read only while the buffered data still agrees.
pub fn consume_stdin(expected: &[u8]) -> Io<()> {
    let mut buf = [0u8; 8192];
    let mut at = 0;
    while at < expected.len() {
        let limit = (expected.len() - at).min(buf.len());
        let n = sys::read(0, &mut buf[..limit]);
        if n < 0 && sys::errno() == sys::EINTR { continue; }
        if n <= 0 || buf[..n as usize] != expected[at..at + n as usize] { return Err(5); }
        at += n as usize;
    }
    Ok(())
}

/// Bounded batch input. Preflight can still hand off with the original offset.
pub struct Snapshot {
    pub data: Vec<u8>,
    file: Option<(Id, i64, i64, i64)>,
}
impl Snapshot {
    fn stamp(s: &Stat) -> (Id, i64, i64, i64) { (id(s), s.size, s.ctime, s.ctimensec) }

    pub fn read(fd: i32, limit: usize) -> Option<Self> {
        let st = sys::do_fstat(fd)?;
        if fd == 0 && kind(&st) == sys::S_IFIFO {
            let data = peek_closed_stdin()?;
            return (data.len() <= limit).then_some(Self { data, file: None });
        }
        if kind(&st) != sys::S_IFREG || id(&st) == id(&sys::do_fstat(1)?) { return None; }
        let start = usize::try_from(sys::lseek(fd, 0, 1)).ok()?;
        let n = usize::try_from(st.size).ok()?.checked_sub(start)?;
        if n > limit { return None; }
        // Some virtual files report a size of zero even when they supply data.
        let mut data = vec![0; n + 1];
        if read_some(fd, Some(start), &mut data).ok()? != n { return None; }
        data.pop();
        Some(Self { data, file: Some(Self::stamp(&st)) })
    }

    /// None still permits handoff. A read error after starting to drain a pipe does not.
    pub fn commit_stdin(&self) -> Option<Io<()>> {
        let Some(file) = self.file else { return Some(consume_stdin(&self.data)) };
        if Self::stamp(&sys::do_fstat(0)?) != file || sys::lseek(0, 0, 1) != file.1 - self.data.len() as i64 { return None; }
        Some(if sys::lseek(0, file.1, 0) == file.1 { Ok(()) } else { Err(sys::errno()) })
    }
}

pub fn privileged() -> bool {
    let mut h = [0x20080522u32, 0];
    let mut cap = [0u32; 6];
    unsafe {
        sys::geteuid() == 0 || sys::geteuid() != sys::getuid() || sys::getegid() != sys::getgid()
            || rt::call(125, h.as_mut_ptr() as usize, cap.as_mut_ptr() as usize, 0, 0, 0, 0) != 0
            || cap[0] | cap[1] | cap[3] | cap[4] != 0
    }
}

pub struct Fd(pub i32);
impl Drop for Fd {
    fn drop(&mut self) { if self.0 >= 0 { sys::close(self.0); } }
}

pub fn open(dir: i32, path: &[u8], flags: i32, mode: u32) -> Io<Fd> {
    check(sys::open_at(dir, path, flags | sys::O_CLOEXEC, mode) as isize).map(|n| Fd(n as i32))
}
/// A complete getdents64 list for sys::entries.
pub fn entries(path: &[u8], follow: bool) -> Io<Vec<u8>> {
    let dir = open(CWD, path, DIRECTORY | if follow { 0 } else { 0o400000 }, 0)?;
    sys::list(dir.0).map_err(|(_, e)| e)
}
pub fn open2(dir: i32, path: &[u8], flags: u64, mode: u32, resolve: u64) -> Io<Fd> {
    let how = [flags | sys::O_CLOEXEC as u64, mode as u64, resolve];
    let p = sys::cstr(path);
    check(unsafe { rt::call(437, dir as usize, p.as_ptr() as usize, how.as_ptr() as usize, 24, 0, 0) }).map(|n| Fd(n as i32))
}
/// Inspect a name without opening a device or following procfs magic links.
pub fn pin(path: &[u8], flags: i32) -> Io<Fd> {
    open2(CWD, path, (PATH | flags) as u64, 0, 2) // RESOLVE_NO_MAGICLINKS
}
pub fn regular(dir: i32, path: &[u8], confined: bool) -> Io<Fd> {
    open2(dir, path, REGULAR, 0, if confined { 0x0c } else { 0 })
}
/// Open a regular destination without truncating it. A new file must not exist.
pub fn write_regular(parent: &Fd, leaf: &[u8], new: bool, append: bool) -> Io<Fd> {
    let mut flags = sys::O_WRONLY | 0o400000; // O_NOFOLLOW
    if new { flags |= sys::O_CREAT | sys::O_EXCL; }
    if append { flags |= sys::O_APPEND; }
    open2(parent.0, leaf, REGULAR | flags as u64, if new { 0o666 } else { 0 }, BENEATH)
}
/// Pin the regular file already inspected, rejecting a replacement or a borrowed stdio number.
pub fn checked_regular(path: &[u8], expected: &Stat) -> Io<(Fd, Stat)> {
    let file = regular(CWD, path, false)?;
    let now = file.stat()?;
    if file.0 < 3 || id(expected) != id(&now) || now.size < 0 || (expected.size, expected.mode) != (now.size, now.mode) {
        return Err(116);
    }
    Ok((file, now))
}
pub fn root(dirs: &[&[u8]]) -> Io<Fd> {
    let mut base = Fd(CWD);
    for path in dirs { base = open(base.0, path, DIRECTORY | PATH, 0)?; }
    if base.0 == CWD { open(CWD, b".", DIRECTORY | PATH, 0) } else { Ok(base) }
}

impl Fd {
    pub fn finish(mut self) -> Io<()> {
        if sys::close(core::mem::replace(&mut self.0, -1)) == 0 { Ok(()) } else { Err(sys::errno()) }
    }
    pub fn stat(&self) -> Io<Stat> { sys::do_fstat(self.0).ok_or_else(sys::errno) }
    pub fn beneath(&self, name: &[u8], flags: i32, mode: u32) -> Io<Fd> {
        open2(self.0, name, flags as u64, mode, BENEATH)
    }
    pub fn source_dir(&self, name: &[u8], flags: i32) -> Io<Fd> {
        open2(self.0, name, (DIRECTORY | flags) as u64, 0, 0x0c)
    }
    pub fn dir(&self, name: &[u8]) -> Io<Fd> { self.beneath(name, PATH | DIRECTORY, 0) }
    pub fn accessible(&self, mode: i32) -> bool {
        sys::faccessat(self.0, b"\0", mode, AT_EMPTY as i32 | 0x200) == 0 // AT_EACCESS
    }
    pub fn plain(&self) -> Option<()> {
        if !self.accessible(3) { return None; }
        let dir = open(self.0, b".", DIRECTORY, 0).ok()?;
        for key in [b"system.posix_acl_default\0".as_slice(), b"system.posix_acl_access\0"] {
            let r = unsafe { rt::call(193, dir.0 as usize, key.as_ptr() as usize, 0, 0, 0, 0) };
            if !matches!(r, -61 | -95) { return None; }
        }
        Some(())
    }
    pub fn entries(&self, limit: usize) -> Option<Vec<u8>> {
        let mut data = Vec::<u8>::with_capacity(limit.min(8192));
        loop {
            let at = data.len();
            if data.capacity() - at < 512 {
                if limit - at < 512 { return None; }
                data.reserve_exact(limit.min(data.capacity() * 2) - at);
            }
            let n = unsafe { rt::call(217, self.0 as usize, data.as_mut_ptr().add(at) as usize, data.capacity().min(limit) - at, 0, 0, 0) };
            if n == 0 { return Some(data); }
            if n < 0 { return None; }
            unsafe { data.set_len(at + n as usize); }
        }
    }
    pub fn mkdir(&self, leaf: &[u8], mode: u32) -> Io<()> {
        let p = sys::cstr(leaf);
        check(unsafe { rt::call(258, self.0 as usize, p.as_ptr() as usize, mode as usize, 0, 0, 0) }).map(drop)
    }
    pub fn link(&self, parent: &Fd, leaf: &[u8]) -> Io<()> {
        let p = sys::cstr(leaf);
        check(unsafe { rt::call(265, self.0 as usize, c"".as_ptr() as usize, parent.0 as usize, p.as_ptr() as usize, AT_EMPTY, 0) }).map(drop)
    }
    pub fn fifo(&self, leaf: &[u8], mode: u32) -> Io<()> {
        let p = sys::cstr(leaf);
        check(unsafe { rt::call(259, self.0 as usize, p.as_ptr() as usize, (mode | sys::S_IFIFO) as usize, 0, 0, 0) }).map(drop)
    }
    pub fn symlink(&self, target: &[u8], leaf: &[u8]) -> Io<()> {
        let (t, p) = (sys::cstr(target), sys::cstr(leaf));
        check(unsafe { rt::call(266, t.as_ptr() as usize, self.0 as usize, p.as_ptr() as usize, 0, 0, 0) }).map(drop)
    }
    pub fn readlink(&self, leaf: &[u8]) -> Io<Vec<u8>> {
        let mut v = vec![0; 4096];
        let n = check(sys::readlink_at(self.0, leaf, &mut v))?;
        if n == v.len() { return Err(36); }
        v.truncate(n);
        Ok(v)
    }
    pub fn chmod(&self, mode: u32) -> Io<()> {
        check(unsafe { rt::call(452, self.0 as usize, c"".as_ptr() as usize, mode as usize, AT_EMPTY, 0, 0) }).map(drop)
    }
    pub fn chown(&self, uid: u32, gid: u32) -> Io<()> {
        check(unsafe { rt::call(260, self.0 as usize, c"".as_ptr() as usize, uid as usize, gid as usize, AT_EMPTY | 0x100, 0) }).map(drop)
    }
    pub fn truncate(&self, n: i64) -> Io<()> {
        check(unsafe { rt::call(77, self.0 as usize, n as usize, 0, 0, 0, 0) }).map(drop)
    }
    pub fn times(&self, s: &Stat) -> Io<()> { self.set_times([s.atime, s.atimensec, s.mtime, s.mtimensec]) }
    pub fn mtime(&self, t: sys::Timespec) -> Io<()> { self.set_times([0, 0x3ffffffe, t.sec, t.nsec]) } // omit atime
    pub fn set_times(&self, pair: [i64; 4]) -> Io<()> {
        check(unsafe { rt::call(280, self.0 as usize, c"".as_ptr() as usize, pair.as_ptr() as usize, AT_EMPTY | 0x100, 0, 0) }).map(drop)
    }
}

/// Read a prefix, using pread64 for an explicit offset. Retry interrupted calls.
pub fn read_some(fd: i32, offset: Option<usize>, buf: &mut [u8]) -> Io<usize> {
    loop {
        let op = if offset.is_some() { 17 } else { 0 };
        let n = unsafe { rt::call(op, fd as usize, buf.as_mut_ptr() as usize, buf.len(), offset.unwrap_or(0), 0, 0) };
        if n != -4 { return check(n); }
    }
}
pub fn pwrite(fd: i32, offset: usize, data: &[u8]) -> Io<usize> {
    check(unsafe { rt::call(18, fd as usize, data.as_ptr() as usize, data.len(), offset, 0, 0) })
}
pub fn pread(fd: i32, mut offset: usize, mut buf: &mut [u8]) -> Io<()> {
    while !buf.is_empty() {
        let n = read_some(fd, Some(offset), buf)?;
        if n == 0 { return Err(5); }
        buf = &mut buf[n..];
        offset += n;
    }
    Ok(())
}

/// Return the prefix sent in-kernel. The caller copies the rest on unsupported filesystems.
pub fn send(src: i32, dst: i32, mut offset: usize, size: usize) -> Io<usize> {
    let mut done = 0;
    while done < size {
        let n = unsafe { rt::call(40, dst as usize, src as usize, &mut offset as *mut _ as usize, (size - done).min(1 << 30), 0, 0) };
        if n == -4 { continue; }
        if matches!(n, -22 | -38 | -95) { break; }
        if n == 0 { return Err(5); }
        done += check(n)?;
    }
    Ok(done)
}
