// All changes below a directory use its open descriptor, even if the directory is renamed.
use super::*;
use bare::fs as os;

pub use bare::fs::{Fd, CWD, DIRECTORY, PATH, SYM, Id, Io, id, kind, privileged};
pub const NOFOLLOW: i32 = 0o400000;
pub const NONBLOCK: i32 = 0o4000 | 0o400; // O_NONBLOCK | O_NOCTTY
pub const NOREPLACE: u32 = 1;
pub const EXCHANGE: u32 = 2;
pub fn isdir(s: &Stat) -> bool { kind(s) == DIR }
pub fn trim(mut s: &[u8]) -> &[u8] { while s.len() > 1 && s.last() == Some(&b'/') { s = &s[..s.len() - 1]; } s }
pub fn parent(s: &[u8]) -> &[u8] { match rt::memrchr(trim(s), b'/') { None => b".", Some(0) => b"/", Some(k) => trim(&s[..k]) } }
pub fn relative(mut s: &[u8]) -> &[u8] { while s.starts_with(b"/") { s = &s[1..]; } s }
pub fn leaf(s: &[u8]) -> &[u8] { cli::base(trim(s)) }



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
        Some(Self::new(&sys::realpath(&self.full).ok()?))
    }
    pub fn q(&self) -> Vec<u8> { named(self.name()) }
    pub fn err(&self, what: &[u8], e: i32) { say(&[what, b" ", &self.q(), b": ", &sys::strerr(e)]) }
    pub fn set_leaf(&mut self, n: usize) { self.off = self.name().len() - n; }
    pub fn rel(&self) -> &[u8] { &self.name()[self.off..] }
    pub fn path(&self) -> &[u8] { &self.full[self.off..] }
    pub fn stat(&self, follow: bool) -> Io<Stat> { sys::stat_at(self.dir, self.path(), follow) }
    pub fn unchanged(&self, old: &Stat, follow: bool) -> Done {
        let now = self.stat(follow).map_err(|e| self.err(b"cannot stat", e))?;
        if (id(&now), now.ctime, now.ctimensec) == (id(old), old.ctime, old.ctimensec) { Ok(()) }
        else { Err(self.err(b"cannot stat", 116)) }
    }
    pub fn open(&self, flags: i32, mode: u32) -> Io<Fd> { os::open(self.dir, self.path(), flags, mode) }
    pub fn open_dir(&self) -> Io<Fd> { self.open(DIRECTORY | PATH, 0) }
    pub fn beneath(&self) -> Io<Fd> { os::open2(self.dir, self.path(), (DIRECTORY | PATH) as u64, 0, 0x0c) }
    pub fn mkdir(&self, m: u32) -> Io<()> { os::mkdir(self.dir, self.path(), m) }
    pub fn unlink(&self) -> Io<()> { os::unlink(self.dir, self.path(), false) }
    pub fn rename(&self, to: &Self, flags: u32) -> Io<()> { os::rename(self.dir, self.path(), to.dir, to.path(), flags) }
    pub fn link(&self, to: &Self, follow: bool) -> Io<()> { os::link(self.dir, self.path(), to.dir, to.path(), follow) }
    pub fn symlink(&self, target: &[u8]) -> Io<()> { os::symlink(target, self.dir, self.path()) }
    pub fn readlink(&self, len: i64) -> Io<Vec<u8>> {
        let mut t = vec![0; if len > 0 { (len as usize).min(4096) + 1 } else { 4096 }];
        let n = os::check(sys::readlink_at(self.dir, self.path(), &mut t))?;
        if n == t.len() { return Err(36); }
        t.truncate(n);
        Ok(t)
    }
    pub fn mknod(&self, mode: u32, dev: u64) -> Io<()> { os::mknod(self.dir, self.path(), mode, dev) }
    pub fn parent(&self) -> Self { let mut p = Self::new(parent(self.rel())); p.dir = self.dir; p }
    pub fn in_cwd(&self) -> bool {
        !matches!((Path::new(b".").stat(true), self.parent().stat(true)), (Ok(a), Ok(b)) if id(&a) != id(&b))
    }
    pub fn same_name(&self, b: &Self) -> bool {
        if leaf(self.name()) != leaf(b.name()) { return false; }
        if self.name() == b.name() { return true; }
        match (self.parent().stat(true), b.parent().stat(true)) { (Ok(a), Ok(b)) => id(&a) == id(&b), _ => true }
    }
    pub fn writable(&self) -> bool { sys::faccessat(self.dir, self.path(), 2, 0x200) == 0 }
    /// statx mount IDs distinguish bind mounts even on a single device.
    pub fn mount(&self, follow: bool) -> Option<(u64, u64)> {
        let st = sys::statx_at(self.dir, self.path(), if follow { 0 } else { 0x100 }, 0x1000).ok()?;
        (st.mask & 0x1000 != 0).then_some((st.dev[0] as u64 | (st.dev[1] as u64) << 32, st.mount))
    }
}
