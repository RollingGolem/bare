use super::*;
use bare::{num::{self, Kind}, sys::Timespec};
use core::sync::atomic::{AtomicBool, Ordering};

const VERBOSE: u32 = 256;
const FCNTL: u32 = 257;
const START: u32 = 258;
const LENGTH: u32 = 259;
const LONG: &[Long] = &[
    opt("shared", b's', 0), opt("exclusive", b'x', 0), opt("unlock", b'u', 0),
    opt("nonblocking", b'n', 0), opt("nb", b'n', 0), opt("timeout", b'w', 1), opt("wait", b'w', 1),
    opt("conflict-exit-code", b'E', 1), opt("close", b'o', 0), opt("no-fork", b'F', 0),
    Long("verbose", VERBOSE, 0), Long("fcntl", FCNTL, 0), Long("start", START, 1),
    Long("length", LENGTH, 1), HELP, VERSION,
];
const USAGE: Arg = b"Usage: flock [options] <file|directory> <command> [args...]
       flock [options] <file|directory> -c <command>
       flock [options] <file descriptor>
  -s, --shared                 acquire a shared lock
  -x, --exclusive              acquire an exclusive lock (default)
  -u, --unlock                 release a lock
  -n, --nb, --nonblocking      fail immediately on conflict
  -w, --timeout, --wait SEC    limit the wait in seconds
  -E, --conflict-exit-code N   status on conflict or timeout (default 1)
  -o, --close                  close the descriptor in the child
  -c, --command CMD            run CMD through the shell
  -F, --no-fork                replace flock with the command
      --fcntl                  use an open file description lock
      --start OFFSET           first byte to lock (implies --fcntl)
      --length SIZE            size of lock range (implies --fcntl)
      --verbose                report lock timing and execution
  -h, --help                   show help
  -V, --version                show version
";

fn size(s: &[u8]) -> Result<i64, i32> {
    let s = trim(s);
    let mut s = s.strip_prefix(b"+").unwrap_or(s);
    let base = match s {
        [b'0', b'x' | b'X', ..] => { s = &s[2..]; 16 }
        [b'0', b'b' | b'B', ..] => { s = &s[2..]; 2 }
        [b'0', ..] => 8,
        _ => 10,
    };
    let mut n = digits(&mut s, base)?;
    if s.is_empty() { return Ok(n as i64); }
    let (mut frac, mut zeros) = (0, 0);
    while frac == 0 && s.starts_with(b".") {
        s = &s[1..];
        while s.starts_with(b"0") { s = &s[1..]; zeros += 1; }
        if s.first().is_some_and(u8::is_ascii_digit) { frac = digits(&mut s, 10)?; }
    }
    let (&unit, tail) = s.split_first().ok_or(22)?;
    let power = b"KMGTPEZY".iter().position(|&c| c == unit.to_ascii_uppercase()).ok_or(22)?;
    let factor = match tail { b"" | b"iB" | b"ib" => 1024, b"B" | b"b" => 1000, _ => return Err(22) };
    let mut scale = 1u64;
    for _ in 0..=power {
        n = n.checked_mul(factor).ok_or(34)?;
        scale = scale.checked_mul(factor).unwrap_or(scale);
    }
    // util-linux divides the place value by each digit before scaling.
    let mut div = 10u64;
    while div < frac || zeros > 0 {
        if div >= frac { zeros -= 1; }
        if let Some(v) = div.checked_mul(10) { div = v; } else { frac /= 10; }
    }
    while frac != 0 {
        if let Some(x) = div.checked_div(frac % 10).and_then(|d| scale.checked_div(d)) { n = n.wrapping_add(x); }
        frac /= 10;
        div /= 10;
    }
    Ok(n as i64)
}

// strtold accepts an exact subnormal, but reports an inexact one as ERANGE.
fn underflow(text: &[u8], v: num::Ld) -> bool {
    let hex = text.get(..2).is_some_and(|a| a.eq_ignore_ascii_case(b"0x"));
    let mantissa = text.split(|c| c.to_ascii_lowercase() == if hex { b'p' } else { b'e' }).next().unwrap();
    let mut digits = mantissa.iter().copied().filter(|c| c.is_ascii_hexdigit()).skip_while(|&c| c == b'0');
    if v.m == 0 { return digits.next().is_some(); }
    if hex {
        let Some(last) = mantissa.iter().rposition(|c| c.is_ascii_hexdigit() && *c != b'0') else { return false };
        let n = mantissa[..=last].iter().filter_map(|&c| (c as char).to_digit(16))
            .try_fold(0u128, |n, x| n.checked_mul(16).map(|n| n + x as u128));
        return n.is_none_or(|n| n >> n.trailing_zeros() != (v.m >> v.m.trailing_zeros()) as u128);
    }
    if mantissa.len() < 11000 { return true; }
    let mut exact = vec![];
    num::format(&v, num::Flags::default(), 0, Some(16445), b'g', &mut exact);
    exact.iter().take_while(|&&b| b != b'e').filter(|b| b.is_ascii_digit()).any(|&b| digits.next() != Some(b))
        || digits.any(|b| b != b'0')
}

