use super::*;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Level { None, Records, #[default] Transfer, Progress }

static PENDING: AtomicU8 = AtomicU8::new(0);
extern "C" fn signal(sig: i32) { PENDING.fetch_or(if sig == sys::SIGINT { 2 } else { 1 }, Relaxed); }

#[derive(Default)]
pub(super) struct Stats {
    pub read: [usize; 2], pub written: [usize; 2], pub bytes: usize, pub truncated: usize,
    pub write_error: bool, level: Level, start: usize, next: usize, line: usize,
}
const SECOND: usize = 1_000_000_000;
fn now() -> usize { let t = sys::now(1); t.sec as usize * SECOND + t.nsec as usize }

impl Stats {
    pub fn new(level: Level) -> Self {
        let handler = sys::Sigaction::handler(signal);
        if !sys::get_signal(sys::SIGINT).ignored() { sys::set_signal(sys::SIGINT, handler); }
        if rt::getenv(b"POSIXLY_CORRECT").is_none() { sys::set_signal(10, handler); }
        Stats { level, ..Stats::default() }
    }
    pub fn start(&mut self) {
        if matches!(self.level, Level::Transfer | Level::Progress) {
            self.start = now();
            self.next = self.start + SECOND;
        }
    }
    /// Only the counter update runs inside the signal handler.
    pub fn check(&mut self) {
        if PENDING.load(Relaxed) == 0 { return; }
        let pending = PENDING.swap(0, Relaxed);
        self.report();
        if pending & 2 != 0 {
            sys::set_signal(sys::SIGINT, sys::SIG_DFL);
            sys::kill(sys::getpid(), sys::SIGINT);
            cli::exit(130);
        }
    }
    pub fn tick(&mut self) {
        self.check();
        if self.level == Level::Progress {
            let time = now();
            if time >= self.next {
                let mut text = vec![b'\r'];
                self.rate(&mut text, time - self.start, true);
                let old = core::mem::replace(&mut self.line, text.len());
                if old > text.len() { text.resize(old, b' '); }
                self.write_error |= sys::write_all(2, &text).is_err();
                self.next = time + SECOND;
            }
        }
    }
    pub fn report(&mut self) {
        if self.level == Level::None { return; }
        let mut text = Vec::new();
        if self.line != 0 { text.push(b'\n'); self.line = 0; }
        text.extend(format!("{}+{} records in\n{}+{} records out\n", self.read[0], self.read[1], self.written[0], self.written[1]).bytes());
        if self.truncated != 0 { text.extend(format!("{} truncated record{}\n", self.truncated, if self.truncated == 1 { "" } else { "s" }).bytes()); }
        if self.level != Level::Records { self.rate(&mut text, (now() - self.start).max(1), false); text.push(b'\n'); }
        self.write_error |= sys::write_all(2, &text).is_err();
    }
    fn rate(&self, text: &mut Vec<u8>, ns: usize, progress: bool) {
        let b = self.bytes as u128;
        text.extend(format!("{} byte{}", self.bytes, if b == 1 { "" } else { "s" }).bytes());
        if b >= 1000 {
            text.extend(b" ("); units(text, b, 1000, false);
            if b >= 1024 { text.extend(b", "); units(text, b, 1024, false); }
            text.push(b')');
        }
        text.extend(b" copied, ");
        if progress { text.extend((ns / SECOND).to_string().bytes()); }
        else {
            let drop = ns.ilog10().saturating_sub(5);
            let n = nearest(ns as u128, 10u128.pow(drop));
            let (s, k) = general(false, n, 9 - drop as i32, 6);
            text.extend_from_slice(&s[..k]);
        }
        text.extend(b" s, ");
        units(text, nearest(b * SECOND as u128, ns as u128), 1000, true);
        text.extend(b"/s");
    }
}

fn nearest(n: u128, d: u128) -> u128 {
    let (q, r) = (n / d, n % d);
    q + (r * 2 > d || r * 2 == d && q & 1 == 1) as u128
}

fn units(text: &mut Vec<u8>, n: u128, base: u128, rate: bool) {
    let (mut power, mut unit) = (base, 0);
    while unit < 9 && n >= power * base - power / 2 { power *= base; unit += 1; }
    let tenths = nearest(n * 10, power);
    if tenths < if rate { 1000 } else { 100 } { text.extend(format!("{}.{}", tenths / 10, tenths % 10).bytes()); }
    else { text.extend(nearest(n, power).to_string().bytes()); }
    text.push(b' ');
    text.push(if base == 1000 { b"kMGTPEZYRQ"[unit] } else { b"KMGTPEZYRQ"[unit] });
    if base == 1024 { text.push(b'i'); }
    text.push(b'B');
}
