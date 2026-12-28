use super::*;
use bare::fs::{self, Fd, Io};

const USAGE: Arg = b"
Usage:
 kill [options] <pid>|<pid>:<pidfd_ino>|<name>...

Forcibly terminate a process.

Options:
 -a, --all              do not restrict the name-to-pid conversion to processes
                          with the same uid as the present process
 -s, --signal <signal>  send this <signal> instead of SIGTERM
 -q, --queue <value>    use sigqueue(2), not kill(2), and pass <value> as data
     --timeout <milliseconds> <follow-up signal>
                        wait up to timeout and send follow-up signal
 -p, --pid              print pids without signaling them
 -l, --list[=<signal>|=0x<sigmask>]
                        list signal names, convert a signal number to a name,
                          or convert a signal mask to names
 -L, --table            list signal names and numbers
 -r, --require-handler  do not send signal if signal handler is not present
 -d, --show-process-state <pid>
                        show signal related fields in /proc/<pid>/status
     --verbose          print pids that will be signaled

 -h, --help             display this help
 -V, --version          display version

For more details see kill(1).
";

fn name(out: &mut String, n: i32) {
    match n {
        1..=31 => out.push_str(proc::SIGNALS[n as usize]),
        34..=64 => { let _ = write!(out, "RT{}", n - 34); }
        _ => { let _ = write!(out, "{n}"); }
    }
}
fn mask(out: &mut String, mut bits: u64, sep: char) {
    while bits != 0 {
        name(out, bits.trailing_zeros() as i32 + 1);
        out.push(sep);
        bits &= bits - 1;
    }
}
fn signals(table: bool) -> String {
    let tty = unsafe { sys::isatty(1) != 0 };
    let mut out = String::new();
    let width = if table && tty {
        let mut win = [0u16; 4];
        unsafe { rt::call(16, 1, 0x5413, win.as_mut_ptr() as usize, 0, 0, 0); }
        if win[1] > 0 { win[1] as usize - 1 }
        else { rt::getenv(b"COLUMNS").and_then(signed).filter(|&n| n > 0).unwrap_or(73) as usize - 1 }
    } else { 72 };
    let mut col = 0;
    let mut add = |n: usize, s: &str| {
        let len = if table { 11 } else { s.len() + 1 };
        if tty && col + len > width { col = 0; out.push('\n'); }
        if table { let _ = write!(out, "{n:2} {s:8}"); }
        else {
            if tty && col > 0 { out.push(' '); }
            out.push_str(s);
        }
        if !tty { out.push('\n'); }
        col += len;
    };
    for (n, s) in proc::SIGNALS.iter().enumerate().skip(1) {
        add(n, s);
        match n { 6 => add(n, "IOT"), 17 => add(n, "CLD"), 29 => add(n, "POLL"), _ => () }
    }
    if table {
        add(34, "RTMIN"); add(64, "RTMAX");
        if tty { out.push('\n'); }
    } else if tty { out.push_str(" RT<N> RTMIN+<N> RTMAX-<N>\n"); }
    else { out.push_str("RT<N>\nRTMIN+<N>\nRTMAX-<N>\n"); }
    out
}

