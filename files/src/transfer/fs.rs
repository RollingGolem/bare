// All changes below a directory use its open descriptor, even if the directory is renamed.
use super::*;

pub const CWD: i32 = -100;
pub const DIRECTORY: i32 = 0o200000;
pub const PATH: i32 = 0o10000000;
pub const NOFOLLOW: i32 = 0o400000;
pub const NONBLOCK: i32 = 0o4000 | 0o400; // O_NONBLOCK | O_NOCTTY
pub const AT_EMPTY: i32 = 0x1000;
pub const NOREPLACE: u32 = 1;
pub const EXCHANGE: u32 = 2;
pub const SYM: u32 = 0o120000;
pub type Id = (u64, u64);
pub fn id(s: &Stat) -> Id { (s.dev, s.ino) }
pub fn kind(s: &Stat) -> u32 { s.mode & sys::S_IFMT }
pub fn isdir(s: &Stat) -> bool { kind(s) == DIR }
pub fn trim(mut s: &[u8]) -> &[u8] { while s.len() > 1 && s.last() == Some(&b'/') { s = &s[..s.len() - 1]; } s }
pub fn parent(s: &[u8]) -> &[u8] { match rt::memrchr(trim(s), b'/') { None => b".", Some(0) => b"/", Some(k) => trim(&s[..k]) } }
pub fn relative(mut s: &[u8]) -> &[u8] { while s.starts_with(b"/") { s = &s[1..]; } s }
pub fn leaf(s: &[u8]) -> &[u8] { cli::base(trim(s)) }

pub type Io<T> = Result<T, i32>;
pub fn check(r: isize) -> Io<()> { if r < 0 { Err(-r as i32) } else { Ok(()) } }
pub struct Fd(pub i32);
impl Drop for Fd { fn drop(&mut self) { if self.0 >= 0 { unsafe { sys::close(self.0); } } } }
impl Fd {
    pub fn finish(mut self) -> Io<()> { let fd = core::mem::replace(&mut self.0, -1); check(call!(3, fd)) }
    pub fn stat(&self) -> Io<Stat> { sys::do_fstat(self.0).ok_or_else(sys::errno) }
    pub fn chmod(&self, m: u32) -> Io<()> { check(call!(452, self.0, b"\0".as_ptr(), m, AT_EMPTY)) } // fchmodat2
    pub fn chown(&self, u: u32, g: u32) -> Io<()> { check(call!(260, self.0, b"\0".as_ptr(), u, g, AT_EMPTY | 0x100)) }
    pub fn times(&self, s: &Stat) -> Io<()> {
        let t = [s.atime, s.atimensec, s.mtime, s.mtimensec];
        check(call!(280, self.0, b"\0".as_ptr(), t.as_ptr(), AT_EMPTY | 0x100))
    }
    pub fn truncate(&self, n: i64) -> Io<()> { check(call!(77, self.0, n)) }
}

