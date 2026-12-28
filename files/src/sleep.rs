use crate::*;
use bare::{cli::{Long, Options}, num::{self, Kind}, sys::Timespec};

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

pub fn main(args: &[&'static [u8]]) -> i32 {
    if !date::english(b"LC_NUMERIC") || !date::english(b"LC_MESSAGES") { cli::original(args); }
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
        else { say(&[b"invalid time interval ", &date::quoted(a)]); bad = true; }
    }
    if bad { usage1(); }
    let (mut sec, mut ns) = if sum >= i64::MAX as f64 {
        unsafe { rt::call(34, 0, 0, 0, 0, 0, 0); } // pause
        (i64::MAX, 999_999_999)
    } else {
        let sec = sum as i64;
        let frac = (sum - sec as f64) * 1e9;
        let ns = frac as i64 + (frac > frac as i64 as f64) as i64;
        (sec + ns / 1_000_000_000, ns % 1_000_000_000)
    };
    loop {
        let mut left = Timespec { sec: sec.min(24 * 86400), nsec: ns };
        sec -= left.sec;
        ns = 0;
        loop {
            let p = &mut left as *mut _ as usize;
            let r = unsafe { rt::call(230, 0, 0, p, p, 0, 0) }; // clock_nanosleep
            if r == 0 { break; }
            if r != -4 { die(1, &[b"cannot read realtime clock: ", &sys::strerr(-r as i32)]); }
        }
        if sec == 0 { return 0; }
    }
}
