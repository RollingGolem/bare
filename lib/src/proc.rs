// Starts programs.
use crate::{fs::{self, Fd, Io}, prelude::*, rt, sys};
use core::{ffi::c_void, ptr::null};

pub const SIGNALS: [&str; 32] = ["EXIT", "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2", "PIPE",
    "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "IO", "PWR", "SYS"];

/// Traditional signal names without SIG, including Linux aliases.
pub fn signal_number(s: &[u8]) -> Option<i32> {
    if s.eq_ignore_ascii_case(b"IOT") { return Some(6); }
    if s.eq_ignore_ascii_case(b"CLD") { return Some(17); }
    if s.eq_ignore_ascii_case(b"POLL") { return Some(29); }
    SIGNALS[1..].iter().position(|a| a.as_bytes().eq_ignore_ascii_case(s)).map(|i| i as i32 + 1)
}

/// PID numbers read from procfs must refer to processes in our namespace.
pub fn local_pids() -> bool {
    crate::path::readlink(b"/proc/self").is_ok_and(|s|
        s == crate::num::digits(unsafe { sys::getpid() } as u64, &mut [0; 20]))
}

/// Keep process identity stable through inspection, delivery and waits.
pub fn pidfd(pid: i32) -> Io<Fd> {
    fs::check(unsafe { rt::call(434, pid as usize, 0, 0, 0, 0, 0) }).map(|fd| Fd(fd as i32))
}
/// Linux x86-64 siginfo_t with SI_QUEUE and the sender's real IDs.
fn queued(sig: i32, value: i32) -> [u64; 16] {
    let mut info = [0; 16];
    info[0] = sig as u32 as u64;
    info[1] = u32::MAX as u64;
    info[2] = unsafe { (sys::getuid() as u64) << 32 | sys::getpid() as u64 };
    info[3] = value as u32 as u64;
    info
}
pub fn sigqueue(pid: i32, sig: i32, value: i32) -> Io<()> {
    let info = queued(sig, value);
    fs::check(unsafe { rt::call(129, pid as usize, sig as usize, info.as_ptr() as usize, 0, 0, 0) }).map(|_| ())
}
pub fn send_pidfd(fd: &Fd, sig: i32, value: Option<i32>) -> Io<()> {
    let info = value.map(|v| queued(sig, v));
    let ptr = info.as_ref().map_or(0, |s| s.as_ptr() as usize);
    fs::check(unsafe { rt::call(424, fd.0 as usize, sig as usize, ptr, 0, 0, 0) }).map(|_| ())
}

struct Start<'a> { paths: &'a [Vec<u8>], argv: &'a [*const u8], envp: *const *const u8, dir: i32, io: [i32; 2], error: i32 }
/// Runs in our memory until the program starts, while we wait.
extern "C" fn child(s: *mut c_void) -> i32 {
    let s = unsafe { &mut *(s as *mut Start) };
    unsafe {
        if s.dir >= 0 { rt::call(81, s.dir as usize, 0, 0, 0, 0, 0); } // fchdir
        for k in 0..2 { if s.io[k] >= 0 && s.io[k] != k as i32 { sys::dup2(s.io[k], k as i32); } }
        let mut why = 2;
        for p in s.paths {
            let e = -rt::call(59, p.as_ptr() as usize, s.argv.as_ptr() as usize, s.envp as usize, 0, 0, 0) as i32; // execve
            if e == sys::ENOEXEC {
                // A script without #! is the shell's.
                let mut a = Vec::with_capacity(s.argv.len() + 1);
                a.push(b"/bin/sh\0".as_ptr());
                a.push(p.as_ptr());
                a.extend_from_slice(&s.argv[1..]);
                rt::call(59, a[0] as usize, a.as_ptr() as usize, s.envp as usize, 0, 0, 0);
            }
            if !matches!(e, 2 | 20) { why = e; if e != 13 { break; } } // ENOENT, ENOTDIR, EACCES
        }
        s.error = why;
        sys::_exit(127)
    }
}
/// Starts a program, looked for in PATH, in the folder `dir` and with standard input and output `io`, all unless negative. Its process, or the error.
/// `argv` are C strings and a null.
pub fn start(argv: &[*const u8], envp: *const *const u8, dir: i32, io: [i32; 2]) -> Result<i32, i32> {
    let name = unsafe { sys::from_c(argv[0]) };
    let paths: Vec<Vec<u8>> = if name.contains(&b'/') { vec![sys::cstr(&name)] } else if name.is_empty() { vec![] } else { rt::getenv(b"PATH").unwrap_or(b"/usr/local/bin:/bin:/usr/bin").split(|c| *c == b':').map(|d| [d, if d.is_empty() { b"" } else { b"/" }, &name, b"\0"].concat()).collect() };
    let mut s = Start { paths: &paths, argv, envp, dir, io, error: 0 };
    let mut stack: Vec<u128> = Vec::with_capacity(4096 + argv.len() / 8);
    let top = unsafe { stack.as_mut_ptr().add(stack.capacity()) };
    let pid = unsafe { sys::clone(child, top as *mut c_void, 0x4100 | sys::SIGCHLD, &mut s as *mut _ as *mut c_void) }; // CLONE_VM, CLONE_VFORK
    if pid < 0 { return Err(sys::errno()); }
    let error = unsafe { core::ptr::read_volatile(&s.error) };
    if error != 0 { wait(pid); return Err(error); }
    Ok(pid)
}
/// Waits for a process, or for any with -1: which, and its status as the system gives it.
pub fn wait(pid: i32) -> (i32, i32) { let mut st = 0; loop { let r = unsafe { sys::waitpid(pid, &mut st, 0) }; if r >= 0 || sys::errno() != sys::EINTR { return (r, st); } } }

/// Command lines made of a fixed start and as many more arguments as fit.
pub struct Batch { /** Each ends in a 0 byte. */ pub fixed: Vec<Vec<u8>>, more: Vec<u8>, pub count: usize, size: usize, pub limit: usize }
impl Batch {
    /// The longest that GNU's tools make them.
    pub const LIMIT: usize = 128 << 10;
    pub fn new(fixed: Vec<Vec<u8>>, limit: usize) -> Batch { Batch { size: fixed.iter().map(|a| a.len()).sum(), fixed, more: vec![], count: 0, limit } }
    pub fn fits(&self, n: usize) -> bool { self.size + n + 1 <= self.limit }
    pub fn add(&mut self, parts: &[&[u8]]) { let n = self.more.len(); for p in parts { self.more.extend_from_slice(p); } self.more.push(0); self.count += 1; self.size += self.more.len() - n; }
    /// Everything as C strings, and a null.
    pub fn argv(&self) -> Vec<*const u8> {
        let mut v = Vec::with_capacity(self.fixed.len() + self.count + 1);
        v.extend(self.fixed.iter().map(|a| a.as_ptr()));
        let mut i = 0;
        while i < self.more.len() { v.push(self.more[i..].as_ptr()); i += sys::find_byte(&self.more[i..], 0).unwrap() + 1; }
        v.push(null());
        v
    }
    pub fn clear(&mut self) { self.size -= self.more.len(); self.more.clear(); self.count = 0; }
}

/// Linux wait4 counters for the child and its reaped descendants.
#[repr(C)]
#[derive(Default)]
pub struct Usage {
    user: [i64; 2], system: [i64; 2],
    pub peak: i64, pub text: i64, pub data: i64, pub stack: i64,
    pub minor: i64, pub major: i64, pub swaps: i64, pub reads: i64, pub writes: i64,
    pub sent: i64, pub received: i64, pub signals: i64, pub voluntary: i64, pub preempted: i64,
}
impl Usage {
    pub fn user_us(&self) -> i64 { self.user[0] * 1_000_000 + self.user[1] }
    pub fn system_us(&self) -> i64 { self.system[0] * 1_000_000 + self.system[1] }
}
pub fn monotonic_ns() -> i64 { let t = sys::now(1); t.sec * 1_000_000_000 + t.nsec }
pub fn measured(pid: i32) -> Result<(i32, Usage), i32> {
    let (mut status, mut usage) = (0i32, Usage::default());
    loop {
        let r = unsafe { rt::call(61, pid as usize, &mut status as *mut _ as usize, 0, &mut usage as *mut _ as usize, 0, 0) };
        if r == pid as isize { return Ok((status, usage)); }
        if r != -4 { return Err(-r as i32); }
    }
}
pub fn exit_status(status: i32) -> i32 {
    if status & 127 != 0 { 128 + (status & 127) } else { status >> 8 & 255 }
}
