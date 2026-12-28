use super::*;
use bare::num::{self, Kind};
use signal::{bit, mask};

const ALRM: i32 = 14;
const CHLD: i32 = sys::SIGCHLD;
const KILL: i32 = 9;
const CONT: i32 = 18;
const ALWAYS: u64 = bit(CHLD) | bit(ALRM);

/// Round nonzero intervals up to a nanosecond. Zero alone disables the timer.
fn interval(s: &[u8], args: Args) -> u64 {
    if s.contains(&b',') || !s.is_ascii() {
        let locale = [b"LC_ALL".as_slice(), b"LC_NUMERIC", b"LANG"].into_iter().find_map(|k| rt::getenv(k).filter(|v| !v.is_empty())).unwrap_or(b"C");
        if !matches!(locale, b"C" | b"POSIX" | b"C.UTF-8" | b"C.utf8") && !locale.starts_with(b"en_") { cli::original(args); }
    }
    let bad = || mistake(&[b"invalid time interval ", &quoted(s)]);
    let (v, len) = num::parse(s);
    let scale: u128 = match &s[len..] {
        b"" | b"s" => 1, b"m" => 60, b"h" => 3600, b"d" => 86400, _ => bad(),
    };
    if len == 0 || v.kind == Kind::Nan { bad(); }
    if v.m == 0 && v.kind == Kind::Num {
        // Even a positive value too small to represent must time out.
        let hex = s[..len].iter().any(|&c| c == b'x' || c == b'X');
        let mantissa = s[..len].split(|c| c.to_ascii_lowercase() == if hex { b'p' } else { b'e' }).next().unwrap();
        if !mantissa.iter().any(|&c| c != b'0' && c.is_ascii_hexdigit()) { return 0; }
        if !v.neg { return 1; }
    }
    if v.neg { bad(); }
    if v.kind == Kind::Inf || v.e >= 0 { return i64::MAX as u64; }
    if v.e <= -128 { return 1; }
    (v.m as u128 * scale * 1_000_000_000).div_ceil(1 << -v.e).min(i64::MAX as u128) as u64
}

fn now() -> u64 {
    let t = sys::now(1); // CLOCK_MONOTONIC
    t.sec as u64 * 1_000_000_000 + t.nsec as u64
}