fn signed(s: &[u8]) -> Option<i32> { core::str::from_utf8(trim(s)).ok()?.parse().ok() }
fn unsigned(s: &[u8], base: u32) -> Option<u64> {
    let s = trim(s);
    let negative = s.starts_with(b"-");
    let s = if matches!(s.first(), Some(b'+' | b'-')) { &s[1..] } else { s };
    let mut rest = if base == 16 && matches!(s, [b'0', b'x' | b'X', ..]) { &s[2..] } else { s };
    let n = digits(&mut rest, base).ok()?;
    (rest.is_empty() && (!negative || n == 0)).then_some(n)
}
fn signal(mut s: &[u8], status: bool) -> Option<i32> {
    if s.first()?.is_ascii_digit() {
        let mut n = i64::try_from(unsigned(s, 10)?).ok()? as i32;
        if status && n >= 65 && n & 128 != 0 { n -= 128; }
        return (0..=64).contains(&n).then_some(n);
    }
    if s.get(..3).is_some_and(|p| p.eq_ignore_ascii_case(b"SIG")) { s = &s[3..]; }
    if !s.get(..2)?.eq_ignore_ascii_case(b"RT") { return proc::signal_number(s); }
    s = &s[2..];
    let max = s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case(b"MAX-"));
    if max || s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case(b"MIN+")) { s = &s[4..]; }
    let offset = i64::try_from(digits(&mut s, 10).ok()?).ok()? as i32;
    (0..=30).contains(&offset).then(|| if max { 64 - offset } else { 34 + offset })
}
fn required(s: &[u8]) -> i32 {
    signal(s, false).unwrap_or_else(|| {
        say(&[b"unknown signal ", s, b"; valid signals:"]);
        let _ = sys::write_all(2, signals(true).as_bytes());
        cli::exit(1)
    })
}
fn list(s: &[u8]) -> i32 {
    let mut out = String::new();
    if let Some(hex) = s.strip_prefix(b"0x") {
        mask(&mut out, unsigned(hex, 16).unwrap_or_else(|| die(1, &[b"invalid sigmask format: ", s])), '\n');
    } else {
        name(&mut out, signal(s, true).unwrap_or_else(|| die(1, &[b"unknown signal: ", s])));
        out.push('\n');
    }
    output(out.as_bytes());
    0
}
fn state(s: &[u8]) -> i32 {
    let pid = number(s, b"invalid PID argument");
    if pid <= 0 { die(1, &[b"invalid PID argument: '", s, b"': Numerical result out of range"]); }
    let base = format!("/proc/{pid}");
    let dir = fs::open(fs::CWD, base.as_bytes(), fs::DIRECTORY, 0)
        .unwrap_or_else(|e| die(1, &[b"failed to initialize procfs handler: ", &sys::strerr(e)]));
    let path = format!("{base}/status");
    let fd = fs::open(dir.0, b"status", 0, 0).unwrap_or_else(|e| die(1, &[b"cannot open ", path.as_bytes(), b": ", &sys::strerr(e)]));
    let mut data = vec![];
    let _ = sys::read_all(fd.0, &mut data);
    let mut out = String::new();
    for (k, label) in [(b"SigPnd:\t", "Pending (thread)"), (b"ShdPnd:\t", "Pending (process)"),
        (b"SigBlk:\t", "Blocked"), (b"SigIgn:\t", "Ignored"), (b"SigCgt:\t", "Caught")] {
        if let Some(val) = data.split(|&c| c == b'\n').find_map(|line| line.strip_prefix(k)) {
            if let Some(bits) = unsigned(val, 16).filter(|&n| n != 0) {
                out.push_str(label); out.push_str(": ");
                mask(&mut out, bits, ' ');
                out.push('\n');
            }
        }
    }
    output(out.as_bytes());
    0
}

fn target(s: &[u8]) -> Option<(i32, u64)> {
    let Some(i) = rt::memchr(s, b':') else { return Some((signed(s)?, 0)); };
    let pid = signed(&s[..i])?;
    let ino = unsigned(&s[i+1..], 10)?;
    (pid > 0 && ino != 0).then_some((pid, ino))
}
fn pinned(pid: i32, ino: u64) -> Io<Fd> {
    let fd = proc::pidfd(pid)?;
    let mut info = sys::Fs::default();
    fs::check(unsafe { rt::call(138, fd.0 as usize, &mut info as *mut _ as usize, 0, 0, 0, 0) })?;
    if info.kind != 0x50494446 { return Err(95); } // PID_FS_MAGIC
    if ino != 0 && !sys::do_fstat(fd.0).is_some_and(|s| s.ino == ino) { return Err(3); }
    Ok(fd)
}

