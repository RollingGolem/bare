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
        s == crate::num::digits(sys::getpid() as u64, &mut [0; 20]))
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
    info[2] = (sys::getuid() as u64) << 32 | sys::getpid() as u64;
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

/// Keep borrowed and copied strings live for the complete execve call.
struct Words<'a> {
    ptrs: Vec<*const u8>,
    copies: Vec<Vec<u8>>,
    borrowed: core::marker::PhantomData<&'a [u8]>,
}
impl<'a> Words<'a> {
    fn new(words: impl Iterator<Item = &'a [u8]>) -> Self {
        let mut v = Self { ptrs: Vec::with_capacity(words.size_hint().0 + 1), copies: vec![], borrowed: core::marker::PhantomData };
        for w in words {
            let p = if w.last() == Some(&0) { w.as_ptr() } else {
                let b = sys::cstr(w);
                let p = b.as_ptr();
                v.copies.push(b);
                p
            };
            v.ptrs.push(p);
        }
        v.ptrs.push(null());
        v
    }
}

/// Exec with the original environment. Return only on error, with errno set.
pub fn exec(path: &[u8], args: &[&[u8]]) -> i32 {
    let argv = Words::new(args.iter().copied());
    // Both vectors and all strings are terminated and live until execve returns.
    unsafe { sys::execve(sys::cstr(path).as_ptr(), argv.ptrs.as_ptr(), rt::envp()) }
}

/// The parent keeps the argument, stack and all buffers alive through execve
/// or exit. Only the allocation-free child routines in this module run here.
fn launch_child<F: FnMut() -> i32>(f: &mut F) -> Io<i32> {
    extern "C" fn enter<F: FnMut() -> i32>(ctx: *mut c_void) -> i32 {
        (unsafe { &mut *ctx.cast::<F>() })()
    }
    let mut stack = Vec::<u128>::with_capacity(4096);
    let top = stack.as_mut_ptr().wrapping_add(stack.capacity());
    // CLONE_VM | CLONE_VFORK. The calling thread is suspended.
    let pid = unsafe { sys::clone(enter::<F>, top.cast(), 0x4100 | sys::SIGCHLD, (f as *mut F).cast()) };
    if pid < 0 { Err(sys::errno()) } else { Ok(pid) }
}

/// A CLOEXEC pipe can land directly on a closed standard descriptor.
pub fn redirect(from: i32, to: i32) -> Io<()> {
    loop {
        let r = if from == to { sys::fcntl(from, sys::F_SETFD, 0) } else { sys::dup2(from, to) };
        if r >= 0 { return Ok(()); }
        if sys::errno() != sys::EINTR { return Err(sys::errno()); }
    }
}

/// Prepared shell execution. The fallback for executable text runs this
/// shell with the script path in argv[1].
pub struct ShellExec<'a> {
    path: alloc::borrow::Cow<'a, [u8]>,
    args: Words<'a>,
    env: Words<'a>,
}
impl<'a> ShellExec<'a> {
    pub fn new(path: &'a [u8], args: &'a [Vec<u8>], env: &'a [Vec<u8>]) -> Self {
        let args = Words::new(core::iter::once(b"agentsh\0".as_slice()).chain(args.iter().map(Vec::as_slice)));
        Self { path: sys::terminated(path), args, env: Words::new(env.iter().map(Vec::as_slice)) }
    }
    /// Only returns on failure, with errno. No allocation after clone.
    pub fn run(&mut self) -> i32 {
        let env = self.env.ptrs.as_ptr();
        let argv = &mut self.args.ptrs;
        if argv.len() < 3 { return 22; }
        // All strings are terminated, and both pointer lists end in null.
        let e = -unsafe { rt::call(59, self.path.as_ptr() as usize, argv[1..].as_ptr() as usize, env as usize, 0, 0, 0) } as i32;
        if e != sys::ENOEXEC { return e; }
        // Read only the part used to distinguish a binary from a script.
        let mut head = [0; 80];
        let fd = sys::open(&self.path, sys::O_CLOEXEC | 0o4400, 0);
        if fd >= 0 {
            let n = fs::read_some(fd, None, &mut head).unwrap_or(0);
            sys::close(fd);
            if head[..n].iter().take_while(|&&b| b != b'\n').any(|&b| b == 0) { return e; }
        }
        let old = core::mem::replace(&mut argv[1], self.path.as_ptr());
        unsafe { sys::execve(c"/proc/self/exe".as_ptr().cast(), argv.as_ptr(), env); }
        argv[1] = old;
        e
    }
    /// The parent reports errors on inherited stderr. Complex redirections
    /// that can change stderr are handled by the shell in a separate process.
    pub fn spawn(mut self, pipes: &[(i32, i32)], open: Option<(i32, &[u8], i32)>, bg: bool) -> Io<(i32, Option<ExecError>)> {
        let open = open.map(|(to, name, flags)| (to, sys::terminated(name), flags));
        let mut error = None;
        let pid = launch_child(&mut || {
            let setup = || -> Io<()> {
                for &(from, to) in pipes { redirect(from, to)?; }
                if bg { sys::set_signal(sys::SIGINT, sys::SIG_IGN); sys::set_signal(sys::SIGQUIT, sys::SIG_IGN); }
                if let Some((to, ref name, flags)) = open {
                    let fd = loop {
                        let fd = sys::open(name, flags | sys::O_CLOEXEC, 0o666);
                        if fd >= 0 { break fd; }
                        if sys::errno() != sys::EINTR { return Err(sys::errno()); }
                    };
                    redirect(fd, to)?;
                    if fd != to { sys::close(fd); }
                }
                Ok(())
            };
            let e = match setup() { Ok(()) => ExecError::Program(self.run()), Err(e) => ExecError::Redirect(e) };
            error = Some(e);
            e.status()
        })?;
        Ok((pid, error))
    }
}

