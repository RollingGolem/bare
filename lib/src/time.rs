// Local time from TZif files or POSIX TZ strings, and strftime.
#![forbid(unsafe_code)]
use crate::{prelude::*, thread::Lock};
use alloc::sync::Arc;
use crate::sys::{read_file, Timespec, Tm};
use core::sync::atomic::{AtomicI64, Ordering::Relaxed};

#[derive(Clone, Copy)]
enum When { J(i64), N(i64), M(i64, i64, i64) }
#[derive(Clone)]
struct Rule { std: (i64, Name), dst: Option<(i64, Name, (When, i64), (When, i64))> }
pub struct Zone {
    leaps: Vec<(i64, i64)>, at: Vec<i64>, idx: Vec<u8>,
    types: Vec<(i32, bool, Name)>, rule: Option<Rule>,
}
/// A broken-down time can outlive a TZ change. Common names fit in one
/// word. Long, possibly overlapping names share the original TZif table.
#[derive(Clone)]
pub struct Name(Abbr);
#[derive(Clone)]
enum Abbr { Short(u8, [u8; 8]), Table(Arc<[u8]>, u8) }
impl Name {
    fn short(s: &[u8]) -> Option<Self> {
        let mut b = [0; 8];
        let n = s.iter().take(9).position(|&x| x == 0).unwrap_or(s.len());
        b.get_mut(..n)?.copy_from_slice(&s[..n]);
        Some(Self(Abbr::Short(n as u8, b)))
    }
    pub fn new(s: &[u8]) -> Self {
        Self::short(s).unwrap_or_else(|| Self(Abbr::Table(s.into(), 0)))
    }
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        match &self.0 {
            Abbr::Short(n, s) => &s[..*n as usize],
            Abbr::Table(t, i) => {
                let b = &t[*i as usize..];
                &b[..crate::sys::find_byte(b, 0).unwrap_or(b.len())]
            }
        }
    }
}
struct Cache { tz: Option<Option<Vec<u8>>>, zone: Option<Zone> }
static CACHE: Lock<Cache> = Lock::new(Cache { tz: None, zone: None });
// mktime reuses its last offset even when TZ changes between input lines.
static GUESS: AtomicI64 = AtomicI64::new(0);
pub fn set_tz(v: Option<Vec<u8>>) {
    CACHE.with(|c| if c.tz.as_ref() != Some(&v) { c.tz = Some(v); c.zone = None; });
}
pub fn clear_tz() { CACHE.with(|c| { c.tz = None; c.zone = None; }); }
/// An explicit TZ in a date expression belongs only to that parse.
pub(crate) fn in_zone<T>(name: Option<&[u8]>, f: impl FnOnce(&Zone) -> T) -> T {
    if let Some(n) = name { return f(&load(Some(n))); }
    CACHE.with(|c| {
        let zone = c.zone.get_or_insert_with(|| load(match &c.tz {
            Some(v) => v.as_deref(), None => crate::rt::getenv(b"TZ"),
        }));
        f(zone)
    })
}

