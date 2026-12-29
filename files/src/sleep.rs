#![forbid(unsafe_code)]
use crate::*;
use bare::{path, proc, cli::{Long, Options}, num::{self, Kind}, sys::Timespec};

const HELP: &[u8] = b"Usage: sleep NUMBER[SUFFIX]...
Pause for the sum of the intervals. Numbers can include fractions.
Use s for seconds (the default), m for minutes, h for hours, d for days.
";
const LONG: &[Long] = &[Long("help", 256, 0), Long("version", 257, 0)];

fn interval(s: &[u8]) -> Option<f64> {
    if s.len() == 1 && s[0].is_ascii_digit() {
        return Some(if s == b"0" { 0. } else { ((s[0] - b'0') as f64).next_up().next_up() });
    }
    let (v, n) = num::parse(s);
    let factor = match &s[n..] { b"" | b"s" => 1., b"m" => 60., b"h" => 3600., b"d" => 86400., _ => return None };
    if n == 0 || v.kind == Kind::Nan { return None; }
    if v.kind == Kind::Inf { return (!v.neg).then_some(f64::INFINITY); }
    if v.m == 0 {
        // A nonzero mantissa too small to represent still takes a nanosecond.
        let x = s[..n].trim_ascii_start();
        let x = if matches!(x.first(), Some(b'+' | b'-')) { &x[1..] } else { x };
        let hex = x.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(b"0x"));
        if !x.split(|c| c.to_ascii_lowercase() == if hex { b'p' } else { b'e' }).next()?.iter().any(|&c| c != b'0' && c.is_ascii_hexdigit()) { return Some(0.); }
    }
    if v.neg { return None; }
    if v.e > 0 { return Some(f64::INFINITY); }
    let x = v.m as f64 * f64::from_bits(((v.e + 1023).max(0) as u64) << 52);
    Some((x.next_up() * factor).next_up())
}

/// Agents sleep to wait for a job, then read its log. So an agent's sleep also ends when the last program that was writing
/// a file named in the agent's command closes it. Returns early if there is no such file, true if it ended the sleep.
fn finished(sec: i64, ns: i64) -> bool {
    if !sys::read_file(b"/proc/self/cgroup").is_ok_and(|c| sys::find(&c, b"/app-t3code-agents.slice/").is_some()) { return false; }
    let parent = |f: &str| sys::read_file(format!("/proc/{}/{f}", sys::getppid()).as_bytes()).unwrap_or_default();
    let mut text = parent("cmdline");
    // Claude Code passes some commands in a variable.
    for v in parent("environ").split(|&c| c == 0).filter(|v| v.starts_with(b"__CLAUDE_CC_COMMAND_TEXT=")) { text.extend(v); }
    let start = proc::monotonic_ns();
    let logs = written(&text);
    let Ok(events) = bare::fs::inotify() else { return false };
    if logs.is_empty() || logs.iter().all(|l| bare::fs::watch(events.0, l, 8).is_err()) { return false; } // IN_CLOSE_WRITE
    loop {
        let open = written(&text);
        if let Some(l) = logs.iter().find(|l| !open.contains(l)) {
            // A script that appends line by line opens it again.
            sys::nanosleep(Timespec { sec: 0, nsec: 500_000_000 });
            if !written(&text).contains(l) {
                say(&[format!("woke after {} of {sec} s: nothing writes to ", (proc::monotonic_ns() - start) / 1_000_000_000).as_bytes(), l, b" any more"]);
                return true;
            }
        }
        let left = sec.saturating_mul(1_000_000_000).saturating_add(ns).saturating_add(start) - proc::monotonic_ns();
        if left <= 0 { return true; }
        let mut p = sys::Pollfd { fd: events.0, events: 1, revents: 0 };
        if p.poll((left / 1_000_000 + 1).min(i32::MAX as i64) as i32) > 0 { while sys::read(events.0, &mut [0; 4096]) > 0 {} }
    }
}
/// Files that other programs have open for writing and whose names are in the text.
fn written(text: &[u8]) -> Vec<Vec<u8>> {
    let word = |c: Option<&u8>| c.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'));
    let named = |name: &[u8]| {
        let mut at = 0;
        while let Some(i) = sys::find(&text[at..], name) {
            let (a, b) = (at + i, at + i + name.len());
            // A full stop may also end a sentence, but then this only sleeps on.
            if !(a > 0 && word(text.get(a - 1))) && !word(text.get(b)) { return true; }
            at = a + 1;
        }
        false
    };
    let files = |pid: &[u8]| {
        let mut o = vec![];
        let base = [b"/proc/", pid].concat();
        let _ = sys::visit(&[&base[..], b"/fd"].concat(), |n, _| {
            let Ok(path) = path::readlink(&[&base[..], b"/fd/", n].concat()) else { return };
            let name = path::base(&path);
            if !path.starts_with(b"/") || path.starts_with(b"/dev/") || name.len() < 3 || !named(name) { return; }
            let info = sys::read_file(&[&base[..], b"/fdinfo/", n].concat()).unwrap_or_default();
            // The last octal digit of the flags is the access mode.
            let mode = sys::find(&info, b"flags:").and_then(|i| info[i..].split(|&c| c == b'\n').next()?.last().copied());
            if mode.is_some_and(|m| m & 3 != 0) { o.push(path); }
        });
        o
    };
    let own = files(b"self");
    let mut o = vec![];
    let _ = sys::visit(b"/proc", |pid, _| if pid[0].is_ascii_digit() { o.extend(files(pid).into_iter().filter(|p| !own.contains(p))); });
    o.sort();
    o.dedup();
    o
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    if args.len() == 1 { say(&[b"missing operand"]); usage1(); }
    let mut o = Options::new(args, b"", b"", LONG, usage1);
    let mut words = &args[1..];
    if words.iter().any(|a| a.len() > 1 && a[0] == b'-') {
        if let Some((c, _)) = o.next() {
            match c { 256 => { cli::write(HELP); return 0; } 257 => return about(), _ => o.invalid(c) }
        }
        words = &o.free;
    }
    let mut sum = 0.;
    let mut bad = false;
    for &a in words {
        if let Some(x) = interval(a) { sum += x; if sum > 0. { sum = sum.next_up(); } }
        else { say(&[b"invalid time interval ", &quoted(a)]); bad = true; }
    }
    if bad { usage1(); }
    let (mut sec, mut ns) = if sum >= i64::MAX as f64 {
        sys::pause();
        (i64::MAX, 999_999_999)
    } else {
        let sec = sum as i64;
        let frac = (sum - sec as f64) * 1e9;
        let ns = frac as i64 + (frac > frac as i64 as f64) as i64;
        (sec + ns / 1_000_000_000, ns % 1_000_000_000)
    };
    if sec >= 5 && finished(sec, ns) { return 0; }
    loop {
        let left = Timespec { sec: sec.min(24 * 86400), nsec: ns };
        sec -= left.sec;
        ns = 0;
        if let Err(e) = sys::sleep_realtime(left) { die(1, &[b"cannot read realtime clock: ", &sys::strerr(e)]); }
        if sec == 0 { return 0; }
    }
}