fn timeout(s: &[u8]) -> Timespec {
    let (v, len) = num::parse(s);
    let text = trim(&s[..len]);
    let text = match text { [b'+' | b'-', t @ ..] => t, _ => text };
    let range = match v.kind {
        Kind::Inf => !text[..3].eq_ignore_ascii_case(b"inf"),
        Kind::Num if v.m < 1 << 63 => underflow(text, v),
        _ => false,
    };
    if range || len == 0 || len != s.len() {
        die(64, &[b"invalid timeout: '", s, if range { b"': Numerical result out of range" } else { b"'" }]);
    }
    if v.kind != Kind::Num || v.m != 0 && v.e >= 0 { return Timespec { sec: i64::MIN, nsec: 0 }; }
    if v.m == 0 || v.e < -84 { return Timespec::default(); }
    let shift = -v.e as u32;
    let sec = (v.m as u128 >> shift) as i64;
    let mut us = (v.m as u128 & ((1u128 << shift) - 1)) * 1_000_000;
    // Round the fractional product to x87 precision before truncating to microseconds.
    let drop = 64u32.saturating_sub(us.leading_zeros());
    if drop > 0 { us += (1 << (drop - 1)) - 1 + (us >> drop & 1); }
    let sign = if v.neg { -1 } else { 1 };
    Timespec { sec: sign * sec, nsec: sign * (us >> shift) as i64 * 1000 }
}

static EXPIRED: AtomicBool = AtomicBool::new(false);
unsafe extern "C" fn alarm(_: i32, info: *const i32, _: usize) {
    if *info.add(2) == -2 { EXPIRED.store(true, Ordering::Relaxed); } // SI_TIMER, not an outside SIGALRM
}

fn arm(t: Timespec) -> i32 {
    let fail = || die(71, &[b"cannot set up timer: ", &sys::strerr(sys::errno())]);
    let action = sys::Sigaction { handler: alarm as *const () as usize, flags: 0x04000004, restorer: rt::rt_sigreturn as *const () as usize, mask: 0 };
    let mut id = 0i32;
    // Repeat in case the first alarm arrives just before we enter the lock syscall.
    let interval = Timespec { sec: t.sec / 100, nsec: if t.sec == 0 { 1 } else { t.sec % 100 } * 10_000_000 };
    let spec = [interval, t];
    unsafe {
        if sys::sigaction(14, &action, core::ptr::null_mut()) < 0 ||
            rt::ret(rt::call(222, 1, 0, &mut id as *mut _ as usize, 0, 0, 0)) < 0 || // timer_create(CLOCK_MONOTONIC)
            rt::ret(rt::call(223, id as usize, 0, spec.as_ptr() as usize, 0, 0, 0)) < 0 { fail(); }
    }
    id
}

fn open(path: Arg, mode: i32) -> (i32, i32) {
    const NOCTTY: i32 = 0o400;
    let mut fd = unsafe { sys::open(path.as_ptr(), mode | NOCTTY | sys::O_CREAT, 0o666) };
    if fd < 0 && sys::errno() == 21 {
        fd = unsafe { sys::open(path.as_ptr(), NOCTTY, 0) };
        if fd >= 0 { return (fd, sys::O_RDONLY); }
    }
    if fd < 0 {
        let e = sys::errno();
        let status = match e { 12 | 23 | 24 => 71, 28 | 30 => 73, _ => 66 };
        die(status, &[b"cannot open lock file ", path, b": ", &sys::strerr(e)]);
    }
    (fd, mode)
}

const SHARED: i32 = 1;
const EXCLUSIVE: i32 = 2;
const UNLOCK: i32 = 8;

struct Lock { op: i32, nowait: bool, ofd: bool, start: i64, len: i64 }
impl Lock {
    fn acquire(&self, fd: i32) -> i32 {
        if !self.ofd {
            let flags = self.op | if self.nowait { 4 } else { 0 };
            return unsafe { rt::call(73, fd as usize, flags as usize, 0, 0, 0, 0) as i32 }; // flock
        }
        let kind = match self.op { SHARED => 0, EXCLUSIVE => 1, _ => 2 };
        // x86-64 struct flock: l_type, SEEK_SET, offsets and l_pid = 0.
        let range = [kind, self.start, self.len, 0];
        let cmd = if self.nowait { 37 } else { 38 }; // F_OFD_SETLK, F_OFD_SETLKW
        unsafe { rt::call(72, fd as usize, cmd, range.as_ptr() as usize, 0, 0, 0) as i32 }
    }
}

