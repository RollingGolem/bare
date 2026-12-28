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
#[expect(unsafe_code, reason = "pidfd_open takes two scalars")]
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
#[expect(unsafe_code, reason = "rt_sigqueueinfo borrows an initialized siginfo_t")]
pub fn sigqueue(pid: i32, sig: i32, value: i32) -> Io<()> {
    let info = queued(sig, value);
    fs::check(unsafe { rt::call(129, pid as usize, sig as usize, info.as_ptr() as usize, 0, 0, 0) }).map(|_| ())
}
#[expect(unsafe_code, reason = "pidfd_send_signal borrows the optional siginfo_t")]
pub fn send_pidfd(fd: &Fd, sig: i32, value: Option<i32>) -> Io<()> {
    let info = value.map(|v| queued(sig, v));
    let ptr = info.as_ref().map_or(0, |s| s.as_ptr() as usize);
    fs::check(unsafe { rt::call(424, fd.0 as usize, sig as usize, ptr, 0, 0, 0) }).map(|_| ())
}

/// Keep borrowed and copied strings live for the complete execve call.
struct Words<'a> {
    ptrs: Vec<*const u8>,
    _storage: Vec<u8>,
    borrowed: core::marker::PhantomData<&'a [u8]>,
}
impl<'a> Words<'a> {
    fn new(words: impl Iterator<Item = &'a [u8]>) -> Self {
        let mut ptrs = Vec::with_capacity(words.size_hint().0 + 1);
        let mut copy = vec![];
        let mut bytes = 0;
        for w in words {
            if w.last() == Some(&0) { ptrs.push(w.as_ptr()); } else {
                bytes += w.len() + 1;
                copy.push(w);
                ptrs.push(null());
            }
        }
        Self::pack(ptrs, copy, bytes)
    }
    #[inline(never)]
    fn pack(mut ptrs: Vec<*const u8>, copy: Vec<&[u8]>, bytes: usize) -> Self {
        // Allocate once before deriving pointers. Each string occupies a
        // disjoint range and its terminating byte is already zero.
        let mut storage = vec![0; bytes];
        let mut tail = storage.as_mut_slice();
        if bytes != 0 {
            for (p, w) in ptrs.iter_mut().filter(|p| p.is_null()).zip(copy) {
                let (dst, rest) = tail.split_at_mut(w.len() + 1);
                dst[..w.len()].copy_from_slice(w);
                *p = dst.as_ptr();
                tail = rest;
            }
        }
        ptrs.push(null());
        Self { ptrs, _storage: storage, borrowed: core::marker::PhantomData }
    }
}

