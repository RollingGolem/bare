// The system interface (x86-64 Linux), named after the C functions it stands in for, and thin helpers.
use crate::prelude::*;
use crate::{locale, net, rt, time};
pub use crate::net::connect_to;
pub use crate::rt::strlen;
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
pub struct Sigaction { pub handler: usize, pub flags: u64, pub restorer: usize, pub mask: u64 }
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tm { pub sec: i32, pub min: i32, pub hour: i32, pub mday: i32, pub mon: i32, pub year: i32, pub wday: i32, pub yday: i32, pub isdst: i32, pub _p: i32, pub gmtoff: i64, pub zone: usize }
#[repr(C)]
pub struct Dirent { pub ino: u64, pub off: i64, pub reclen: u16, pub typ: u8, pub name: [u8; 256] }
#[repr(C)]
pub struct Passwd { pub name: CStr0, pub passwd: CStr0, pub uid: u32, pub gid: u32, pub gecos: CStr0, pub dir: CStr0, pub shell: CStr0 }
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Pollfd { pub fd: i32, pub events: i16, pub revents: i16 }

macro_rules! syscalls { ($($n:ident($($a:ident: $t:ty),*) -> $r:ty = $nr:expr;)*) => { $(#[inline] pub unsafe fn $n($($a: $t),*) -> $r { sc!($nr $(, $a)*) as $r })* } }
macro_rules! sc {
    ($n:expr) => { sc!($n, 0, 0, 0, 0, 0, 0) }; ($n:expr, $a:expr) => { sc!($n, $a, 0, 0, 0, 0, 0) }; ($n:expr, $a:expr, $b:expr) => { sc!($n, $a, $b, 0, 0, 0, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr) => { sc!($n, $a, $b, $c, 0, 0, 0) }; ($n:expr, $a:expr, $b:expr, $c:expr, $d:expr) => { sc!($n, $a, $b, $c, $d, 0, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr, $d:expr, $e:expr, $f:expr) => { rt::ret(rt::call($n, $a as usize, $b as usize, $c as usize, $d as usize, $e as usize, $f as usize)) };
}
syscalls! {
    close(fd: i32) -> i32 = 3;
    stat(p: CStr0, st: *mut Stat) -> i32 = 4;
    lstat(p: CStr0, st: *mut Stat) -> i32 = 6;
    access(p: CStr0, m: i32) -> i32 = 21;
    dup2(a: i32, b: i32) -> i32 = 33;
    fork() -> i32 = 57;
    execve(p: CStr0, argv: *const CStr0, envp: *const CStr0) -> i32 = 59;
    chdir(p: CStr0) -> i32 = 80;
}

// The ABI takes scalars or borrows a complete buffer for the duration of the call.
#[inline] pub fn fstat(fd: i32, st: &mut Stat) -> i32 { unsafe { sc!(5, fd, st as *mut _) as i32 } }
#[inline] pub fn lseek(fd: i32, off: i64, wh: i32) -> i64 { unsafe { sc!(8, fd, off, wh) as i64 } }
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
pub unsafe fn open(p: CStr0, fl: i32, mode: u32) -> i32 { sc!(2, p, fl, mode) as i32 }
pub unsafe fn clone(f: extern "C" fn(*mut c_void) -> i32, stack: *mut c_void, flags: i32, arg: *mut c_void) -> i32 { rt::ret(rt::rt_clone(f, stack, flags, arg)) as i32 }
pub unsafe fn getcwd(b: *mut u8, n: usize) -> *mut u8 { if sc!(79, b, n) < 0 { core::ptr::null_mut() } else { b } }
/// Let the kernel resolve a path to an existing file.
pub fn realpath(p: &[u8]) -> Result<Vec<u8>, i32> {
    let fd = crate::fs::open(crate::fs::CWD, p, crate::fs::PATH, 0)?;
    crate::path::readlink(format!("/proc/self/fd/{}", fd.0).as_bytes())
}
pub unsafe fn sigaction(s: i32, a: *const Sigaction, o: *mut Sigaction) -> i32 { sc!(13, s, a, o, 8) as i32 }
pub fn isatty(fd: i32) -> i32 { (tcgetattr(fd, &mut [0; 16]) == 0) as i32 }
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
/// Only TZ matters to this library: programs get their environment from the shell's own variables.
pub unsafe fn setenv(_tz: CStr0, v: CStr0, _o: i32) -> i32 { time::set_tz(Some(from_c(v))); 0 }
pub unsafe fn unsetenv(_tz: CStr0) -> i32 { time::set_tz(None); 0 }
pub unsafe fn tzset() {}
pub unsafe fn localtime_r(t: *const i64, tm: *mut Tm) -> *mut Tm { *tm = time::local(*t); tm }
pub unsafe fn strftime(b: *mut u8, n: usize, f: CStr0, tm: *const Tm) -> usize {
    let mut o = Vec::new();
    time::strftime(core::slice::from_raw_parts(f, strlen(f)), &*tm, locale::cur(2).iso, &mut o);
    if o.len() >= n { return 0; }
    core::ptr::copy_nonoverlapping(o.as_ptr(), b, o.len());
    o.len()
}
pub struct Dir { fd: i32, pos: usize, len: usize, b: Vec<u64> }
pub unsafe fn opendir(p: CStr0) -> *mut Dir {
    let fd = open(p, 0o200000 | O_CLOEXEC, 0); // O_DIRECTORY
    if fd < 0 { return core::ptr::null_mut(); }
    Box::into_raw(Box::new(Dir { fd, pos: 0, len: 0, b: Vec::with_capacity(4096) }))
}
/// Kernel records have Dirent's layout, cut to the name's length.
pub unsafe fn readdir(d: *mut Dir) -> *mut Dirent {
    let d = &mut *d;
    if d.pos >= d.len {
        let n = sc!(217, d.fd, d.b.as_mut_ptr(), d.b.capacity() * 8);
        if n <= 0 { return core::ptr::null_mut(); }
        d.pos = 0;
        d.len = n as usize;
    }
    let e = (d.b.as_mut_ptr() as *mut u8).add(d.pos) as *mut Dirent;
    d.pos += (*e).reclen as usize;
    e
}
pub unsafe fn closedir(d: *mut Dir) -> i32 { let d = Box::from_raw(d); close(d.fd) }
pub unsafe fn getpwent() -> *const Passwd { net::next_user() }
pub unsafe fn getpwuid(u: u32) -> *const Passwd { net::find_user(|p| p.uid == u) }
pub unsafe fn getpwnam(n: CStr0) -> *const Passwd { let n = from_c(n); net::find_user(|p| from_c(p.name) == n) }
/// Categories as in C: 0 ctype, 2 time, 3 collate. Null if there is no such locale.
pub unsafe fn setlocale(cat: i32, l: CStr0) -> *mut u8 { if locale::set(match cat { 3 => 1, 2 => 2, _ => 0 }, &from_c(l)) { l as *mut u8 } else { core::ptr::null_mut() } }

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
pub unsafe fn from_c(p: CStr0) -> Vec<u8> {
    if p.is_null() { return Vec::new(); }
    core::slice::from_raw_parts(p, strlen(p)).to_vec()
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
        if n >= 0 { return Ok(n as usize); }
        if errno() != EINTR { return Err(errno()); }
    }
}
pub fn limit(resource: i32) -> Option<u64> {
    let mut pair = [0; 2];
    (getrlimit(resource, &mut pair) == 0).then_some(pair[0])
}
fn terminated(p: &[u8]) -> alloc::borrow::Cow<'_, [u8]> {
    if p.last() == Some(&0) { p.into() } else { cstr(p).into() }
}
pub fn faccessat(dir: i32, path: &[u8], mode: i32, flags: i32) -> i32 {
    unsafe { sc!(439, dir, terminated(path).as_ptr(), mode, flags) as i32 }
}
pub fn check_access(path: &[u8], mode: i32) -> Result<(), i32> {
    if unsafe { access(cstr(path).as_ptr(), mode) } == 0 { Ok(()) } else { Err(errno()) }
}
/// Appends everything readable from fd.
pub fn read_all(fd: i32, out: &mut Vec<u8>) -> Result<(), i32> {
    loop {
        let want = (out.len() / 2).clamp(4096, 1 << 20);
        if read_more(fd, out, want.max(out.capacity() - out.len()))? == 0 { return Ok(()); }
    }
}
pub fn read_file(path: &[u8]) -> Result<Vec<u8>, i32> {
    let fd = unsafe { open(cstr(path).as_ptr(), O_RDONLY | O_CLOEXEC, 0) };
    if fd < 0 { return Err(errno()); }
    let mut v = Vec::new();
    let r = read_all(fd, &mut v);
    unsafe { close(fd) };
    r.map(|_| v)
}
pub fn do_stat(p: &[u8], follow: bool) -> Option<Stat> {
    let mut st = Stat::default();
    let c = cstr(p);
    let rc = unsafe { if follow { stat(c.as_ptr(), &mut st) } else { lstat(c.as_ptr(), &mut st) } };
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
        && unsafe { access(c"/etc/selinux/config".as_ptr().cast(), 0) == 0 }
}
pub fn is_dir(p: &[u8]) -> bool { do_stat(p, true).map_or(false, |s| s.mode & S_IFMT == S_IFDIR) }
pub fn pipe() -> Option<(i32, i32)> {
    let mut p = [0i32; 2];
    if pipe2(&mut p, O_CLOEXEC) < 0 { return None; }
    // Keep shell-internal descriptors out of the low range scripts use.
    Some((high(p[0]), high(p[1])))
}
/// Duplicates out of the script's way, at 300 or above unless the descriptor limit is too low.
pub fn dup_high(fd: i32) -> i32 {
    let n = fcntl(fd, F_DUPFD_CLOEXEC, 300);
    if n >= 0 || errno() != 22 { n } else { fcntl(fd, F_DUPFD_CLOEXEC, 10) }
}
/// Moves a descriptor to 300 or above, close-on-exec.
pub fn high(fd: i32) -> i32 {
    if fd >= 300 || fd < 0 { return fd; }
    unsafe {
        let n = dup_high(fd);
        if n < 0 { return fd; }
        close(fd);
        n
    }
}
pub fn signal_mask(how: usize, set: Option<&u64>) -> Result<u64, i32> {
    let mut old = 0u64;
    let r = unsafe { rt::call(14, how, set.map_or(0, |s| s as *const _ as usize), &mut old as *mut _ as usize, 8, 0, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(old) }
}
pub fn set_signal(sig: i32, handler: usize) {
    unsafe {
        let a = Sigaction { handler, flags: 0x4000000, restorer: rt::rt_sigreturn as *const () as usize, mask: 0 };
        sigaction(sig, &a, core::ptr::null_mut());
    }
}
pub fn get_signal(sig: i32) -> usize {
    unsafe {
        let mut a = Sigaction { handler: 0, flags: 0, restorer: 0, mask: 0 };
        sigaction(sig, core::ptr::null(), &mut a);
        a.handler
    }
}
pub fn now(clock: i32) -> Timespec {
    let mut t = Timespec::default();
    clock_gettime(clock, &mut t);
    t
}
pub fn cwd() -> Option<Vec<u8>> {
    let mut b = [0u8; 4097];
    unsafe {
        if getcwd(b.as_mut_ptr(), 4096).is_null() { None } else { Some(from_c(b.as_ptr())) }
    }
}
/// A folder's raw entries; on an error, those before it.
pub fn list(fd: i32) -> Result<Vec<u8>, (Vec<u8>, i32)> {
    let mut l: Vec<u8> = Vec::with_capacity(32 << 10);
    loop {
        if l.capacity() - l.len() < 8 << 10 { l.reserve(l.len()); }
        let n = unsafe { rt::call(217, fd as usize, l.as_mut_ptr() as usize + l.len(), l.capacity() - l.len(), 0, 0, 0) }; // getdents64
        if n == 0 { return Ok(l); }
        if n < 0 { return Err((l, -n as i32)); }
        unsafe { l.set_len(l.len() + n as usize) };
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
/// What is at a path from an open folder, or the error.
pub fn stat_at(dir: i32, p0: &[u8], follow: bool) -> Result<Stat, i32> {
    let mut s = Stat::default();
    let p0 = terminated(p0);
    let r = unsafe { rt::call(262, dir as usize, p0.as_ptr() as usize, &mut s as *mut _ as usize, if follow { 0 } else { 0x100 }, 0, 0) }; // newfstatat, AT_SYMLINK_NOFOLLOW
    if r < 0 { Err(-r as i32) } else { Ok(s) }
}
