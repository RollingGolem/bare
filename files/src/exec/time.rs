// The external time command. Leave the shell's pipeline timer alone.
use super::*;
use bare::proc::{self, Usage};

const DEFAULT: Arg = b"%Uuser %Ssystem %Eelapsed %PCPU (%Xavgtext+%Davgdata %Mmaxresident)k\n%Iinputs+%Ooutputs (%Fmajor+%Rminor)pagefaults %Wswaps";
const PORTABLE: Arg = b"real %e\nuser %U\nsys %S";
const VERBOSE: Arg = b"\tCommand being timed: \"%C\"
\tUser time (seconds): %U
\tSystem time (seconds): %S
\tPercent of CPU this job got: %P
\tElapsed (wall clock) time (h:mm:ss or m:ss): %E
\tAverage shared text size (kbytes): %X
\tAverage unshared data size (kbytes): %D
\tAverage stack size (kbytes): %p
\tAverage total size (kbytes): %K
\tMaximum resident set size (kbytes): %M
\tAverage resident set size (kbytes): %t
\tMajor (requiring I/O) page faults: %F
\tMinor (reclaiming a frame) page faults: %R
\tVoluntary context switches: %w
\tInvoluntary context switches: %c
\tSwaps: %W
\tFile system inputs: %I
\tFile system outputs: %O
\tSocket messages sent: %s
\tSocket messages received: %r
\tSignals delivered: %k
\tPage size (bytes): %Z
\tExit status: %x";
const LONG: &[Long] = &[
    opt("append", b'a', 0), opt("format", b'f', 1), HELP, opt("output-file", b'o', 1),
    opt("portability", b'p', 0), opt("quiet", b'q', 0), opt("verbose", b'v', 0), opt("version", b'V', 0),
];