fn days(y: i64, m: i64, d: i64) -> i64 { // days since 1970 of a proleptic Gregorian date, m from 1
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}
fn leap(y: i64) -> bool { y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) }
pub(crate) fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}
impl When {
    fn day(self, y: i64) -> i64 {
        let jan = days(y, 1, 1);
        match self {
            When::J(n) => jan + n - 1 + (leap(y) && n >= 60) as i64,
            When::N(n) => jan + n,
            When::M(m, w, d) => {
                let first = days(y, m, 1);
                let mut r = first + (d - (first + 4).rem_euclid(7)).rem_euclid(7) + (w - 1) * 7;
                let end = if m == 12 { days(y + 1, 1, 1) } else { days(y, m + 1, 1) };
                while r >= end { r -= 7; }
                r
            }
        }
    }
}
struct Cur<'a> { s: &'a [u8], i: usize }
impl Cur<'_> {
    fn peek(&self) -> u8 { self.s.get(self.i).copied().unwrap_or(0) }
    fn eat(&mut self, c: u8) -> bool { let r = self.peek() == c && self.i < self.s.len(); self.i += r as usize; r }
    fn num(&mut self) -> Option<i64> { let st = self.i; let mut n = 0i64; while self.peek().is_ascii_digit() { n = (n * 10 + (self.peek() - b'0') as i64).min(99999); self.i += 1; } if self.i > st { Some(n) } else { None } }
    fn name(&mut self) -> Option<Name> {
        let q = self.eat(b'<');
        let st = self.i;
        while self.i < self.s.len() && (self.peek().is_ascii_alphabetic() || q && (self.peek().is_ascii_digit() || matches!(self.peek(), b'+' | b'-'))) { self.i += 1; }
        let n = &self.s[st..self.i];
        if n.len() < 3 || q && !self.eat(b'>') { None } else { Some(Name::new(n)) }
    }
    fn time(&mut self, max: i64) -> Option<i64> {
        let neg = self.peek() == b'-';
        if matches!(self.peek(), b'-' | b'+') { self.i += 1; }
        let mut t = self.num()?.min(max) * 3600;
        if self.eat(b':') { t += self.num().unwrap_or(0).min(59) * 60; if self.eat(b':') { t += self.num().unwrap_or(0).min(59); } }
        Some(if neg { -t } else { t })
    }
    fn rule(&mut self) -> Option<(When, i64)> {
        let w = if self.eat(b'J') { let n = self.num()?; if !(1..=365).contains(&n) { return None; } When::J(n) } else if self.eat(b'M') {
            let m = self.num()?; if !self.eat(b'.') { return None; } let w = self.num()?; if !self.eat(b'.') { return None; } let d = self.num()?;
            if !(1..=12).contains(&m) || !(1..=5).contains(&w) || d > 6 { return None; }
            When::M(m, w, d)
        } else { let n = self.num()?; if n > 365 { return None; } When::N(n) };
        Some((w, if self.eat(b'/') { self.time(167)? } else { 7200 }))
    }
}
fn posix(s: &[u8]) -> Rule {
    let mut c = Cur { s, i: 0 };
    let Some(n) = c.name() else { return Rule { std: (0, Name::new(b"")), dst: None } };
    let Some(off) = c.time(24) else { return Rule { std: (0, n), dst: None } };
    let std = (-off, n);
    let Some(d) = c.name() else { return Rule { std, dst: None } };
    let doff = match c.peek() { b',' | 0 => std.0 + 3600, _ => match c.time(24) { Some(t) => -t, None => std.0 + 3600 } };
    let default = ((When::M(3, 2, 0), 7200), (When::M(11, 1, 0), 7200));
    let (a, b) = if c.eat(b',') { match c.rule().and_then(|a| if c.eat(b',') { c.rule().map(|b| (a, b)) } else { None }) { Some(x) => x, None => default } } else { default };
    Rule { std, dst: Some((doff, d, a, b)) }
}
fn tzif(b: &[u8]) -> Option<Zone> {
    let u = |i: usize| b.get(i..i + 4).map(|x| u32::from_be_bytes(x.try_into().unwrap()) as usize);
    let head = |p: usize| -> Option<[usize; 6]> { if b.get(p..p + 4)? != b"TZif" { return None; } Some([u(p + 20)?, u(p + 24)?, u(p + 28)?, u(p + 32)?, u(p + 36)?, u(p + 40)?]) };
    let mut h = head(0)?;
    let (mut p, mut w) = (44, 4);
    if b[4] >= b'2' { p = 44 + h[3] * 5 + h[4] * 6 + h[5] + h[2] * 8 + h[1] + h[0]; h = head(p)?; p += 44; w = 8; }
    let [isut, isstd, leap, times, types, chars] = h;
    let end = p + times * (w + 1) + types * 6 + chars + leap * (w + 4) + isstd + isut;
    if !(1..=256).contains(&types) || end > b.len() { return None; }
    let stamp = |i: usize| {
        let x = &b[i..i + w];
        if w == 8 { i64::from_be_bytes(x.try_into().unwrap()) } else { i32::from_be_bytes(x.try_into().unwrap()) as i64 }
    };
    let at = (0..times).map(|k| stamp(p + k * w)).collect();
    let leaps = (0..leap).map(|k| {
        let i = p + times * (w + 1) + types * 6 + chars + k * (w + 4);
        (stamp(i), i32::from_be_bytes(b[i + w..i + w + 4].try_into().unwrap()) as i64)
    }).collect();
    let idx: Vec<u8> = b[p + times * w..][..times].to_vec();
    if idx.iter().any(|&k| k as usize >= types) { return None; }
    let ty = p + times * (w + 1);
    // Designations can overlap. Keep the table and its byte offsets intact.
    let names = &b[ty + types * 6..][..chars];
    if names.last() != Some(&0) { return None; }
    let mut info = Vec::with_capacity(types);
    let mut table = None;
    for x in b[ty..][..types * 6].chunks_exact(6) {
        let name = Name::short(names.get(x[5] as usize..).filter(|s| !s.is_empty())?)
            .unwrap_or_else(|| Name(Abbr::Table(Arc::clone(table.get_or_insert_with(|| names.into())), x[5])));
        info.push((i32::from_be_bytes(x[..4].try_into().unwrap()), x[4] != 0, name));
    }
    let foot = if w == 8 && b.get(end) == Some(&b'\n') { let f = &b[end + 1..]; &f[..f.iter().position(|&c| c == b'\n').unwrap_or(0)] } else { &[] };
    Some(Zone { leaps, at, idx, types: info, rule: if foot.is_empty() { None } else { Some(posix(foot)) } })
}
fn load(want: Option<&[u8]>) -> Zone {
    let plain = |r: Rule| Zone { leaps: vec![], at: vec![], idx: vec![], types: vec![], rule: Some(r) };
    let utc = || plain(Rule { std: (0, Name::new(b"UTC")), dst: None });
    let Some(s) = want else { return read_file(b"/etc/localtime").ok().and_then(|b| tzif(&b)).unwrap_or_else(utc); };
    let s = s.strip_prefix(b":").unwrap_or(s);
    if s.is_empty() || s == b"UTC0" { return utc(); }
    let dir = crate::rt::getenv(b"TZDIR").filter(|p| !p.is_empty()).unwrap_or(b"/usr/share/zoneinfo");
    let path = if s[0] == b'/' { s.to_vec() } else { [dir, b"/", s].concat() };
    if crate::sys::do_stat(&path, true).is_some_and(|st| st.mode & crate::sys::S_IFMT == crate::sys::S_IFREG && (44..=1<<24).contains(&st.size)) {
        if let Some(z) = read_file(&path).ok().and_then(|b| tzif(&b)) { return z; }
    }
    plain(posix(s))
}
/// Offset, daylight flag and designation in effect at t.
fn look(z: &Zone, t: i64) -> (i64, bool, &Name) {
    let k = z.at.partition_point(|&a| a <= t);
    if k == z.at.len() { if let Some(r) = &z.rule {
        let std = (r.std.0, false, &r.std.1);
        let Some((off, name, a, b)) = &r.dst else { return std };
        let y = civil(t.div_euclid(86400)).0.max(1970); // glibc has no earlier rules
        // The system's recurring rules count days since 1970 in a signed int.
        let day = |when: &When| when.day(y) as i32 as i64 * 86400;
        let (s, e) = (day(&a.0) + a.1 - r.std.0, day(&b.0) + b.1 - off);
        let on = if s <= e { s <= t && t < e } else { !(e <= t && t < s) };
        return if on { (*off, true, name) } else { std };
    } }
    let i = if k == 0 { z.types.iter().position(|t| !t.1).unwrap_or(0) } else { z.idx[k - 1] as usize };
    let x = &z.types[i];
    (x.0 as i64, x.1, &x.2)
}
// TZif leap records pair each change's epoch second with the accumulated correction.
fn correction(z: &Zone, t: i64) -> (i64, bool) {
    let k = z.leaps.partition_point(|&(at, _)| at <= t);
    if k == 0 { return (0, false); }
    let (at, n) = z.leaps[k-1];
    (n, at == t && n > if k == 1 { 0 } else { z.leaps[k-2].1 })
}
fn from_posix(z: &Zone, t: i64) -> i64 {
    let k = z.leaps.partition_point(|&(at, n)| at.saturating_sub(n) < t);
    if k == 0 { t } else { t.saturating_add(z.leaps[k-1].1) }
}
/// Seconds since 1970 of a date and seconds into it, by UTC's clock. Months and days may be beyond their range.
pub fn utc(y: i64, m: i64, d: i64, s: i64) -> i64 { days(y + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1, 1).saturating_add(d - 1).saturating_mul(86400).saturating_add(s) }
pub fn weekday(y: i64, m: i64, d: i64) -> i64 { (utc(y, m, d, 0).div_euclid(86400) + 4).rem_euclid(7) }
/// Days in a month.
pub fn month(y: i64, m: i64) -> i64 { (utc(y, m + 1, 1, 0) - utc(y, m, 1, 0)) / 86400 }
pub fn epoch(y: i64, m: i64, d: i64, s: i64) -> i64 { in_zone(None, |z| z.epoch(y, m, d, s)) }
pub fn epoch_by(t: i64, dst: bool) -> i64 { in_zone(None, |z| z.epoch_by(t, dst)) }
pub fn checked_local(t: i64) -> Option<Tm> { in_zone(None, |z| z.checked_local(t)) }
pub fn local(t: i64) -> Tm { in_zone(None, |z| z.local(t)) }