/// All pointer lists, strings and their terminators live through the system call.
/// The spare leading argument is also available for scripts without a shebang.
pub struct Exec<'a> {
    args: Words<'a>,
    env: Option<Words<'a>>,
}
impl<'a> Exec<'a> {
    pub fn new(args: impl Iterator<Item = &'a [u8]>, env: Option<&[&'a [u8]]>) -> Self {
        Self::prepare(b"/bin/sh\0", args, env.map(|v| Words::new(v.iter().copied())))
    }
    fn prepare<'b: 'a>(shell: &'static [u8], args: impl Iterator<Item = &'b [u8]>, env: Option<Words<'a>>) -> Self {
        let args = Words::new(core::iter::once(shell).chain(args));
        Self { args, env }
    }
    #[expect(unsafe_code, reason = "execve needs terminated pointer arrays which borrow their backing stores")]
    fn invoke(&self, path: &[u8], skip: usize) -> i32 {
        let envp = self.env.as_ref().map_or_else(rt::envp, |e| e.ptrs.as_ptr());
        let v = self.args.ptrs[skip..].as_ptr();
        // Words owns terminated strings or borrows them for 'a. No errno
        // write into the suspended parent's thread state on exec failure.
        -unsafe { rt::call(59, sys::terminated(path).as_ptr() as usize, v as usize, envp as usize, 0, 0, 0) } as i32
    }
    /// Only returns on failure, with errno.
    pub fn run(&self, path: &[u8]) -> i32 { self.invoke(path, 1) }
    fn script(&mut self, shell: &[u8], path: &[u8]) -> i32 {
        if self.args.ptrs.len() < 3 { return 22; }
        let path = sys::terminated(path);
        let old = core::mem::replace(&mut self.args.ptrs[1], path.as_ptr());
        let e = self.invoke(shell, 0);
        self.args.ptrs[1] = old;
        e
    }
    pub fn or_sh(&mut self, path: &[u8]) -> i32 {
        let e = self.run(path);
        if e == sys::ENOEXEC { self.script(b"/bin/sh\0", path) } else { e }
    }
    /// Start a specific executable, with no PATH search or shell fallback.
    pub fn spawn(mut self, path: &[u8], pipes: &[(i32, i32)]) -> Io<i32> {
        self.launch(&[sys::cstr(path)], false, -1, pipes)
    }
    fn launch(&mut self, paths: &[Vec<u8>], search: bool, dir: i32, pipes: &[(i32, i32)]) -> Io<i32> {
        let mut error = 0;
        let pid = launch_child(&mut || {
            let setup = || -> Io<()> {
                if dir >= 0 { sys::fchdir(dir)?; }
                for &(from, to) in pipes { if from >= 0 { redirect(from, to)?; } }
                Ok(())
            };
            if let Err(e) = setup() { error = e; return 127; }
            let mut why = sys::ENOENT;
            for p in paths {
                let e = self.run(p);
                if !search { why = e; continue; }
                if e == sys::ENOEXEC { why = self.script(b"/bin/sh\0", p); break; }
                if !matches!(e, 2 | 20) { why = e; if e != 13 { break; } }
            }
            error = why;
            127
        })?;
        if error != 0 { wait(pid); return Err(error); }
        Ok(pid)
    }
}

/// Exec with the original environment. Return only on error, with errno set.
pub fn exec(path: &[u8], args: &[&[u8]]) -> i32 {
    let e = Exec::new(args.iter().copied(), None).run(path);
    sys::set_errno(e);
    -1
}

/// The parent keeps the argument, stack and all buffers alive through execve
/// or exit. Only the allocation-free child routines in this module run here.
#[expect(unsafe_code, reason = "the child borrows the suspended caller’s closure until exec or exit")]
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
    program: Exec<'a>,
}
impl<'a> ShellExec<'a> {
    pub fn new(path: &'a [u8], args: &'a [Vec<u8>], env: &'a [Vec<u8>]) -> Self {
        let env = Words::new(env.iter().map(Vec::as_slice));
        let program = Exec::prepare(b"agentsh\0", args.iter().map(Vec::as_slice), Some(env));
        Self { path: sys::terminated(path), program }
    }
    /// Only returns on failure, with errno. No allocation after clone.
    pub fn run(&mut self) -> i32 {
        let e = self.program.run(&self.path);
        if e != sys::ENOEXEC { return e; }
        // Read only the part used to distinguish a binary from a script.
        let mut head = [0; 80];
        let fd = sys::open(&self.path, sys::O_CLOEXEC | 0o4400, 0);
        if fd >= 0 {
            let n = fs::read_some(fd, None, &mut head).unwrap_or(0);
            sys::close(fd);
            if head[..n].iter().take_while(|&&b| b != b'\n').any(|&b| b == 0) { return e; }
        }
        self.program.script(b"/proc/self/exe\0", &self.path);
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
    let vars = env.map(|v| Words::new(v.iter().map(Vec::as_slice)));
    Exec::prepare(b"/bin/sh\0", args, vars).launch(paths, search, dir, &[(io[0], 0), (io[1], 1)])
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
#[expect(unsafe_code, reason = "wait4 fills status and resource usage for the given child")]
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