pub(super) fn run(args: Args) -> i32 {
    let mut o = options(args, b"fo", LONG);
    let (mut append, mut quiet, mut verbose, mut portable) = (false, false, false, false);
    let mut path = None;
    let mut format = rt::getenv(b"TIME").unwrap_or(DEFAULT);
    while let Some((c, arg)) = o.next() {
        if c == 256 {
            write(b"Usage: time [OPTION]... COMMAND [ARG]...
Report elapsed time, CPU and resource usage for COMMAND.
  -a, --append           append to the report file
  -o, --output-file=FILE write to FILE instead of standard error
  -f, --format=FORMAT    select fields, overriding $TIME
  -p, --portability      report real, user and sys
  -q, --quiet            omit termination diagnostics
  -v, --verbose          show all counters
  -V, --version          show version
      --help             show this help
Fields include %C command, %x exit status, %e seconds, %E elapsed,
%P CPU, %U user, %S system, %M maximum RSS in KiB, %I reads, %O writes,
%F major faults, %R minor faults, %w voluntary and %c involuntary switches.
");
            return 0;
        }
        match c as u8 {
            b'a' => append = true, b'o' => path = arg, b'q' => quiet = true, b'v' => verbose = true,
            b'f' => { format = arg.unwrap(); portable = false; }
            b'p' => { format = PORTABLE; portable = true; }
            b'V' => { write(concat!("time (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU time 1.9\n").as_bytes()); return 0; }
            _ => o.invalid(c),
        }
    }
    let cmd = &o.free;
    if cmd.is_empty() { cli::say(&[b"missing program to run"]); invalid(); }
    if verbose { format = VERBOSE; portable = false; }
    let fd = if let Some(p) = path {
        let flags = sys::O_CLOEXEC | sys::O_CREAT | sys::O_WRONLY | if append { sys::O_APPEND } else { sys::O_TRUNC };
        let f = unsafe { sys::open(sys::cstr(p).as_ptr(), flags, 0o666) };
        if f < 0 { cli::die(125, &[p, b": ", &sys::strerr(sys::errno())]); }
        f
    } else { 2 };
    let start = proc::monotonic_ns();
    let pid = unsafe { sys::fork() };
    if pid < 0 { cli::die(125, &[b"cannot fork: ", &sys::strerr(sys::errno())]); }
    if pid == 0 {
        let e = exec(cmd, None, None);
        if e == 0 { cli::die(126, &[b"cannot run ", cmd[0]]); }
        cli::die(if e == sys::ENOENT { 127 } else { 126 }, &[b"cannot run ", cmd[0], b": ", &sys::strerr(e)]);
    }
    let signals = [sys::SIGINT, sys::SIGQUIT].map(|n| {
        let mut old = unsafe { core::mem::zeroed::<sys::Sigaction>() };
        let ignore = sys::Sigaction { handler: 1, flags: 0, restorer: 0, mask: 0 };
        unsafe { sys::sigaction(n, &ignore, &mut old); }
        (n, old)
    });
    let (status, u) = proc::measured(pid).unwrap_or_else(|e| cli::die(1, &[b"error waiting for child process: ", &sys::strerr(e)]));
    let elapsed = (proc::monotonic_ns() - start) / 1000;
    for (n, old) in signals { unsafe { sys::sigaction(n, &old, core::ptr::null_mut()); } }
    let mut out = Output { fd, file: path.is_some(), buf: Vec::new() };
    if !quiet && !portable {
        if status & 127 != 0 { out.buf.extend(format!("Command terminated by signal {}\n", status & 127).bytes()); }
        else if status != 0 { out.buf.extend(format!("Command exited with non-zero status {}\n", status >> 8).bytes()); }
    }
    out.report(format, cmd, status >> 8, elapsed, &u);
    out.flush();
    proc::exit_status(status)
}

struct Output { fd: i32, file: bool, buf: Vec<u8> }
impl Output {
    fn flush(&mut self) {
        if let Err(e) = sys::write_all(self.fd, &self.buf) {
            if !self.file || self.buf.len() >= 4096 { cli::die(1, &[b"write error: ", &sys::strerr(e)]); }
        }
        self.buf.clear();
    }
    fn seconds(&mut self, us: i64) { self.buf.extend(format!("{}.{:02}", us / 1_000_000, us / 10_000 % 100).bytes()); }
    fn report(&mut self, format: &[u8], args: Args, exit: i32, us: i64, u: &Usage) {
        let mut chars = format.iter().copied();
        while let Some(c) = chars.next() {
            if self.buf.len() >= 64 << 10 { self.flush(); }
            match c {
                b'\\' => match chars.next() {
                    Some(b'n') => self.buf.push(b'\n'), Some(b't') => self.buf.push(b'\t'), Some(b'\\') => self.buf.push(b'\\'),
                    v => { self.buf.extend(b"?\\"); self.buf.extend(v); }
                },
                b'%' => match chars.next() {
                    Some(b'%') => self.buf.push(b'%'),
                    Some(b'C') => for (i, a) in args.iter().enumerate() {
                        if i > 0 { self.buf.push(b' '); }
                        self.buf.extend_from_slice(a);
                        if self.buf.len() >= 64 << 10 { self.flush(); }
                    },
                    Some(b'e') => self.seconds(us),
                    Some(b'E') => {
                        let s = us / 1_000_000;
                        if s >= 3600 { self.buf.extend(format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60).bytes()); }
                        else { self.buf.extend(format!("{}:{:02}.{:02}", s / 60, s % 60, us / 10_000 % 100).bytes()); }
                    }
                    Some(b'U') => self.seconds(u.user_us()),
                    Some(b'S') => self.seconds(u.system_us()),
                    Some(b'P') => {
                        let (cpu, real) = if us >= 1000 { (u.user_us() / 1000 + u.system_us() / 1000, us / 1000) }
                            else { (u.user_us() + u.system_us(), us) };
                        if real == 0 { self.buf.push(b'?'); } else { self.buf.extend((cpu * 100 / real).to_string().bytes()); }
                        self.buf.push(b'%');
                    }
                    Some(k) => {
                        let n = match k {
                            b'c' => u.preempted, b'w' => u.voluntary, b'F' => u.major, b'R' => u.minor,
                            b'I' => u.reads, b'O' => u.writes, b'k' => u.signals, b'W' => u.swaps,
                            b's' => u.sent, b'r' => u.received, b'M' => u.peak, b'Z' => 4096, b'x' => exit as i64,
                            b'D' | b'K' | b'X' | b'p' | b't' => 0, // Linux does not maintain integral memory counters.
                            _ => { self.buf.extend([b'?', k]); continue; }
                        };
                        self.buf.extend(n.to_string().bytes());
                    }
                    None => self.buf.push(b'?'),
                },
                _ => self.buf.push(c),
            }
        }
        self.buf.push(b'\n');
    }
}
