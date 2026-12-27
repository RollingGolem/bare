// Local time from TZif files or POSIX TZ strings, and strftime.
use crate::prelude::*;
use crate::sys::{read_file, Tm};

#[derive(Clone, Copy)]
enum When { J(i64), N(i64), M(i64, i64, i64) }
#[derive(Clone)]
struct Rule { std: (i64, Vec<u8>), dst: Option<(i64, Vec<u8>, (When, i64), (When, i64))> }
struct Zone { at: Vec<i64>, idx: Vec<u8>, types: Vec<(i64, bool, Vec<u8>)>, rule: Option<Rule> }
static mut TZ: Option<Option<Vec<u8>>> = None;
static mut ZONE: Option<(Option<Vec<u8>>, Zone)> = None;
/// Overrides the environment's TZ.
pub fn set_tz(v: Option<Vec<u8>>) { unsafe { TZ = Some(v); } }
pub fn clear_tz() { unsafe { TZ = None; } }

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
    fn name(&mut self) -> Option<Vec<u8>> {
        let q = self.eat(b'<');
        let st = self.i;
        while self.i < self.s.len() && (self.peek().is_ascii_alphabetic() || q && (self.peek().is_ascii_digit() || matches!(self.peek(), b'+' | b'-'))) { self.i += 1; }
        let n = self.s[st..self.i].to_vec();
        if n.len() < 3 || q && !self.eat(b'>') { None } else { Some([n, vec![0]].concat()) }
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
    let Some(n) = c.name() else { return Rule { std: (0, vec![0]), dst: None } };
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
    if types == 0 || end > b.len() { return None; }
    let at = (0..times).map(|k| { let x = &b[p + k * w..][..w]; if w == 8 { i64::from_be_bytes(x.try_into().unwrap()) } else { i32::from_be_bytes(x.try_into().unwrap()) as i64 } }).collect();
    let idx: Vec<u8> = b[p + times * w..][..times].to_vec();
    if idx.iter().any(|&k| k as usize >= types) { return None; }
    let ty = p + times * (w + 1);
    let names = &b[ty + types * 6..][..chars];
    let types = (0..types).map(|k| { let x = &b[ty + k * 6..]; let n = names.get(x[5] as usize..).unwrap_or(b""); (i32::from_be_bytes(x[..4].try_into().unwrap()) as i64, x[4] != 0, [&n[..n.iter().position(|&c| c == 0).unwrap_or(n.len())], b"\0"].concat()) }).collect();
    let foot = if w == 8 && b.get(end) == Some(&b'\n') { let f = &b[end + 1..]; &f[..f.iter().position(|&c| c == b'\n').unwrap_or(0)] } else { &[] };
    Some(Zone { at, idx, types, rule: if foot.is_empty() { None } else { Some(posix(foot)) } })
}
fn zone() -> &'static Zone {
    unsafe {
        let want = match &*core::ptr::addr_of!(TZ) { Some(t) => t.clone(), None => crate::rt::getenv(b"TZ").map(|v| v.to_vec()) };
        let z = &mut *core::ptr::addr_of_mut!(ZONE);
        if z.as_ref().map_or(true, |x| x.0 != want) {
            let plain = |r: Rule| Zone { at: vec![], idx: vec![], types: vec![], rule: Some(r) };
            let utc = || plain(Rule { std: (0, b"UTC\0".to_vec()), dst: None });
            let n = match &want {
                None => read_file(b"/etc/localtime").ok().and_then(|b| tzif(&b)).unwrap_or_else(utc),
                Some(s) => {
                    let s = s.strip_prefix(b":").unwrap_or(s);
                    if s.is_empty() { utc() } else {
                        let path = if s[0] == b'/' { s.to_vec() } else { [b"/usr/share/zoneinfo/", s].concat() };
                        read_file(&path).ok().and_then(|b| tzif(&b)).unwrap_or_else(|| plain(posix(s)))
                    }
                }
            };
            *z = Some((want, n));
        }
        &z.as_ref().unwrap().1
    }
}
/// Offset, daylight flag and name, ended by a 0 byte, in effect at t.
fn look(z: &Zone, t: i64) -> (i64, bool, &[u8]) {
    let k = z.at.partition_point(|&a| a <= t);
    if k == z.at.len() { if let Some(r) = &z.rule {
        let std = (r.std.0, false, &r.std.1[..]);
        let Some((off, name, a, b)) = &r.dst else { return std };
        let y = civil((t + r.std.0).div_euclid(86400)).0.max(1970); // glibc has no earlier rules
        let (s, e) = (a.0.day(y) * 86400 + a.1 - r.std.0, b.0.day(y) * 86400 + b.1 - off);
        let on = if s <= e { s <= t && t < e } else { !(e <= t && t < s) };
        return if on { (*off, true, name) } else { std };
    } }
    let i = if k == 0 { z.types.iter().position(|t| !t.1).unwrap_or(0) } else { z.idx[k - 1] as usize };
    let x = &z.types[i];
    (x.0, x.1, &x.2)
}
/// Seconds since 1970 of a date and seconds into it, by UTC's clock. Months and days may be beyond their range.
pub fn utc(y: i64, m: i64, d: i64, s: i64) -> i64 { days(y + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1, 1).saturating_add(d - 1).saturating_mul(86400).saturating_add(s) }
/// By the local clock; of two such times the first, and a skipped one is as if the clock hadn't changed yet.
pub fn epoch(y: i64, m: i64, d: i64, s: i64) -> i64 {
    let t = utc(y, m, d, s);
    let z = zone();
    let off = |t: i64| look(z, t).0;
    let (a, b) = (off(t - 86400), off(t + 86400));
    if off(t - a) == a { t - a } else if off(t - b) == b { t - b } else { t - a }
}
/// The time at which the local clock would show what it does at t, if daylight saving time were on or off.
pub fn epoch_by(t: i64, dst: bool) -> i64 {
    let z = zone();
    let now = look(z, t);
    if now.1 == dst { return t; }
    (1..14).flat_map(|k| [k, -k]).map(|k| look(z, t + k * 28 * 86400)).find(|x| x.1 == dst).map_or(t, |x| t + now.0 - x.0)
}
pub fn weekday(y: i64, m: i64, d: i64) -> i64 { (utc(y, m, d, 0).div_euclid(86400) + 4).rem_euclid(7) }
/// Days in a month.
pub fn month(y: i64, m: i64) -> i64 { (utc(y, m + 1, 1, 0) - utc(y, m, 1, 0)) / 86400 }
pub fn local(t: i64) -> Tm {
    let (off, dst, name) = look(zone(), t);
    let l = t.saturating_add(off);
    let (d, s) = (l.div_euclid(86400), l.rem_euclid(86400));
    let (y, m, dd) = civil(d);
    Tm { sec: (s % 60) as i32, min: (s / 60 % 60) as i32, hour: (s / 3600) as i32, mday: dd as i32, mon: m as i32 - 1, year: (y - 1900) as i32, wday: (d + 4).rem_euclid(7) as i32, yday: (d - days(y, 1, 1)) as i32, isdst: dst as i32, _p: 0, gmtoff: off, zone: name.as_ptr() as usize }
}

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
fn iso(t: &Tm) -> (i64, i64) {
    let y = t.year as i64 + 1900;
    let w = (t.yday as i64 - (t.wday as i64 + 6) % 7 + 10) / 7;
    let count = |y: i64| { let j = (days(y, 1, 1) + 4).rem_euclid(7); 52 + (j == 4 || j == 3 && leap(y)) as i64 };
    if w < 1 { (y - 1, count(y - 1)) } else if w > count(y) { (y + 1, 1) } else { (y, w) }
}
pub fn strftime(f: &[u8], t: &Tm, us: bool, o: &mut Vec<u8>) {
    let mut i = 0;
    while i < f.len() {
        if f[i] != b'%' { o.push(f[i]); i += 1; continue; }
        let st = i;
        i += 1;
        let (mut pad, mut up, mut swap) = (0u8, false, false);
        while let Some(c) = f.get(i) { match c { b'_' | b'-' | b'0' => pad = *c, b'^' => up = true, b'#' => swap = true, _ => break } i += 1; }
        let mut width = 0usize;
        while let Some(c @ b'0'..=b'9') = f.get(i) { width = (width * 10 + (c - b'0') as usize).min(1 << 20); i += 1; }
        let m = match f.get(i) { Some(m @ (b'E' | b'O')) => { i += 1; *m } _ => 0 };
        let Some(&c) = f.get(i) else { o.resize(o.len() + width.saturating_sub(i - st), if pad == b'0' { b'0' } else { b' ' }); o.extend_from_slice(&f[st..]); return; };
        i += 1;
        let year = t.year as i64 + 1900;
        let h12 = (t.hour + 11) as i64 % 12 + 1;
        // Numbers: value, digits, default padding.
        let num = |v: i64, w: usize, p: u8, o: &mut Vec<u8>| {
            let p = if pad != 0 { pad } else { p };
            let d = v.unsigned_abs().to_string();
            let w = if p == b'-' { width } else { w.max(width) };
            let fill = w.saturating_sub(d.len() + (v < 0) as usize);
            if p == b'0' { if v < 0 { o.push(b'-'); } o.resize(o.len() + fill, b'0'); } else { o.resize(o.len() + fill, b' '); if v < 0 { o.push(b'-'); } }
            o.extend_from_slice(d.as_bytes());
        };
        let text = |s: &[u8], o: &mut Vec<u8>| {
            o.resize(o.len() + width.saturating_sub(s.len()), if pad == b'0' { b'0' } else { b' ' });
            o.extend_from_slice(s);
        };
        let caps = |s: &str, o: &mut Vec<u8>| if up || swap { text(s.to_ascii_uppercase().as_bytes(), o) } else { text(s.as_bytes(), o) };
        let sub = |f: &[u8], o: &mut Vec<u8>| { let mut b = vec![]; strftime(f, t, us, &mut b); if up { b.make_ascii_uppercase(); } text(&b, o); };
        let ok = match m { b'E' => b"%CPRTXYZcnprstuxyz".contains(&c), b'O' => b"%BCGHIMPRSTUVWZbdeghjklmnprstuwyz".contains(&c), _ => true };
        let raw = |o: &mut Vec<u8>| { let mut r = f[st..i].to_vec(); if up || swap && matches!(c, b'b' | b'h') { r.make_ascii_uppercase(); } text(&r, o) };
        if !ok { raw(o); continue; }
        match c {
            b'%' => text(b"%", o), b'n' => text(b"\n", o), b't' => text(b"\t", o),
            b'a' => caps(&DAYS[t.wday as usize][..3], o), b'A' => caps(DAYS[t.wday as usize], o),
            b'b' | b'h' => caps(&MONTHS[t.mon as usize][..3], o), b'B' => caps(MONTHS[t.mon as usize], o),
            b'p' => { let s = if t.hour >= 12 { "PM" } else { "AM" }; if swap { text(s.to_ascii_lowercase().as_bytes(), o) } else { text(s.as_bytes(), o) } }
            b'P' => text(if t.hour >= 12 { b"pm" } else { b"am" }, o),
            b'Z' => { let s = unsafe { crate::sys::from_c(t.zone as *const u8) }; if swap { text(&s.to_ascii_lowercase(), o) } else if up { text(&s.to_ascii_uppercase(), o) } else { text(&s, o) } }
            b'c' => sub(if us { b"%a %d %b %Y %r %Z" } else { b"%a %b %e %H:%M:%S %Y" }, o),
            b'x' => sub(if us { b"%m/%d/%Y" } else { b"%m/%d/%y" }, o), b'X' => sub(if us { b"%I:%M:%S %p" } else { b"%H:%M:%S" }, o),
            b'r' => sub(b"%I:%M:%S %p", o), b'D' => sub(b"%m/%d/%y", o), b'F' => sub(b"%Y-%m-%d", o), b'R' => sub(b"%H:%M", o), b'T' => sub(b"%H:%M:%S", o),
            b'C' => num(year.div_euclid(100), 2, b'0', o), b'y' => num(year.rem_euclid(100), 2, b'0', o), b'Y' => num(year, 0, b'0', o),
            b'd' => num(t.mday as i64, 2, b'0', o), b'e' => num(t.mday as i64, 2, b'_', o),
            b'H' => num(t.hour as i64, 2, b'0', o), b'I' => num(h12, 2, b'0', o), b'k' => num(t.hour as i64, 2, b'_', o), b'l' => num(h12, 2, b'_', o),
            b'm' => num(t.mon as i64 + 1, 2, b'0', o), b'M' => num(t.min as i64, 2, b'0', o), b'S' => num(t.sec as i64, 2, b'0', o), b'j' => num(t.yday as i64 + 1, 3, b'0', o),
            b'u' => num((t.wday as i64 + 6) % 7 + 1, 1, b'0', o), b'w' => num(t.wday as i64, 1, b'0', o),
            b'U' => num((t.yday - t.wday + 7) as i64 / 7, 2, b'0', o), b'W' => num((t.yday - (t.wday + 6) % 7 + 7) as i64 / 7, 2, b'0', o),
            b'V' => num(iso(t).1, 2, b'0', o), b'G' => num(iso(t).0, 0, b'0', o), b'g' => num(iso(t).0.rem_euclid(100), 2, b'0', o),
            b's' => text((days(year, t.mon as i64 + 1, t.mday as i64) * 86400 + t.hour as i64 * 3600 + t.min as i64 * 60 + t.sec as i64 - t.gmtoff).to_string().as_bytes(), o),
            b'z' => { text(if t.gmtoff < 0 { b"-" } else { b"+" }, o); let a = t.gmtoff.abs() / 60; num(a / 60 * 100 + a % 60, 4, b'0', o); }
            _ => raw(o),
        }
    }
}