#[derive(Clone, Copy)]
pub enum ExecError { Program(i32), Redirect(i32) }
impl ExecError {
    pub fn status(self) -> i32 {
        match self { Self::Redirect(_) => 1, Self::Program(sys::ENOENT) => 127, Self::Program(_) => 126 }
    }
}

struct Start<'a> { search: bool, paths: &'a [Vec<u8>], argv: &'a mut [*const u8], envp: *const *const u8, dir: i32, io: [i32; 2], error: i32 }
fn child(s: &mut Start) -> i32 {
    if s.dir >= 0 {
        if let Err(e) = sys::fchdir(s.dir) { s.error = e; return 127; }
    }
    for (k, &fd) in s.io.iter().enumerate() {
        if fd < 0 { continue; }
        if let Err(e) = redirect(fd, k as i32) { s.error = e; return 127; }
    }
    let mut why = sys::ENOENT;
    let run = |p: *const u8, v: &[*const u8]| {
        // start supplies NUL-terminated paths, argv and envp.
        -unsafe { rt::call(59, p as usize, v.as_ptr() as usize, s.envp as usize, 0, 0, 0) } as i32
    };
    for p in s.paths {
        let e = run(p.as_ptr(), &s.argv[1..]);
        if !s.search { why = e; continue; }
        if e == sys::ENOEXEC {
            // A script without #! is the shell's. argv[0] was reserved for it.
            s.argv[1] = p.as_ptr();
            why = run(s.argv[0], s.argv);
            break;
        }
        if !matches!(e, 2 | 20) { why = e; if e != 13 { break; } }
    }
    s.error = why;
    127
}

/// Start a program, looking in PATH. Negative descriptors and an absent environment are inherited.
pub fn start<'a>(args: impl Iterator<Item = &'a [u8]>, env: Option<&[Vec<u8>]>, dir: i32, io: [i32; 2]) -> Result<i32, i32> {
    let mut args = args.peekable();
    let &first = args.peek().ok_or(22)?;
    let name = first.strip_suffix(&[0]).unwrap_or(first);
    if name.is_empty() { return Err(sys::ENOENT); }
    let paths: Vec<Vec<u8>> = if name.contains(&b'/') { vec![sys::cstr(name)] } else {
        rt::getenv(b"PATH").unwrap_or(b"/usr/local/bin:/bin:/usr/bin").split(|c| *c == b':')
            .map(|d| [d, if d.is_empty() { b"" } else { b"/" }, name, b"\0"].concat()).collect()
    };
    launch(&paths, true, args, env, dir, io)
}

/// Try explicit executables in order, preserving argv[0] and never invoking a shell.
pub fn start_exact<'a>(paths: impl Iterator<Item = &'a [u8]>, args: &[&[u8]], io: [i32; 2]) -> Result<i32, i32> {
    if args.is_empty() { return Err(22); }
    let paths: Vec<_> = paths.map(sys::cstr).collect();
    launch(&paths, false, args.iter().copied(), None, -1, io)
}

fn launch<'a>(paths: &[Vec<u8>], search: bool, args: impl Iterator<Item = &'a [u8]>,
              env: Option<&[Vec<u8>]>, dir: i32, io: [i32; 2]) -> Result<i32, i32> {
    let mut argv = Words::new(core::iter::once(b"/bin/sh\0".as_slice()).chain(args));
    let vars = env.map(|v| Words::new(v.iter().map(Vec::as_slice)));
    let envp = vars.as_ref().map_or_else(rt::envp, |v| v.ptrs.as_ptr());
    let mut s = Start { search, paths, argv: &mut argv.ptrs, envp, dir, io, error: 0 };
    let pid = launch_child(&mut || child(&mut s))?;
    if s.error != 0 { wait(pid); return Err(s.error); }
    Ok(pid)
}
/// Waits for a process, or for any with -1: which, and its status as the system gives it.
pub fn wait(pid: i32) -> (i32, i32) { let mut st = 0; loop { let r = sys::waitpid(pid, &mut st, 0); if r >= 0 || sys::errno() != sys::EINTR { return (r, st); } } }

/// Command lines made of a fixed start and as many more arguments as fit.
pub struct Batch { /** Each ends in a 0 byte. */ pub fixed: Vec<Vec<u8>>, more: Vec<u8>, pub count: usize, size: usize, pub limit: usize }
impl Batch {
    /// The longest that GNU's tools make them.
    pub const LIMIT: usize = 128 << 10;
    pub fn new(fixed: Vec<Vec<u8>>, limit: usize) -> Batch { Batch { size: fixed.iter().map(|a| a.len()).sum(), fixed, more: vec![], count: 0, limit } }
    pub fn fits(&self, n: usize) -> bool { self.size + n + 1 <= self.limit }
    pub fn add(&mut self, parts: &[&[u8]]) { let n = self.more.len(); for p in parts { self.more.extend_from_slice(p); } self.more.push(0); self.count += 1; self.size += self.more.len() - n; }
    /// Arguments including their terminating zeros.
    pub fn args(&self) -> impl Iterator<Item = &[u8]> {
        self.fixed.iter().map(Vec::as_slice).chain(self.more.split_inclusive(|&c| c == 0))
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