impl Zone {
    /// Read the command's zone once for a batch of dates.
    pub fn system(utc: bool) -> Self { load(if utc { Some(b"UTC0") } else { crate::rt::getenv(b"TZ") }) }
    pub(crate) fn has_leaps(&self) -> bool { !self.leaps.is_empty() }
    /// Like mktime, start from the previous offset to resolve a repeated hour.
    pub(crate) fn epoch(&self, y: i64, m: i64, d: i64, s: i64) -> i64 {
        let t = utc(y, m, d, s);
        let at = |off| look(self, t.saturating_sub(off));
        let a = at(GUESS.load(Relaxed));
        let b = at(a.0);
        // Oscillation signals a gap. Prefer the standard-time offset if one side has it.
        let offset = if a.0 != b.0 && at(b.0).0 != b.0 && !a.1 && b.1 { a.0 } else { b.0 };
        GUESS.store(offset, Relaxed);
        from_posix(self, t.saturating_sub(offset))
    }
    /// The time at which the local clock would show what it does at t, if daylight saving time were on or off.
    pub(crate) fn epoch_by(&self, t: i64, dst: bool) -> i64 {
        let now = look(self, t);
        if now.1 == dst { return t; }
        let off = (1..14).flat_map(|k| [k, -k]).map(|k| look(self, t + k * 28 * 86400)).find(|x| x.1 == dst)
            .map_or(if dst { now.0 + 3600 } else { now.0 - 3600 }, |x| x.0);
        GUESS.store(off, Relaxed);
        t + now.0 - off
    }
    pub fn checked_local(&self, t: i64) -> Option<Tm> {
        if t.unsigned_abs() > 67_760_000_000_000_000 {
            let y = civil(t.checked_add(look(self, t).0 - correction(self, t).0)?.div_euclid(86400)).0;
            i32::try_from(y - 1900).ok()?;
        }
        Some(self.local(t))
    }
    pub(crate) fn local(&self, t: i64) -> Tm {
        let (off, dst, name) = look(self, t);
        let (corr, leap) = correction(self, t);
        let l = t.saturating_add(off - corr);
        let (d, s) = (l.div_euclid(86400), l.rem_euclid(86400));
        let (y, m, dd) = civil(d);
        Tm { sec: (s % 60) as i32 + leap as i32, min: (s / 60 % 60) as i32, hour: (s / 3600) as i32, mday: dd as i32, mon: m as i32 - 1, year: (y - 1900) as i32, wday: (d + 4).rem_euclid(7) as i32, yday: (d - days(y, 1, 1)) as i32, isdst: dst as i32, gmtoff: off, zone: name.clone() }
    }
}

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
fn iso(t: &Tm) -> (i64, i64) {
    let y = t.year as i64 + 1900;
    let w = (t.yday as i64 - (t.wday as i64 + 6) % 7 + 10) / 7;
    let count = |y: i64| { let j = (days(y, 1, 1) + 4).rem_euclid(7); 52 + (j == 4 || j == 3 && leap(y)) as i64 };
    if w < 1 { (y - 1, count(y - 1)) } else if w > count(y) { (y + 1, 1) } else { (y, w) }
}
fn pair(n: i32) -> [u8; 2] { [b'0' + (n / 10) as u8, b'0' + (n % 10) as u8] }
const WIDTH: usize = 1 << 20;
fn flags(f: &[u8], i: &mut usize, gnu: bool) -> (u8, bool, bool, usize) {
    let (mut pad, mut up, mut swap, mut width) = (0, false, false, 0usize);
    while let Some(&c) = f.get(*i) {
        match c { b'_' | b'-' | b'0' => pad = c, b'+' if gnu => pad = c, b'^' => up = true, b'#' => swap = true, _ => break }
        *i += 1;
    }
    while let Some(c @ b'0'..=b'9') = f.get(*i) {
        width = (width * 10 + (c - b'0') as usize).min(WIDTH + 1);
        *i += 1;
    }
    (pad, up, swap, width)
}
/// Check the padding budget before date opens a file or emits a partial line.
pub fn bounded_format(f: &[u8]) -> bool {
    if f.len() < 8 { return true; }
    let (mut total, mut i) = (0, 0);
    while let Some(k) = crate::sys::find_byte(&f[i..], b'%') {
        i += k + 1;
        if f.get(i) == Some(&b'%') { i += 1; continue; }
        let w = flags(f, &mut i, true).3;
        total += w;
        if w > WIDTH || total > 16 * WIDTH { return false; }
    }
    true
}
use crate::num::digits;
fn number(o: &mut Vec<u8>, n: u64, sign: u8, width: usize, pad: u8) {
    let mut b = [0; 20];
    let d = digits(n, &mut b);
    let fill = width.saturating_sub(d.len() + (sign != 0) as usize);
    let zeros = matches!(pad, b'0' | b'+');
    if !zeros { o.resize(o.len() + fill, b' '); }
    if sign != 0 { o.push(sign); }
    if zeros { o.resize(o.len() + fill, b'0'); }
    o.extend_from_slice(d);
}
fn nanos(o: &mut Vec<u8>, ns: i64, width: usize, pad: u8) {
    let n = if width == 0 { 9 } else { width };
    let mut b = [0; 20];
    let d = &digits(1_000_000_000 + ns as u64, &mut b)[1..=n.min(9)];
    let k = if matches!(pad, b'_' | b'-') { d.iter().rposition(|c| *c != b'0').unwrap_or(0) + 1 } else { d.len() };
    o.extend_from_slice(&d[..k]);
    if pad != b'-' { o.resize(o.len() + n - k, if pad == b'_' { b' ' } else { b'0' }); }
}
/// LC_TIME templates for English locales. Composite directives use libc strftime conventions.
pub struct Formats {
    pub default: &'static [u8], full: &'static [u8], date: &'static [u8], clock: &'static [u8],
    twelve: &'static [u8], periods: &'static [u8],
}
pub const C: Formats = Formats {
    default: b"%a %b %e %H:%M:%S %Z %Y", full: b"%a %b %e %H:%M:%S %Y", date: b"%m/%d/%y",
    clock: b"%T", twelve: b"%I:%M:%S %p", periods: b"AMPM",
};
const US: Formats = Formats {
    default: b"%a %b %e %r %Z %Y", full: b"%a %d %b %Y %r %Z", date: b"%m/%d/%Y", clock: b"%r", ..C
};
const AU: Formats = Formats {
    default: b"%a %d %b %Y %T %Z", full: b"%a %d %b %Y %T", date: b"%d/%m/%y", ..C
};
pub fn formats(lang: &[u8]) -> Option<&'static Formats> {
    Some(match lang {
        b"C" | b"POSIX" => &C,
        b"en_US" => &US,
        b"en_AU" | b"en_NZ" => &AU,
        b"en_IE" => &Formats { periods: b"", ..AU },
        b"en_GB" => &Formats {
            default: b"%a %e %b %H:%M:%S %Z %Y", full: b"%a %d %b %Y %T %Z", twelve: b"%l:%M:%S %P %Z",
            periods: b"ampm", ..AU
        },
        b"en_CA" => &Formats { default: b"%a %d %b %Y %r %Z", full: b"%a %d %b %Y %r", date: b"%Y-%m-%d", ..US },
        _ => return None,
    })
}
pub fn strftime(f: &[u8], t: &Tm, us: bool, o: &mut Vec<u8>) { format(f, t, if us { &US } else { &C }, None, o) }
/// GNU date's format, including the original epoch timestamp and nanosecond precision.
pub fn nstrftime(f: &[u8], t: &Tm, loc: &Formats, stamp: Timespec, o: &mut Vec<u8>) { format(f, t, loc, Some(stamp), o) }
fn format(f: &[u8], t: &Tm, loc: &Formats, stamp: Option<Timespec>, o: &mut Vec<u8>) {
    let gnu = stamp.is_some();
    let mut i = 0;
    while i < f.len() {
        if f[i] != b'%' { o.push(f[i]); i += 1; continue; }
        let st = i;
        i += 1;
        let (pad, up, swap, width) = flags(f, &mut i, gnu);
        let width = width.min(WIDTH);
        let m = match f.get(i) { Some(m @ (b'E' | b'O')) => { i += 1; *m } _ => 0 };
        let mut colons = 0;
        if gnu && f.get(i) == Some(&b':') {
            while f.get(i + colons) == Some(&b':') { colons += 1; }
            if f.get(i + colons) == Some(&b'z') { i += colons; } else { colons = 0; }
        }
        let w = if gnu && pad == b'-' { 0 } else { width };
        let fill = if matches!(pad, b'0' | b'+') { b'0' } else { b' ' };
        let text = |s: &[u8], o: &mut Vec<u8>| {
            o.resize(o.len() + w.saturating_sub(s.len()), fill);
            o.extend_from_slice(s);
        };
        let Some(&c) = f.get(i) else { text(&f[st..], o); return; };
        i += 1;
        let year = t.year as i64 + 1900;
        let h12 = (t.hour + 11) as i64 % 12 + 1;
        let num = |v: i64, min: usize, p: u8, o: &mut Vec<u8>| {
            let p = if pad != 0 { pad } else { p };
            let w = if p == b'-' || gnu && w != 0 { w } else { min.max(w) };
            let neg = v < 0 || c == b'C' && year < 0;
            let plus = p == b'+' && matches!(c, b'C' | b'Y' | b'G' | b'y' | b'g') && (w > min || v >= if min == 4 { 10000 } else { 100 });
            number(o, v.unsigned_abs(), if neg { b'-' } else if plus { b'+' } else { 0 }, w, p);
        };
        let caps = |s: &str, o: &mut Vec<u8>| { let k = o.len(); text(s.as_bytes(), o); if up || swap { o[k..].make_ascii_uppercase(); } };
        let sub = |f: &[u8], o: &mut Vec<u8>| {
            let k = o.len();
            format(f, t, loc, None, o);
            if up { o[k..].make_ascii_uppercase(); }
            if w > o.len() - k {
                let end = o.len();
                let n = w - (end - k);
                o.resize(k + w, fill);
                o.copy_within(k..end, k + n);
                o[k..k + n].fill(fill);
            }
        };
        let ok = match m {
            b'E' => b"%CPRTXYZcnprstuxyz".contains(&c) || gnu && c == b'q',
            b'O' => b"%BCGHIMPRSTUVWZbdeghjklmnprstuwyz".contains(&c) || gnu && b"NqY".contains(&c),
            _ => true,
        };
        let raw = |o: &mut Vec<u8>| { let k = o.len(); text(&f[st..i], o); if up || swap && matches!(c, b'b' | b'h') { o[k..].make_ascii_uppercase(); } };
        if gnu && c == b'%' && i - st != 2 { i -= 1; text(&f[st..i], o); continue; }
        if !ok || colons > 3 { raw(o); continue; }
        match c {
            b'%' => text(b"%", o), b'n' => text(b"\n", o), b't' => text(b"\t", o),
            b'a' => caps(&DAYS[t.wday as usize][..3], o), b'A' => caps(DAYS[t.wday as usize], o),
            b'b' | b'h' => caps(&MONTHS[t.mon as usize][..3], o), b'B' => caps(MONTHS[t.mon as usize], o),
            b'p' | b'P' => {
                let k = o.len();
                let i = if t.hour >= 12 { 2 } else { 0 };
                text(loc.periods.get(i..i+2).unwrap_or(b""), o);
                if swap || c == b'P' { o[k..].make_ascii_lowercase(); } else if up { o[k..].make_ascii_uppercase(); }
            }
            b'Z' => {
                let k = o.len();
                text(t.zone.bytes(), o);
                if swap { o[k..].make_ascii_lowercase(); } else if up { o[k..].make_ascii_uppercase(); }
            }
            b'c' => sub(loc.full, o), b'x' => sub(loc.date, o), b'X' => sub(loc.clock, o),
            b'r' => sub(loc.twelve, o),
            b'R' | b'T' => {
                let ([h, hh], [m, mm], [s, ss]) = (pair(t.hour), pair(t.min), pair(t.sec));
                text(&[h, hh, b':', m, mm, b':', s, ss][..if c == b'R' { 5 } else { 8 }], o);
            }
            b'D' if gnu => {
                let mut d = *b"00/00/00";
                for (k, n) in [(0, t.mon + 1), (3, t.mday), (6, (year.abs() % 100) as i32)] {
                    d[k] += (n / 10) as u8; d[k + 1] += (n % 10) as u8;
                }
                if d[6] == b'0' && matches!(pad, b'-' | b'_') {
                    if pad == b'-' { d[6] = d[7]; text(&d[..7], o); continue; }
                    d[6] = b' ';
                }
                text(&d, o);
            }
            b'D' => sub(b"%m/%d/%y", o),
            b'F' if gnu => {
                let plain = pad == 0 && width == 0;
                let width = if plain { 4 } else { w.saturating_sub(6) };
                let sign = if year < 0 { b'-' } else if (plain || pad == b'+') && (year > 9999 || width > 4) { b'+' } else { 0 };
                number(o, year.unsigned_abs(), sign, width, if pad == b'_' { b'_' } else { b'0' });
                o.push(b'-'); o.extend(pair(t.mon + 1));
                o.push(b'-'); o.extend(pair(t.mday));
            }
            b'F' => sub(b"%Y-%m-%d", o),
            b'C' if gnu && m == b'E' => text(year.div_euclid(100).to_string().as_bytes(), o),
            b'y' | b'Y' if gnu && m == b'E' => sub(&[b'%', b'E', c], o),
            b'C' => num(if gnu { year / 100 } else { year.div_euclid(100) }, 2, b'0', o),
            b'y' => num(if gnu { year.abs() % 100 } else { year.rem_euclid(100) }, 2, b'0', o),
            b'Y' => num(year, if gnu { 4 } else { 0 }, b'0', o),
            b'q' if gnu => num((t.mon / 3 + 1) as i64, 1, b'0', o),
            b'N' if gnu => nanos(o, stamp.unwrap().nsec, width, if &f[st..i] == b"%-N" { 0 } else { pad }),
            b'd' => num(t.mday as i64, 2, b'0', o), b'e' => num(t.mday as i64, 2, b'_', o),
            b'H' => num(t.hour as i64, 2, b'0', o), b'I' => num(h12, 2, b'0', o), b'k' => num(t.hour as i64, 2, b'_', o), b'l' => num(h12, 2, b'_', o),
            b'm' => num(t.mon as i64 + 1, 2, b'0', o), b'M' => num(t.min as i64, 2, b'0', o), b'S' => num(t.sec as i64, 2, b'0', o), b'j' => num(t.yday as i64 + 1, 3, b'0', o),
            b'u' => num((t.wday as i64 + 6) % 7 + 1, 1, b'0', o), b'w' => num(t.wday as i64, 1, b'0', o),
            b'U' => num((t.yday - t.wday + 7) as i64 / 7, 2, b'0', o), b'W' => num((t.yday - (t.wday + 6) % 7 + 7) as i64 / 7, 2, b'0', o),
            b'V' => num(iso(t).1, 2, b'0', o), b'G' => num(iso(t).0, if gnu { 4 } else { 0 }, b'0', o),
            b'g' => num(if gnu { iso(t).0.abs() % 100 } else { iso(t).0.rem_euclid(100) }, 2, b'0', o),
            b's' if gnu => {
                GUESS.store(t.gmtoff, Relaxed);
                num(stamp.unwrap().sec, 1, b'0', o);
            }
            b'z' if gnu => {
                let neg = t.gmtoff < 0 || t.gmtoff == 0 && t.zone.bytes().first() == Some(&b'-');
                let sign = if neg { b'-' } else { b'+' };
                let a = t.gmtoff.unsigned_abs();
                let (h, min, s) = (a / 3600, a / 60 % 60, a % 60);
                let p = if pad == b'_' { b'_' } else { b'0' };
                if colons == 0 {
                    number(o, h * 100 + min, sign, if pad != b'-' && w == 0 { 5 } else { w }, p);
                } else {
                    let k = if colons < 3 { colons } else if s != 0 { 2 } else { (min != 0) as usize };
                    number(o, h, sign, if pad != b'-' && w == 0 { 3 } else { w.saturating_sub(3 * k) }, p);
                    for x in &[min, s][..k] { o.push(b':'); number(o, *x, 0, 2, b'0'); }
                }
            }
            b's' => {
                let sec = days(year, t.mon as i64 + 1, t.mday as i64) * 86400 + t.hour as i64 * 3600 + t.min as i64 * 60 + t.sec.min(59) as i64 - t.gmtoff;
                text((in_zone(None, |z| from_posix(z, sec)) + (t.sec == 60) as i64).to_string().as_bytes(), o);
            }
            b'z' => { text(if t.gmtoff < 0 { b"-" } else { b"+" }, o); let a = t.gmtoff.abs() / 60; num(a / 60 * 100 + a % 60, 4, b'0', o); }
            _ => raw(o),
        }
    }
}
