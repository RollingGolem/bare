// The system interface (x86-64 Linux), named after the C functions it stands in for, and thin helpers.
use crate::prelude::*;
use crate::{rt, time};
pub use crate::net::connect_to;
pub mod socket;
use core::ffi::{c_void, CStr};
pub type CStr0 = *const u8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Stat {
    pub dev: u64, pub ino: u64, pub nlink: u64, pub mode: u32, pub uid: u32, pub gid: u32, _p: i32,
    pub rdev: u64, pub size: i64, pub blksize: i64, pub blocks: i64,
    pub atime: i64, pub atimensec: i64, pub mtime: i64, pub mtimensec: i64, pub ctime: i64, pub ctimensec: i64, _r: [i64; 3],
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Timeval { pub sec: i64, pub usec: i64 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Timespec { pub sec: i64, pub nsec: i64 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Rusage { pub utime: Timeval, pub stime: Timeval, _r: [i64; 14] }
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Sigaction { handler: usize, flags: u64, restorer: usize, mask: u64 }
pub const SIG_DFL: Sigaction = Sigaction { handler: 0, flags: 0, restorer: 0, mask: 0 };
pub const SIG_IGN: Sigaction = Sigaction { handler: 1, ..SIG_DFL };
impl Sigaction {
    pub fn handler(f: extern "C" fn(i32)) -> Self {
        Self { handler: f as *const () as usize, flags: 0x04000000, restorer: rt::rt_sigreturn as *const () as usize, mask: 0 }
    }
    /// SA_SIGINFO supplies a siginfo_t beginning with signo, errno and code.
    pub fn info(f: extern "C" fn(i32, &[i32; 3], usize)) -> Self {
        Self { handler: f as *const () as usize, flags: 0x04000004, restorer: rt::rt_sigreturn as *const () as usize, mask: 0 }
    }
    pub fn masked(self) -> Self { Self { mask: !0, ..self } }
    pub fn ignored(self) -> bool { self.handler == 1 }
    pub fn defaulted(self) -> bool { self.handler == 0 }
}
#[derive(Clone)]
pub struct Tm { pub sec: i32, pub min: i32, pub hour: i32, pub mday: i32, pub mon: i32, pub year: i32, pub wday: i32, pub yday: i32, pub isdst: i32, pub gmtoff: i64, pub zone: time::Name }
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Pollfd { pub fd: i32, pub events: i16, pub revents: i16 }

macro_rules! sc {
    ($n:expr) => { sc!($n, 0, 0, 0, 0, 0, 0) }; ($n:expr, $a:expr) => { sc!($n, $a, 0, 0, 0, 0, 0) }; ($n:expr, $a:expr, $b:expr) => { sc!($n, $a, $b, 0, 0, 0, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr) => { sc!($n, $a, $b, $c, 0, 0, 0) }; ($n:expr, $a:expr, $b:expr, $c:expr, $d:expr) => { sc!($n, $a, $b, $c, $d, 0, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr, $d:expr, $e:expr, $f:expr) => { rt::ret(rt::call($n, $a as usize, $b as usize, $c as usize, $d as usize, $e as usize, $f as usize)) };
}
/// # Safety
/// Only a single-threaded caller can continue running Rust in the child.
pub unsafe fn fork() -> i32 { sc!(57) as i32 }

/// Like fork, but return a pidfd to the parent without posting SIGCHLD.
/// # Safety
/// Only a single-threaded caller can continue running Rust in the child.
pub unsafe fn fork_pidfd(fd: &mut i32) -> i32 { sc!(56, 0x1000, 0, fd as *mut _, 0, 0, 0) as i32 }
pub fn cancel_on_parent_exit() -> bool { unsafe { sc!(157, 1, 9) == 0 } }
pub fn disable_core_dumps() { unsafe { sc!(157, 4, 0); } }
pub fn event() -> i32 { unsafe { sc!(290, 1, 0x80800) as i32 } }
pub fn new_group() -> i32 { unsafe { sc!(109, 0, 0) as i32 } }
pub fn setsid() -> isize { unsafe { rt::call(112, 0, 0, 0, 0, 0, 0) } }
pub fn claim_terminal() -> isize { unsafe { rt::call(16, 0, 0x540e, 1, 0, 0, 0) } }
pub fn release_memory(pidfd: i32) -> isize { unsafe { rt::call(448, pidfd as usize, 0, 0, 0, 0, 0) } }
pub fn scheduler() -> isize { unsafe { rt::call(145, 0, 0, 0, 0, 0, 0) } }
pub fn getpriority() -> isize { unsafe { rt::call(140, 0, 0, 0, 0, 0, 0) } }
pub fn setpriority(n: i32) -> isize { unsafe { rt::call(141, 0, 0, n as usize, 0, 0, 0) } }
pub fn set_ioprio(who: usize, id: i32, prio: i32) -> i32 { unsafe { sc!(251, who, id, prio) as i32 } }
pub fn get_ioprio(who: usize, id: i32) -> isize { unsafe { rt::call(252, who, id as usize, 0, 0, 0, 0) } }
pub fn get_affinity(pid: i32, set: &mut [u64]) -> isize {
    unsafe { rt::call(204, pid as usize, size_of_val(set), set.as_mut_ptr() as usize, 0, 0, 0) }
}
pub fn set_affinity(pid: i32, set: &[u64]) -> isize {
    unsafe { rt::call(203, pid as usize, size_of_val(set), set.as_ptr() as usize, 0, 0, 0) }
}

pub fn pause() { unsafe { rt::call(34, 0, 0, 0, 0, 0, 0); } }
pub fn nanosleep(t: Timespec) { unsafe { rt::call(35, &t as *const _ as usize, 0, 0, 0, 0, 0); } }
pub fn sleep_realtime(mut left: Timespec) -> Result<(), i32> {
    loop {
        let p = &mut left as *mut _ as usize;
        let n = unsafe { rt::call(230, 0, 0, p, p, 0, 0) };
        if n != -4 { return crate::fs::check(n).map(drop); }
    }
}
pub fn wait_signal(watch: u64, timeout: Option<Timespec>) -> i32 {
    let ts = timeout.as_ref().map_or(0, |t| t as *const _ as usize);
    unsafe { rt::call(128, &watch as *const _ as usize, 0, ts, 8, 0, 0) as i32 }
}

pub struct Timer(i32);
impl Timer {
    pub fn arm(interval: Timespec, first: Timespec) -> Result<Self, i32> {
        let mut id = 0i32;
        let spec = [interval, first];
        crate::fs::check(unsafe { rt::call(222, 1, 0, &mut id as *mut _ as usize, 0, 0, 0) })?;
        let timer = Timer(id);
        crate::fs::check(unsafe { rt::call(223, id as usize, 0, spec.as_ptr() as usize, 0, 0, 0) })?;
        Ok(timer)
    }
}
impl Drop for Timer {
    fn drop(&mut self) { unsafe { rt::call(226, self.0 as usize, 0, 0, 0, 0, 0); } }
}

#[repr(C)]
#[derive(Default)]
pub struct Termios2 { pub flags: [u32; 4], pub line: u8, pub cc: [u8; 19], pub speed: [u32; 2] }
const _: () = assert!(size_of::<Termios2>() == 44);
pub fn termios2(fd: i32, data: &mut Termios2, set: Option<bool>) -> i32 {
    let op = match set { None => 0x802c542a, Some(drain) => 0x402c542b + drain as usize };
    unsafe { rt::call(16, fd as usize, op, data as *mut _ as usize, 0, 0, 0) as i32 }
}

// The ABI takes scalars or borrows a complete buffer for the duration of the call.
#[inline] pub fn close(fd: i32) -> i32 { unsafe { sc!(3, fd) as i32 } }
#[inline] pub fn dup2(a: i32, b: i32) -> i32 { unsafe { sc!(33, a, b) as i32 } }
#[inline] pub fn access(p: &[u8], m: i32) -> i32 { unsafe { sc!(21, terminated(p).as_ptr(), m) as i32 } }
#[inline] pub fn fchdir(fd: i32) -> Result<(), i32> {
    crate::fs::check(unsafe { rt::call(81, fd as usize, 0, 0, 0, 0, 0) }).map(|_| ())
}
#[inline] pub fn chdir(p: &[u8]) -> i32 { unsafe { sc!(80, terminated(p).as_ptr()) as i32 } }
#[inline] pub fn fstat(fd: i32, st: &mut Stat) -> i32 { unsafe { sc!(5, fd, st as *mut _) as i32 } }
#[inline] pub fn seek(fd: i32, off: i64, wh: i32) -> i64 { unsafe { rt::call(8, fd as usize, off as usize, wh as usize, 0, 0, 0) as i64 } }
#[inline] pub fn lseek(fd: i32, off: i64, wh: i32) -> i64 { rt::ret(seek(fd, off, wh) as isize) as i64 }
#[inline] pub fn getpgrp() -> i32 { unsafe { sc!(111) as i32 } }
#[inline] pub fn getsid(pid: i32) -> i32 { unsafe { sc!(124, pid) as i32 } }
#[inline] pub fn getpid() -> i32 { unsafe { sc!(39) as i32 } }
#[inline] pub fn kill(p: i32, s: i32) -> i32 { unsafe { sc!(62, p, s) as i32 } }
#[inline] pub fn uname(buf: &mut [[u8; 65]; 6]) -> i32 { unsafe { sc!(63, buf as *mut _) as i32 } }
#[inline] pub fn umask(m: u32) -> u32 { unsafe { sc!(95, m) as u32 } }
#[inline] pub fn getrlimit(r: i32, l: &mut [u64; 2]) -> i32 { unsafe { sc!(97, r, l as *mut _) as i32 } }
#[inline] pub fn getrusage(w: i32, r: &mut Rusage) -> i32 { unsafe { sc!(98, w, r as *mut _) as i32 } }
#[inline] pub fn getuid() -> u32 { unsafe { sc!(102) as u32 } }
#[inline] pub fn getgid() -> u32 { unsafe { sc!(104) as u32 } }
#[inline] pub fn geteuid() -> u32 { unsafe { sc!(107) as u32 } }
#[inline] pub fn getegid() -> u32 { unsafe { sc!(108) as u32 } }
#[inline] pub fn getppid() -> i32 { unsafe { sc!(110) as i32 } }
#[inline] pub fn setrlimit(r: i32, l: &[u64; 2]) -> i32 { unsafe { sc!(160, r, l as *const _) as i32 } }
#[inline] pub fn clock_gettime(c: i32, t: &mut Timespec) -> i32 { unsafe { sc!(228, c, t as *mut _) as i32 } }
#[inline] pub fn tee(a: i32, b: i32, n: usize, fl: u32) -> isize { unsafe { sc!(276, a, b, n, fl) as isize } }
#[inline] pub fn pipe2(p: &mut [i32; 2], fl: i32) -> i32 { unsafe { sc!(293, p as *mut _, fl) as i32 } }
#[inline] pub fn read(fd: i32, b: &mut [u8]) -> isize { unsafe { sc!(0, fd, b.as_mut_ptr(), b.len()) } }
#[inline] pub fn write(fd: i32, b: &[u8]) -> isize { unsafe { sc!(1, fd, b.as_ptr(), b.len()) } }
#[inline] pub fn poll(p: &mut [Pollfd], t: i32) -> i32 { unsafe { sc!(7, p.as_mut_ptr(), p.len(), t) as i32 } }
impl Pollfd {
    pub fn poll(&mut self, timeout: i32) -> i32 { poll(core::slice::from_mut(self), timeout) }
}
pub fn total_ram() -> Option<usize> { memory().map(|m| m.0) }
/// Bytes in all, and bytes that hold nothing, not even cached files.
pub fn memory() -> Option<(usize, usize)> {
    // Linux x86-64 sysinfo, in units of mem_unit.
    let mut info = [0usize; 14];
    let bytes = |n: usize, unit: usize| n.saturating_mul(unit as u32 as usize);
    (unsafe { sc!(99, info.as_mut_ptr()) } == 0).then(|| (bytes(info[4], info[13]), bytes(info[5], info[13])))
}
pub fn getgroups(g: &mut [u32]) -> i32 { unsafe { sc!(115, g.len(), g.as_mut_ptr()) as i32 } }
pub fn getrandom(b: &mut [u8]) -> isize { unsafe { sc!(318, b.as_mut_ptr(), b.len(), 0) } }
pub fn memfd_create(name: &CStr, flags: u32) -> i32 { unsafe { sc!(319, name.as_ptr(), flags) as i32 } }
pub fn _exit(c: i32) -> ! { loop { unsafe { rt::call(231, c as usize, 0, 0, 0, 0, 0); } } }
pub fn waitpid(pid: i32, st: &mut i32, opt: i32) -> i32 { unsafe { sc!(61, pid, st as *mut _, opt, 0) as i32 } }
/// Only integer operations. Other fcntl commands interpret arg as a pointer.
#[inline]
pub fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32 {
    if !matches!(cmd, 0..=4 | 1030..=1032) { set_errno(22); return -1; }
    unsafe { sc!(72, fd, cmd, arg) as i32 }
}
pub fn stdio_open() -> bool { (0..3).all(|fd| fcntl(fd, F_GETFD, 0) >= 0) }
pub fn open(p: &[u8], fl: i32, mode: u32) -> i32 { unsafe { sc!(2, terminated(p).as_ptr(), fl, mode) as i32 } }
/// Directory-relative open. Returns the descriptor or a negative error number.
pub fn open_at(dir: i32, p: &[u8], flags: i32, mode: u32) -> i32 {
    unsafe { rt::call(257, dir as usize, terminated(p).as_ptr() as usize, flags as usize, mode as usize, 0, 0) as i32 }
}
pub fn unlink_at(dir: i32, p: &[u8], folder: bool) -> i32 {
    unsafe { rt::call(263, dir as usize, terminated(p).as_ptr() as usize, if folder { 0x200 } else { 0 }, 0, 0, 0) as i32 }
}
pub unsafe fn clone(f: extern "C" fn(*mut c_void) -> i32, stack: *mut c_void, flags: i32, arg: *mut c_void) -> i32 { rt::ret(rt::rt_clone(f, stack, flags, arg)) as i32 }
/// Let the kernel resolve a path to an existing file.
pub fn realpath(p: &[u8]) -> Result<Vec<u8>, i32> {
    let fd = crate::fs::open(crate::fs::CWD, p, crate::fs::PATH, 0)?;
    crate::path::readlink(format!("/proc/self/fd/{}", fd.0).as_bytes())
}
pub fn isatty(fd: i32) -> i32 { (tcgetattr(fd, &mut [0; 16]) == 0) as i32 }
/// Linux TIOCGWINSZ and TIOCSWINSZ. Return zero or the negated errno.
#[inline]
pub fn winsize(fd: i32, window: &mut [u16; 4]) -> i32 {
    unsafe { rt::call(16, fd as usize, 0x5413, window.as_mut_ptr() as usize, 0, 0, 0) as i32 }
}
pub fn set_winsize(fd: i32, window: &[u16; 4]) -> i32 {
    unsafe { rt::call(16, fd as usize, 0x5414, window.as_ptr() as usize, 0, 0, 0) as i32 }
}
pub fn tcgetattr(fd: i32, t: &mut [u32; 16]) -> i32 { unsafe { sc!(16, fd, 0x5401, t as *mut _) as i32 } }
pub fn tcsetattr(fd: i32, t: &[u32; 16]) -> i32 { unsafe { sc!(16, fd, 0x5402, t as *const _) as i32 } }
pub fn hostname(b: &mut [u8; 65]) -> &[u8] {
    let mut u = [[0; 65]; 6];
    uname(&mut u);
    let n = find_byte(&u[1], 0).unwrap_or(65);
    b[..n].copy_from_slice(&u[1][..n]);
    &b[..n]
}
pub fn current_umask() -> u32 {
    let old = umask(0o777);
    umask(old);
    old
}
pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_RDWR: i32 = 2;
pub const O_CREAT: i32 = 0o100;
pub const O_EXCL: i32 = 0o200;
pub const O_TRUNC: i32 = 0o1000;
pub const O_APPEND: i32 = 0o2000;
pub const O_CLOEXEC: i32 = 0o2000000;
pub const F_GETFD: i32 = 1;
pub const F_SETFD: i32 = 2;
pub const F_DUPFD: i32 = 0;
pub const F_DUPFD_CLOEXEC: i32 = 1030;
pub const EINTR: i32 = 4;
pub const ENOENT: i32 = 2;
pub const ENOEXEC: i32 = 8;
pub const SIGINT: i32 = 2;
pub const SIGQUIT: i32 = 3;
pub const SIGPIPE: i32 = 13;
pub const SIGCHLD: i32 = 17;
pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFIFO: u32 = 0o010000;

pub fn errno() -> i32 { unsafe { crate::heap::errno().read_volatile() } }
#[cold]
pub fn set_errno(e: i32) { unsafe { crate::heap::errno().write_volatile(e) } }

/// Copies to a NUL-terminated buffer, cutting at an embedded NUL.
pub fn cstr(s: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(match find_byte(s, 0) { Some(n) => &s[..n], None => s });
    v.push(0);
    v
}
pub fn strerr(e: i32) -> Vec<u8> { match crate::tables::ERRORS.get(e as usize) { Some(m) if !m.is_empty() => m.as_bytes().to_vec(), _ => format!("Unknown error {}", e).into_bytes() } }
pub fn find_byte(h: &[u8], c: u8) -> Option<usize> { rt::memchr(h, c) }
pub fn find(h: &[u8], n: &[u8]) -> Option<usize> { rt::memmem(h, n) }
/// Writes everything, retrying short writes. Returns errno on failure.
pub fn write_all(fd: i32, mut b: &[u8]) -> Result<(), i32> {
    while !b.is_empty() {
        let n = write(fd, b);
        if n < 0 {
            let e = errno();
            if e == EINTR { continue; }
            return Err(e);
        }
        b = &b[n as usize..];
    }
    Ok(())
}
/// A single read, preserving EINTR for callers with signal handlers.
pub fn read_once(fd: i32, out: &mut Vec<u8>, limit: usize) -> isize {
    append(fd, None, out, limit)
}
#[inline]
fn append(fd: i32, offset: Option<usize>, out: &mut Vec<u8>, limit: usize) -> isize {
    out.reserve(limit);
    let n = read_spare(fd, offset, &mut out.spare_capacity_mut()[..limit]);
    // read and pread initialize precisely this prefix, avoiding an extra zero-fill.
    if n > 0 { unsafe { out.set_len(out.len() + n as usize); } }
    n
}
pub fn read_spare(fd: i32, offset: Option<usize>, b: &mut [core::mem::MaybeUninit<u8>]) -> isize {
    unsafe { sc!(if offset.is_some() { 17 } else { 0 }, fd, b.as_mut_ptr(), b.len(), offset.unwrap_or(0)) }
}
pub fn read_more(fd: i32, out: &mut Vec<u8>, limit: usize) -> Result<usize, i32> {
    read_more_at(fd, None, out, limit)
}
pub fn read_more_at(fd: i32, offset: Option<usize>, out: &mut Vec<u8>, limit: usize) -> Result<usize, i32> {
    loop {
        let n = append(fd, offset, out, limit);
        if n >= 0 { crate::fs::passed(fd, offset.map(|o| o + n as usize), n as usize); return Ok(n as usize); }
        if errno() != EINTR { return Err(errno()); }
    }
}
pub fn limit(resource: i32) -> Option<u64> {
    let mut pair = [0; 2];
    (getrlimit(resource, &mut pair) == 0).then_some(pair[0])
}
pub(crate) fn terminated(p: &[u8]) -> alloc::borrow::Cow<'_, [u8]> {
    if p.last() == Some(&0) { p.into() } else { cstr(p).into() }
}
pub fn chmod_at(dir: i32, path: &[u8], mode: u32, flags: usize) -> isize {
    unsafe { rt::call(if flags == 0 { 268 } else { 452 }, dir as usize, terminated(path).as_ptr() as usize, mode as usize, flags, 0, 0) }
}
pub fn chown_at(dir: i32, path: &[u8], uid: u32, gid: u32, flags: usize) -> isize {
    unsafe { rt::call(260, dir as usize, terminated(path).as_ptr() as usize, uid as usize, gid as usize, flags, 0) }
}
pub fn fchmod(fd: i32, mode: u32) -> Result<(), i32> {
    crate::fs::check(unsafe { rt::call(91, fd as usize, mode as usize, 0, 0, 0, 0) }).map(drop)
}
pub fn fchown(fd: i32, uid: u32, gid: u32) -> Result<(), i32> {
    crate::fs::check(unsafe { rt::call(93, fd as usize, uid as usize, gid as usize, 0, 0, 0) }).map(drop)
}
pub fn faccessat(dir: i32, path: &[u8], mode: i32, flags: i32) -> i32 {
    unsafe { sc!(if flags == 0 { 269 } else { 439 }, dir, terminated(path).as_ptr(), mode, flags) as i32 }
}
pub fn check_access(path: &[u8], mode: i32) -> Result<(), i32> {
    if access(path, mode) == 0 { Ok(()) } else { Err(errno()) }
}
/// Appends everything readable from fd.
pub fn read_all(fd: i32, out: &mut Vec<u8>) -> Result<(), i32> {
    loop {
        let want = (out.len() / 2).clamp(4096, 1 << 20);
        if read_more(fd, out, want.max(out.capacity() - out.len()))? == 0 { return Ok(()); }
    }
}
pub fn read_file(path: &[u8]) -> Result<Vec<u8>, i32> {
    let fd = open(path, O_RDONLY | O_CLOEXEC, 0);
    if fd < 0 { return Err(errno()); }
    let mut v = Vec::new();
    let r = read_all(fd, &mut v);
    close(fd);
    r.map(|_| v)
}
pub fn do_stat(p: &[u8], follow: bool) -> Option<Stat> {
    let mut st = Stat::default();
    let rc = unsafe { sc!(if follow { 4 } else { 6 }, terminated(p).as_ptr(), &mut st as *mut _) };
    (rc == 0).then_some(st)
}
pub fn do_fstat(fd: i32) -> Option<Stat> {
    let mut st = Stat::default();
    (fstat(fd, &mut st) == 0).then_some(st)
}
#[repr(C)]
#[derive(Default)]
pub struct Fs {
    pub kind: u64, pub size: u64, pub blocks: u64, pub free: u64, pub avail: u64,
    pub files: u64, pub ffree: u64, pub id: u64, pub name_len: u64, pub unit: u64, flags: u64, reserved: [u64; 4],
}

pub fn statmount(id: u64, mask: u64, buf: &mut [u8]) -> isize {
    let req = [24, id, mask];
    unsafe { rt::call(457, req.as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) }
}
pub fn listmount(after: u64, ids: &mut [u64]) -> isize {
    let req = [24u64, u64::MAX, after];
    unsafe { rt::call(458, req.as_ptr() as usize, ids.as_mut_ptr() as usize, ids.len(), 0, 0, 0) }
}

pub fn statfs(path: &[u8]) -> Result<Fs, i32> {
    let mut s = Fs::default();
    let r = unsafe { rt::call(137, cstr(path).as_ptr() as usize, &mut s as *mut _ as usize, 0, 0, 0, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(s) }
}
pub fn fstatfs(fd: i32) -> Result<Fs, i32> {
    let mut s = Fs::default();
    let r = unsafe { rt::call(138, fd as usize, &mut s as *mut _ as usize, 0, 0, 0, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(s) }
}
/// libselinux ignores a read-only mount, even if the process still has a label.
pub fn selinux() -> bool {
    statfs(b"/sys/fs/selinux").is_ok_and(|s| s.kind == 0xf97cff8c && s.flags & 1 == 0)
        && access(b"/etc/selinux/config\0", 0) == 0
}
pub fn is_dir(p: &[u8]) -> bool { do_stat(p, true).map_or(false, |s| s.mode & S_IFMT == S_IFDIR) }
pub fn pipe() -> Option<(i32, i32)> {
    let mut p = [0i32; 2];
    if pipe2(&mut p, O_CLOEXEC) < 0 { return None; }
    // Keep shell-internal descriptors out of the low range scripts use.
    let (r, w) = (high(p[0]), high(p[1]));
    if r < 0 || w < 0 {
        if r >= 0 { close(r); }
        if w >= 0 { close(w); }
        return None;
    }
    Some((r, w))
}
/// Duplicates out of the script's way, at 300 or above unless the descriptor limit is too low.
pub fn dup_high(fd: i32) -> i32 {
    for floor in [300, 10] {
        let n = fcntl(fd, F_DUPFD_CLOEXEC, floor);
        if n >= 0 || !matches!(errno(), 22 | 24) { return n; }
    }
    fcntl(fd, F_DUPFD_CLOEXEC, 3)
}
/// Keep internal descriptors out of stdio even under a tight RLIMIT_NOFILE.
pub fn high(fd: i32) -> i32 {
    if fd >= 300 || fd < 0 { return fd; }
    let n = dup_high(fd);
    if n < 0 {
        if fd >= 3 { return fd; }
        let e = errno();
        close(fd);
        set_errno(e);
        return -1;
    }
    close(fd);
    n
}
pub fn signal_mask(how: usize, set: Option<&u64>) -> Result<u64, i32> {
    let mut old = 0u64;
    let r = unsafe { rt::call(14, how, set.map_or(0, |s| s as *const _ as usize), &mut old as *mut _ as usize, 8, 0, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(old) }
}
fn sigaction(sig: i32, a: Option<&Sigaction>, old: Option<&mut Sigaction>) -> bool {
    let a = a.map_or(core::ptr::null(), core::ptr::from_ref);
    let old = old.map_or(core::ptr::null_mut(), core::ptr::from_mut);
    unsafe { sc!(13, sig, a, old, 8) == 0 }
}
pub fn set_signal(sig: i32, action: Sigaction) -> bool { sigaction(sig, Some(&action), None) }
pub fn replace_signal(sig: i32, action: Sigaction) -> Option<Sigaction> {
    let mut old = SIG_DFL;
    sigaction(sig, Some(&action), Some(&mut old)).then_some(old)
}
pub fn get_signal(sig: i32) -> Sigaction {
    let mut old = SIG_DFL;
    sigaction(sig, None, Some(&mut old));
    old
}
pub fn resolution(clock: i32) -> Result<Timespec, i32> {
    let mut t = Timespec::default();
    crate::fs::check(unsafe { rt::call(229, clock as usize, &mut t as *mut _ as usize, 0, 0, 0, 0) })?;
    Ok(t)
}
pub fn now(clock: i32) -> Timespec {
    let mut t = Timespec::default();
    clock_gettime(clock, &mut t);
    t
}
pub fn cwd() -> Option<Vec<u8>> {
    let mut buf = [0; 4096];
    let n = unsafe { sc!(79, buf.as_mut_ptr(), buf.len()) };
    (n > 0).then(|| buf[..n as usize - 1].to_vec())
}
pub fn getdents(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    crate::fs::check(unsafe { rt::call(217, fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) })
}
/// Visit one buffer at a time. Directory records may have untouched padding.
pub fn visit(dir: &[u8], mut f: impl FnMut(&[u8], u8)) -> Result<(), i32> {
    let fd = crate::fs::open(crate::fs::CWD, dir, crate::fs::DIRECTORY, 0)?;
    let mut buf = vec![0; 32 << 10];
    loop {
        let n = getdents(fd.0, &mut buf)?;
        if n == 0 { return Ok(()); }
        for (_, kind, name) in entries(&buf[..n]) { f(&name[..name.len()-1], kind); }
    }
}
/// A folder's raw entries; on an error, those before it.
pub fn list(fd: i32) -> Result<Vec<u8>, (Vec<u8>, i32)> {
    list_bounded(fd, usize::MAX)
}
pub(crate) fn list_bounded(fd: i32, limit: usize) -> Result<Vec<u8>, (Vec<u8>, i32)> {
    // getdents64 can leave padding untouched even within its returned size.
    let mut l = vec![0; limit.min(4096)];
    let mut at = 0;
    loop {
        if l.len() - at < 512 {
            if limit - at < 512 { l.truncate(at); return Err((l, 75)); }
            l.resize(limit.min(l.len() * 2), 0);
        }
        match getdents(fd, &mut l[at..]) {
            Ok(0) => { l.truncate(at); return Ok(l); }
            Ok(n) => at += n,
            Err(e) => { l.truncate(at); return Err((l, e)); }
        }
    }
}
/// More than 10,000 files are taken by inode where that saves a disk work, as GNU's tools do.
pub fn by_inode(fd: i32, list: &mut Vec<u8>) {
    if fstatfs(fd).is_ok_and(|s| matches!(s.kind, 0x01021994 | 0x6969)) { return; } // tmpfs, nfs
    let mut v: Vec<(u64, usize, usize)> = vec![];
    let mut at = 0;
    while at < list.len() { let n = u16::from_le_bytes([list[at + 16], list[at + 17]]) as usize; v.push((u64::from_le_bytes(list[at..at + 8].try_into().unwrap()), at, n)); at += n; }
    if v.len() <= 10_002 || v.is_sorted_by_key(|e| e.0) { return; }
    v.sort_by_key(|e| e.0);
    *list = v.iter().flat_map(|&(_, at, n)| &list[at..at + n]).copied().collect();
}
/// Their inodes, types and names, which end in a 0 byte.
pub fn entries(l: &[u8]) -> impl Iterator<Item = (u64, u8, &[u8])> {
    let mut i = 0;
    core::iter::from_fn(move || {
        if i >= l.len() { return None; }
        let e = &l[i..];
        let len = u16::from_le_bytes([e[16], e[17]]) as usize;
        i += len;
        let n = &e[19..len];
        Some((u64::from_le_bytes(e[..8].try_into().unwrap()), e[18], &n[..find_byte(n, 0).unwrap() + 1]))
    })
}
/// drwxr-xr-x
pub fn perms(m: u32, known: bool, o: &mut Vec<u8>) {
    o.push(match m & S_IFMT { S_IFREG => b'-', S_IFDIR => b'd', 0o120000 => b'l', S_IFIFO => b'p', 0o140000 => b's', 0o020000 => b'c', 0o060000 => b'b', _ => b'?' });
    if !known { o.extend(b"?????????"); return; }
    for (k, s, x) in [(6, 0o4000, b's'), (3, 0o2000, b's'), (0, 0o1000, b't')] {
        let b = m >> k & 7;
        o.push(if b & 4 != 0 { b'r' } else { b'-' });
        o.push(if b & 2 != 0 { b'w' } else { b'-' });
        o.push(match (b & 1 != 0, m & s != 0) { (true, true) => x, (false, true) => x.to_ascii_uppercase(), (true, false) => b'x', _ => b'-' });
    }
}
#[repr(C)]
#[derive(Default)]
pub struct Statx {
    pub mask: u32, pub blksize: u32, attrs: u64,
    pub links: u32, pub uid: u32, pub gid: u32, pub mode: u16, spare: u16,
    pub ino: u64, pub size: u64, pub blocks: u64, supported: u64,
    pub atime: Timespec, pub birth: Timespec, pub ctime: Timespec, pub mtime: Timespec,
    pub rdev: [u32; 2], pub dev: [u32; 2], pub mount: u64, extra: [u64; 13],
}
const _: () = assert!(size_of::<Statx>() == 256);
pub fn statx_at(dir: i32, path: &[u8], flags: usize, mask: usize) -> Result<Statx, i32> {
    let mut s = Statx::default();
    let r = unsafe { rt::call(332, dir as usize, terminated(path).as_ptr() as usize, flags, mask, &mut s as *mut _ as usize, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(s) }
}
pub fn readlink_at(dir: i32, path: &[u8], buf: &mut [u8]) -> isize {
    unsafe { rt::call(267, dir as usize, terminated(path).as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0) }
}
pub fn listxattr(path: &[u8], follow: bool, buf: &mut [u8]) -> isize {
    unsafe { rt::call(if follow { 194 } else { 195 }, terminated(path).as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) }
}
pub fn getxattr(path: &[u8], follow: bool, key: &[u8], buf: &mut [u8]) -> isize {
    unsafe { rt::call(if follow { 191 } else { 192 }, terminated(path).as_ptr() as usize, terminated(key).as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0) }
}
/// What is at a path from an open folder, or the error.
pub fn stat_at(dir: i32, p0: &[u8], follow: bool) -> Result<Stat, i32> {
    let mut s = Stat::default();
    let p0 = terminated(p0);
    let r = unsafe { rt::call(262, dir as usize, p0.as_ptr() as usize, &mut s as *mut _ as usize, if follow { 0 } else { 0x100 }, 0, 0) }; // newfstatat, AT_SYMLINK_NOFOLLOW
    if r < 0 { Err(-r as i32) } else { Ok(s) }
}