pub(super) fn run(args: Args) -> i32 {
    const LONG: &[Long] = &[
        opt("foreground", b'f', 0), opt("kill-after", b'k', 1), opt("preserve-status", b'p', 0),
        opt("signal", b's', 1), opt("verbose", b'v', 0), HELP, VERSION,
    ];
    let (mut foreground, mut preserve, mut verbose) = (false, false, false);
    let (mut sig, mut after) = (15, 0);
    let mut o = options(args, b"ks", LONG);
    while let Some((c, a)) = o.next() {
        match c {
            256 | 257 => return info(c, b"Usage: timeout [OPTION]... DURATION COMMAND [ARG]...\nStop COMMAND after DURATION (seconds, or suffix s, m, h, d). 0 disables the timer.\n  -f, --foreground       signal only COMMAND, in the current process group\n  -k, --kill-after=TIME  send KILL this long after the first signal\n  -p, --preserve-status  keep COMMAND's exit status instead of 124 on timeout\n  -s, --signal=SIGNAL    send SIGNAL instead of TERM\n  -v, --verbose          report signals sent\n"),
            0x66 => foreground = true,
            0x6b => after = interval(a.unwrap(), args),
            0x70 => preserve = true,
            0x73 => sig = signal::parse(a.unwrap(), true),
            0x76 => verbose = true,
            _ => o.invalid(c),
        }
    }
    if o.free.len() < 2 { invalid(); }
    let duration = interval(o.free[0], args);
    let cmd = &o.free[1..];
    // STOP suspends the monitor itself; ignoring CHLD can discard the exit status.
    if !foreground && matches!(sig, CHLD | 19) { cli::original(args); }
    if !foreground {
        // Never broadcast into the caller's group, even if setpgid is denied.
        let r = unsafe { rt::ret(rt::call(109, 0, 0, 0, 0, 0, 0)) };
        if r < 0 && unsafe { rt::call(111, 0, 0, 0, 0, 0, 0) != sys::getpid() as isize } {
            die(125, &[b"cannot create process group: ", &sys::strerr(sys::errno())]);
        }
    }

    // Block termination signals across fork and consume them synchronously with
    // SIGCHLD. No handler can signal the child after waitpid releases its PID.
    let mut watch = !(bit(KILL) | bit(CONT) | bit(19) | bit(20) | bit(21) | bit(22) | bit(23) | bit(28) | signal::RESERVED);
    if sig != 0 && !matches!(sig, 9 | 19 | 21 | 22 | 32 | 33) { watch |= bit(sig); }
    let old = mask(0, Some(&watch)) & !ALWAYS;
    watch &= !old;
    sys::set_signal(CHLD, 0);
    sys::set_signal(ALRM, 0);
    if sig != 0 && !matches!(sig, 9 | 19 | 32 | 33) { sys::set_signal(sig, 0); }
    sys::set_signal(21, 1);
    sys::set_signal(22, 1);
    let pid = unsafe { sys::fork() };
    if pid < 0 { die(125, &[b"fork system call failed: ", &sys::strerr(sys::errno())]); }
    if pid == 0 {
        sys::set_signal(21, 0);
        sys::set_signal(22, 0);
        mask(2, Some(&old));
        cli::exit(failed(cmd[0], exec(cmd, None, None)));
    }

    let mut deadline = (duration != 0).then(|| now() + duration);
    let mut expired = false;
    let mut status = 0;
    loop {
        let r = unsafe { sys::waitpid(pid, &mut status, 1) }; // WNOHANG
        if r == pid { break; }
        if r < 0 {
            if sys::errno() == sys::EINTR { continue; }
            die(125, &[b"error waiting for command: ", &sys::strerr(sys::errno())]);
        }
        let timeout = deadline.map(|t| {
            let ns = t.saturating_sub(now());
            sys::Timespec { sec: (ns / 1_000_000_000) as i64, nsec: (ns % 1_000_000_000) as i64 }
        });
        let ts = timeout.as_ref().map_or(0, |t| t as *const _ as usize);
        let event = unsafe { rt::call(128, &watch as *const _ as usize, 0, ts, 8, 0, 0) } as i32; // rt_sigtimedwait
        let send = match event {
            CHLD | -4 => continue,
            -11 => { expired = true; deadline = None; sig }
            ALRM => { expired = true; sig }
            n if n < 0 => {
                unsafe { sys::kill(pid, KILL); }
                bare::proc::wait(pid);
                die(125, &[b"error waiting for signal: ", &sys::strerr(-n)]);
            }
            n if sys::get_signal(n) == 1 => continue,
            n => n,
        };
        if after != 0 {
            // An outside signal starts escalation without cancelling the first timer.
            let kill_at = now() + after;
            deadline = Some(deadline.unwrap_or(kill_at).min(kill_at));
            sig = KILL;
            after = 0;
        }
        if verbose {
            let name = if matches!(send, 32 | 33) { send.to_string() } else { signal::name(send) };
            say(&[b"sending signal ", name.as_bytes(), b" to command ", &quoted(cmd[0])]);
        }
        unsafe {
            sys::kill(pid, send);
            if !foreground {
                // The direct child can have left our group. Signal both, and
                // stop listening to our own broadcast.
                if send != 0 { watch &= !bit(send); }
                if send == ALRM { deadline = None; } // GNU now ignores even its timer's ALRM.
                sys::kill(0, send);
                if send != KILL && send != CONT {
                    watch &= !bit(CONT);
                    sys::kill(pid, CONT);
                    sys::kill(0, CONT);
                }
            }
        }
    }
    let signal = status & 127;
    if status & 128 != 0 { say(&[b"the monitored command dumped core"]); }
    if expired && !preserve && signal != KILL { return 124; }
    if signal == 0 { return status >> 8; }
    if !expired {
        // Preserve signal death for the invoking shell without a second core.
        unsafe {
            rt::call(157, 4, 0, 0, 0, 0, 0); // prctl(PR_SET_DUMPABLE, 0)
            sys::set_signal(signal, 0);
            mask(1, Some(&bit(signal)));
            sys::kill(sys::getpid(), signal);
        }
    }
    128 + signal
}