pub(super) fn run(args: Args) -> i32 {
    if args.len() < 2 { mistake(b"not enough arguments"); }
    let mut o = options(args, b"wE", LONG);
    let mut lock = Lock { op: EXCLUSIVE, nowait: false, ofd: false, start: 0, len: 0 };
    let (mut close, mut replace, mut verbose) = (false, false, false);
    let (mut wait, mut conflict) = (None, 1);
    while let Some((c, arg)) = o.next() {
        match c {
            VERBOSE => verbose = true,
            FCNTL => lock.ofd = true,
            START | LENGTH => {
                let s = arg.unwrap();
                let value = size(s).unwrap_or_else(|e| {
                    let what: Arg = if c == START { b"start offset" } else { b"length of lock range" };
                    die(64, &[b"invalid as ", what, b": '", s, b"': ", &sys::strerr(e)])
                });
                lock.ofd = true;
                if c == START { lock.start = value; } else { lock.len = value; }
            }
            _ => match c as u8 {
                b's' => lock.op = SHARED,
                b'x' | b'e' => lock.op = EXCLUSIVE,
                b'u' => lock.op = UNLOCK,
                b'n' => lock.nowait = true,
                b'o' => close = true,
                b'F' => replace = true,
                b'w' => wait = Some(timeout(arg.unwrap())),
                b'E' => {
                    conflict = number(arg.unwrap(), b"invalid exit code");
                    if !(0..=255).contains(&conflict) { die(64, &[b"exit code out of range (expected 0 to 255)"]); }
                }
                b'h' | b'V' => return info(c as u8, USAGE),
                b'?' => usage(),
                _ => o.invalid(c),
            },
        }
    }
    if replace && close { die(64, &[b"the --no-fork and --close options are incompatible"]); }
    let Some((&target, mut cmd)) = o.free.split_first() else { die(64, &[b"requires file descriptor, file or directory"]); };
    let shell;
    if let Some(&flag @ (b"-c" | b"--command")) = cmd.first() {
        if cmd.len() != 2 { die(64, &[flag, b" requires exactly one command argument"]); }
        let sh = rt::getenv(b"SHELL").filter(|s| !s.is_empty()).unwrap_or(c"/bin/sh".to_bytes());
        shell = [sh, c"-c".to_bytes(), cmd[1]];
        cmd = &shell;
    }
    let (mut fd, mut mode) = if cmd.is_empty() { (number(target, b"bad file descriptor"), 0) }
        else { open(target, if lock.ofd && lock.op == EXCLUSIVE { sys::O_WRONLY } else { sys::O_RDONLY }) };
    let timer = match wait {
        Some(Timespec { sec: 0, nsec: 0 }) => { lock.nowait = true; None }
        Some(t) => Some(arm(t)),
        None => None,
    };
    let start = if verbose { proc::monotonic_ns() / 1000 } else { 0 };
    loop {
        let mut e = -lock.acquire(fd);
        match e {
            0 => break,
            4 if !EXPIRED.load(Ordering::Relaxed) => continue,
            4 | 11 | 13 => {
                if verbose { return warn(conflict, &[if e == 4 { b"timeout while waiting to get lock" } else { b"failed to get lock" }]); }
                return conflict;
            }
            // NFS can require write access for an exclusive flock.
            5 | 9 if mode != sys::O_RDWR && lock.op != SHARED && !cmd.is_empty() => {
                if unsafe { sys::access(target.as_ptr(), 6) } == 0 {
                    unsafe { sys::close(fd); }
                    (fd, mode) = open(target, sys::O_RDWR);
                    if mode == sys::O_RDWR { continue; }
                }
                e = sys::errno();
            }
            _ => (),
        }
        let name;
        let label = if cmd.is_empty() { name = fd.to_string(); name.as_bytes() } else { target };
        die(if matches!(e, 12 | 37) { 71 } else { 65 }, &[label, b": ", &sys::strerr(e)]);
    }
    if let Some(t) = timer { unsafe { rt::call(226, t as usize, 0, 0, 0, 0, 0); } } // timer_delete
    let mut report = vec![];
    let mut failed = false;
    if verbose {
        let us = proc::monotonic_ns() / 1000 - start;
        report = format!("flock: getting lock took {}.{:06} seconds\n", us / 1_000_000, us % 1_000_000).into_bytes();
        if !cmd.is_empty() { report.extend(b"flock: executing "); report.extend(cmd[0]); report.push(b'\n'); }
        let n = report.len() - buffered(report.len(), buffer_size());
        failed = sys::write_all(1, &report[..n]).is_err();
        report.drain(..n);
    }
    let mut status = 0;
    if !cmd.is_empty() {
        sys::set_signal(sys::SIGCHLD, 0);
        if replace { execute(cmd, false); }
        let pid = unsafe { sys::fork() };
        if pid == 0 {
            if close { unsafe { sys::close(fd); } }
            execute(cmd, false);
        }
        if pid < 0 { status = warn(71, &[b"fork failed: ", &sys::strerr(sys::errno())]); }
        else {
            let (got, st) = proc::wait(pid);
            if got < 0 { status = warn(1, &[b"waitpid failed: ", &sys::strerr(sys::errno())]); }
            else { status = proc::exit_status(st); }
        }
    }
    if failed { cli::write_error(0); }
    output(&report);
    status
}