/// One NUL-terminated path, with the suffix relative to dir at off.
#[derive(Clone)]
pub struct Path { pub dir: i32, full: Vec<u8>, off: usize }
impl Path {
    pub fn new(p: &[u8]) -> Self { Self { dir: CWD, full: sys::cstr(p), off: 0 } }
    pub fn child(&self, dir: i32, leaf: &[u8]) -> Self {
        let p = trim(self.name());
        let mut full = Vec::with_capacity(p.len() + leaf.len() + 2);
        full.extend_from_slice(p);
        if !p.ends_with(b"/") { full.push(b'/'); }
        let off = if dir == CWD { 0 } else { full.len() };
        full.extend_from_slice(leaf);
        full.push(0);
        Self { dir, full, off }
    }
    pub fn suffix(&self, s: &[u8]) -> Self {
        let mut v = self.clone();
        v.full.truncate(trim(self.name()).len());
        v.full.extend_from_slice(s);
        v.full.push(0);
        v
    }
    pub fn name(&self) -> &[u8] { &self.full[..self.full.len() - 1] }
    pub fn resolved(&self) -> Option<Self> {
        let mut buf = [0; 4097];
        let p = unsafe { sys::realpath(self.full.as_ptr(), buf.as_mut_ptr()) };
        if p.is_null() { return None; }
        Some(Self::new(&buf[..sys::find_byte(&buf[..4096], 0)?]))
    }
    pub fn q(&self) -> Vec<u8> { named(self.name()) }
    pub fn err(&self, what: &[u8], e: i32) { say(&[what, b" ", &self.q(), b": ", &sys::strerr(e)]) }
    pub fn set_leaf(&mut self, n: usize) { self.off = self.name().len() - n; }
    pub fn rel(&self) -> &[u8] { &self.name()[self.off..] }
    pub fn ptr(&self) -> *const u8 { self.full[self.off..].as_ptr() }
    pub fn stat(&self, follow: bool) -> Io<Stat> { sys::stat_at(self.dir, &self.full[self.off..], follow) }
    pub fn unchanged(&self, old: &Stat, follow: bool) -> Done {
        let now = self.stat(follow).map_err(|e| self.err(b"cannot stat", e))?;
        if (id(&now), now.ctime, now.ctimensec) == (id(old), old.ctime, old.ctimensec) { Ok(()) }
        else { Err(self.err(b"cannot stat", 116)) }
    }
    pub fn open(&self, flags: i32, mode: u32) -> Io<Fd> {
        let r = call!(257, self.dir, self.ptr(), flags | sys::O_CLOEXEC, mode); // openat
        check(r).map(|_| Fd(r as i32))
    }
    pub fn open_dir(&self) -> Io<Fd> { self.open(DIRECTORY | PATH, 0) }
    pub fn beneath(&self) -> Io<Fd> {
        let how = [(DIRECTORY | PATH | sys::O_CLOEXEC) as u64, 0, 0x0c]; // RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS
        let r = call!(437, self.dir, self.ptr(), how.as_ptr(), 24);
        check(r).map(|_| Fd(r as i32))
    }
    pub fn mkdir(&self, m: u32) -> Io<()> { check(call!(258, self.dir, self.ptr(), m)) }
    pub fn unlink(&self) -> Io<()> { check(call!(263, self.dir, self.ptr(), 0)) }
    pub fn rename(&self, to: &Self, flags: u32) -> Io<()> { check(call!(316, self.dir, self.ptr(), to.dir, to.ptr(), flags)) }
    pub fn link(&self, to: &Self, follow: bool) -> Io<()> { check(call!(265, self.dir, self.ptr(), to.dir, to.ptr(), if follow { 0x400 } else { 0 })) }
    pub fn symlink(&self, target: &[u8]) -> Io<()> { check(call!(266, sys::cstr(target).as_ptr(), self.dir, self.ptr())) }
    pub fn readlink(&self, len: i64) -> Io<Vec<u8>> {
        let mut t = Vec::<u8>::with_capacity(if len > 0 { (len as usize).min(4096) + 1 } else { 4096 });
        let n = call!(267, self.dir, self.ptr(), t.as_mut_ptr(), t.capacity());
        check(n)?;
        if n as usize == t.capacity() { return Err(36); }
        unsafe { t.set_len(n as usize); }
        Ok(t)
    }
    pub fn mknod(&self, mode: u32, dev: u64) -> Io<()> { check(call!(259, self.dir, self.ptr(), mode, dev)) }
    pub fn parent(&self) -> Self { let mut p = Self::new(parent(self.rel())); p.dir = self.dir; p }
    pub fn in_cwd(&self) -> bool {
        !matches!((Path::new(b".").stat(true), self.parent().stat(true)), (Ok(a), Ok(b)) if id(&a) != id(&b))
    }
    pub fn same_name(&self, b: &Self) -> bool {
        if leaf(self.name()) != leaf(b.name()) { return false; }
        if self.name() == b.name() { return true; }
        match (self.parent().stat(true), b.parent().stat(true)) { (Ok(a), Ok(b)) => id(&a) == id(&b), _ => true }
    }
    pub fn writable(&self) -> bool { unsafe { sys::faccessat(self.dir, self.ptr(), 2, 0x200) == 0 } }
    /// statx mount IDs distinguish bind mounts even on a single device.
    pub fn mount(&self, follow: bool) -> Option<(u64, u64)> {
        let mut st = [0u64; 32];
        check(call!(332, self.dir, self.ptr(), if follow { 0 } else { 0x100 }, 0x1000, st.as_mut_ptr())).ok()?;
        if st[0] & 0x1000 == 0 { return None; }
        Some((st[17], st[18]))
    }
}

/// Delegate elevated invocations, including processes with file capabilities.
pub fn privileged() -> bool {
    let mut h = [0x20080522u32, 0];
    let mut cap = [0u32; 6];
    (unsafe { sys::geteuid() == 0 || sys::geteuid() != sys::getuid() || sys::getegid() != sys::getgid() })
        || call!(125, h.as_mut_ptr(), cap.as_mut_ptr()) != 0 || cap[0] | cap[1] | cap[3] | cap[4] != 0
}