#[derive(Default)]
struct Control {
    sig: i32, all: bool, show: bool, verbose: bool, require: bool, queue: Option<i32>,
    delays: Vec<(i32, i32)>, out: Lines, errors: u32, count: u32,
}
impl Control {
    fn line(&mut self, args: core::fmt::Arguments<'_>) {
        let _ = self.out.text.write_fmt(args);
        self.out.line();
    }
    fn fatal(&mut self, parts: &[&[u8]]) -> ! {
        say(parts);
        cli::exit(core::mem::take(&mut self.out).finish(1))
    }
    fn timed(&mut self, fd: &Fd, pid: i32) {
        let val = if self.queue.is_some() { 1 } else { self.sig };
        let send = |sig| proc::send_pidfd(fd, sig, Some(val));
        if let Err(e) = send(self.sig) { self.fatal(&[b"pidfd_send_signal() failed: ", &sys::strerr(e)]); }
        let mut p = sys::Pollfd { fd: fd.0, events: 1, revents: 0 };
        for i in 0..self.delays.len() {
            let (ms, sig) = self.delays[i];
            let rc = unsafe { sys::poll(&mut p, 1, ms) };
            if rc > 0 { break; }
            if rc < 0 { self.fatal(&[b"poll() failed: ", &sys::strerr(sys::errno())]); }
            if self.verbose { self.line(format_args!("timeout, sending signal {sig} to pid {pid}")); }
            if let Err(e) = send(sig) { self.fatal(&[b"pidfd_send_signal() failed: ", &sys::strerr(e)]); }
        }
    }
    fn apply(&mut self, arg: Arg, pid: i32, ino: u64, named: bool) -> bool {
        // Pin before inspecting names or handlers. Only report an open error on a match.
        let checked = ino != 0 || !self.delays.is_empty();
        let held = if self.show { None }
            else if checked { Some(pinned(pid, ino)) }
            else if (named || self.require) && pid > 0 { Some(proc::pidfd(pid)) }
            else { None };
        let sig = self.sig;
        if named || self.require {
            let dir = format!("/proc/{pid}");
            if named && !self.all && !sys::do_stat(dir.as_bytes(), true).is_some_and(|s| s.uid == unsafe { sys::getuid() }) { return false; }
            let Ok(fd) = fs::open(fs::CWD, format!("{dir}/stat").as_bytes(), 0, 0) else { return false };
            let mut buf = [0; 1024];
            let len = unsafe { sys::read(fd.0, buf.as_mut_ptr(), buf.len()) };
            if len <= 0 { return false; }
            let stat = &buf[..len as usize];
            if named {
                let Some(pos) = rt::memchr(stat, b'(') else { return false };
                let name = &stat[pos + stat[pos..].iter().take_while(|&&c| c == b'(').count()..];
                let name = &name[..rt::memchr(name, b'\n').map_or(name.len(), |i| i+1)];
                let end = rt::memchr(name, b')').unwrap_or(name.len());
                if &name[..end.min(32)] != arg { return false; }
            }
            if self.require {
                let Some(bits) = rt::memrchr(stat, b')').and_then(|i| stat.get(i+2..))
                    .and_then(|r| r.split(|&c| c == b' ').nth(31)).and_then(|s| unsigned(s, 10)) else { return false };
                if bits & 1u64.wrapping_shl((sig - 1) as u32) == 0 {
                    if self.verbose { self.line(format_args!("not signalling pid {pid}, it has no userspace handler for signal {sig}")); }
                    return false;
                }
            }
        }
        self.count += 1;
        if self.verbose { self.line(format_args!("sending signal {sig} to pid {pid}")); }
        if self.show { self.line(format_args!("{pid}")); return true; }
        let result = if let Some(held) = &held {
            let fd = held.as_ref().unwrap_or_else(|&e| {
                if checked { self.fatal(&[format!("failed to obtain a valid file descriptor for PID {pid}: ").as_bytes(), &sys::strerr(e)]); }
                self.fatal(&[b"pidfd_open() failed: ", &sys::strerr(e)])
            });
            if !self.delays.is_empty() { self.timed(fd, pid); return true; }
            proc::send_pidfd(fd, sig, self.queue)
        } else if let Some(value) = self.queue { proc::sigqueue(pid, sig, value) }
        else if unsafe { sys::kill(pid, sig) } < 0 { Err(sys::errno()) } else { Ok(()) };
        if let Err(e) = result {
            if ino != 0 { self.fatal(&[b"pidfd_send_signal() failed: ", &sys::strerr(e)]); }
            say(&[b"sending signal to ", arg, b" failed: ", &sys::strerr(e)]);
            self.errors += 1;
        }
        true
    }
    fn run(mut self, operands: Args) -> i32 {
        for &arg in operands {
            if let Some((pid, ino)) = target(arg) { self.apply(arg, pid, ino, false); continue; }
            let Some(list) = crate::directory(b"/proc") else { continue };
            let mut found = false;
            for (_, ty, n) in sys::entries(&list) {
                if ty != 4 || !n[0].is_ascii_digit() { continue; }
                if let Some(pid) = signed(&n[..n.len()-1]).filter(|&v| v > 0) { found |= self.apply(arg, pid, 0, true); }
            }
            if !found {
                self.errors += 1;
                self.count += 1;
                say(&[b"cannot find process \"", arg, b"\""]);
            }
        }
        self.out.finish(if self.count == self.errors { 1 } else if self.errors == 0 { 0 } else { 64 })
    }
}
fn conflict(arg: Arg) -> ! { die(1, &[b"--pid and ", arg, b" are mutually exclusive"]) }
fn missing() -> ! { die(1, &[b"not enough arguments"]) }
pub(super) fn run(args: Args) -> i32 {
    let mut c = Control { sig: 15, ..Control::default() };
    let mut explicit = false;
    let mut operands = &args[1..];
    while let Some((&a, rest)) = operands.split_first() {
        if !a.starts_with(b"-") { break; }
        operands = rest;
        match a {
            b"--" => break,
            b"--version" | b"-v" | b"-V" => cli::original(args),
            b"--help" | b"-h" => { output(USAGE); return 0; }
            b"--verbose" => c.verbose = true,
            b"--all" | b"-a" => c.all = true,
            b"--list" | b"-l" | b"-d" | b"--show-process-state" => {
                let names = matches!(a, b"-l" | b"--list");
                if rest.len() > 1 { die(1, &[b"too many arguments"]); }
                if names {
                    if let Some(s) = rest.first() { return list(s); }
                    output(signals(false).as_bytes()); return 0;
                }
                return state(rest.first().unwrap_or_else(|| die(1, &[b"too few arguments"])));
            }
            _ if a.starts_with(b"-l=") || a.starts_with(b"--list=") => return list(&a[rt::memchr(a, b'=').unwrap()+1..]),
            b"-L" | b"--table" => { output(signals(true).as_bytes()); return 0; }
            _ if a.starts_with(b"-d=") || a.starts_with(b"--show-process-state=") => return state(&a[rt::memchr(a, b'=').unwrap()+1..]),
            b"-r" | b"--require-handler" => c.require = true,
            b"-p" | b"--pid" => {
                if explicit { conflict(b"--signal"); }
                if c.queue.is_some() { conflict(b"--queue"); }
                c.show = true;
            }
            b"-s" | b"--signal" => {
                let Some((&s, r)) = rest.split_first() else { missing() };
                if c.show { conflict(b"--signal"); }
                explicit = true;
                c.sig = required(s);
                operands = r;
            }
            b"-q" | b"--queue" | b"--timeout" => {
                let Some((&s, r)) = rest.split_first() else { die(1, &[b"option '", a, b"' requires an argument"]) };
                let timeout = a == b"--timeout";
                if !timeout && c.show { conflict(b"--queue"); }
                let n = number(s, b"argument error");
                operands = r;
                if timeout {
                    let Some((&s, rest)) = r.split_first() else { missing() };
                    c.delays.push((n, required(s)));
                    operands = rest;
                } else { c.queue = Some(n); }
            }
            _ if explicit => { operands = &args[args.len()-rest.len()-1..]; break; }
            _ => {
                c.sig = signal(&a[1..], false).unwrap_or_else(|| die(1, &[b"invalid signal name or number: ", &a[1..]]));
                if c.show { conflict(b"--signal"); }
                explicit = true;
            }
        }
    }
    if operands.is_empty() { missing(); }
    if !c.show {
        if (operands.len() > 1 || c.queue.is_some()) && operands.iter().any(|a| a.contains(&b':')) { cli::original(args); }
        if (c.require || operands.iter().any(|a| target(a).is_none())) && !proc::local_pids() { cli::original(args); }
    }
    c.run(operands)
}
