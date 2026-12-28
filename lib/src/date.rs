// Dates as people write them, as GNU's date -d reads them: "2026-12-27 18:05", "2 days ago", "next friday", "@1700000000".
#![forbid(unsafe_code)]
use crate::{prelude::*, sys::{self, Timespec, Tm}, time};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tok { /** value, digits, optional minus/plus sign */ Num(i64, usize, Option<bool>), Frac(i64, i64, bool), Dotted(u8, u8, i64, usize), Ch(u8), Pm(i64), Month(i64), Day(i64), Zone(i64), Daylight(i64), Dst, Local(bool), Here, T, Unit(Unit, i64), Ord(i64), Shift(i64), Ago(i64) }
#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit { Year, Month, Day, Sec }
use Tok::*;
const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
const DAYS: [&str; 7] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
/// Hours from UTC, in halves.
const ZONES: &[(&str, i64)] = &[
    ("wet", 0), ("art", -6), ("brt", -6), ("nst", -7), ("ast", -8), ("clt", -8), ("est", -10),
    ("cst", -12), ("mst", -14), ("pst", -16), ("akst", -18), ("hst", -20), ("hast", -20), ("sst", -24),
    ("wat", 2), ("cet", 2), ("met", 2), ("mez", 2), ("eet", 4), ("cat", 4), ("sast", 4),
    ("eat", 6), ("msk", 6), ("ist", 11), ("sgt", 16), ("kst", 18), ("jst", 18), ("gst", 20),
    ("nzst", 24),
];
const DAYLIGHT: &[(&str, i64)] = &[
    ("west", 2), ("bst", 2), ("brst", -4), ("ndt", -5), ("adt", -6), ("clst", -6), ("edt", -8),
    ("cdt", -10), ("mdt", -12), ("pdt", -14), ("akdt", -16), ("hadt", -18), ("cest", 4), ("mest", 4),
    ("mesz", 4), ("eest", 6), ("msd", 8), ("nzdt", 26),
];

fn word(tz: &time::Zone, w: &[u8], year: i32) -> Option<Tok> {
    let mut buf = [0; 32];
    let long;
    let l = if w.len() <= buf.len() {
        let t = &mut buf[..w.len()];
        t.copy_from_slice(w);
        t.make_ascii_lowercase();
        &t[..]
    } else { long = w.to_ascii_lowercase(); &long[..] };
    match l { b"am" | b"a.m." => return Some(Pm(0)), b"pm" | b"p.m." => return Some(Pm(12)), _ => {} }
    let short = l.len() == 3 || l.len() == 4 && l[3] == b'.';
    let named = |t: &[&str]| t.iter().position(|n| n.as_bytes() == l || short && n.as_bytes()[..3] == l[..3]);
    if let Some(m) = named(&MONTHS) { return Some(Month(m as i64 + 1)); }
    if let Some(d) = named(&DAYS) { return Some(Day(d as i64)); }
    match l { b"sept" => return Some(Month(9)), b"tues" => return Some(Day(2)), b"wednes" => return Some(Day(3)), b"thur" | b"thurs" => return Some(Day(4)), _ => {} }
    if let [c] = *l {
        return Some(match c {
            b'j' => Here, b't' => T,
            b'a'..=b'i' => Zone(3600 * (c - b'a' + 1) as i64),
            b'k'..=b'm' => Zone(3600 * (c - b'k' + 10) as i64),
            b'n'..=b'y' => Zone(-3600 * (c - b'n' + 1) as i64),
            _ => Zone(0),
        });
    }
    let zone = |l: &[u8]| {
        if matches!(l, b"gmt" | b"ut" | b"utc") { return Some(Zone(0)); }
        for m in [1, 7] {
            let t = tz.local(time::utc(year as i64, m, 1, 0));
            if t.zone.bytes().eq_ignore_ascii_case(l) { return Some(Local(t.isdst > 0)); }
        }
        let offset = |zones: &[(&str, i64)]| zones.iter().find(|z| z.0.as_bytes() == l).map(|z| z.1 * 1800);
        offset(ZONES).map(Zone).or_else(|| offset(DAYLIGHT).map(Daylight))
    };
    if let Some(z) = zone(l) { return Some(z); }
    if l == b"dst" { return Some(Dst); }
    let unit = |l: &[u8]| Some(match l { b"year" => Unit(self::Unit::Year, 1), b"month" => Unit(self::Unit::Month, 1), b"fortnight" => Unit(self::Unit::Day, 14), b"week" => Unit(self::Unit::Day, 7), b"day" => Unit(self::Unit::Day, 1), b"hour" => Unit(self::Unit::Sec, 3600), b"minute" | b"min" => Unit(self::Unit::Sec, 60), b"second" | b"sec" => Unit(self::Unit::Sec, 1), _ => return None });
    if let Some(u) = unit(l).or_else(|| unit(l.strip_suffix(b"s")?)) { return Some(u); }
    match l { b"tomorrow" => return Some(Shift(1)), b"yesterday" => return Some(Shift(-1)), b"today" | b"now" => return Some(Shift(0)), b"ago" => return Some(Ago(-1)), b"hence" => return Some(Ago(1)), b"last" => return Some(Ord(-1)), b"this" => return Some(Ord(0)), b"next" => return Some(Ord(1)), _ => {} }
    const NTH: [&[u8]; 12] = [b"first", b"", b"third", b"fourth", b"fifth", b"sixth", b"seventh", b"eighth", b"ninth", b"tenth", b"eleventh", b"twelfth"];
    if let Some(n) = NTH.iter().position(|n| *n == l) { return Some(Ord(n as i64 + 1)); }
    if l.contains(&b'.') { let p: Vec<u8> = l.iter().copied().filter(|c| *c != b'.').collect(); return zone(&p); }
    None
}
fn integer(s: &[u8], i: &mut usize, neg: bool) -> Option<i64> {
    let mut v = 0i64;
    while let Some(d @ b'0'..=b'9') = s.get(*i) { v = v.checked_mul(10)?.checked_sub((d - b'0') as i64)?; *i += 1; }
    if neg { Some(v) } else { v.checked_neg() }
}
fn tokens(tz: Option<&time::Zone>, input: &mut &[u8], year: i32, out: &mut [Tok]) -> Option<usize> {
    let s = *input;
    let (mut len, mut i) = (0, 0);
    while i < s.len() && len < out.len() {
        let mut push = |t| { out[len] = t; len += 1; };
        let c = s[i];
        if c.is_ascii_whitespace() || c == 11 { i += 1; continue; }
        if c == b'(' {
            let mut n = 0usize;
            while i < s.len() {
                match s[i] { b'(' => n += 1, b')' => n -= 1, _ => {} }
                i += 1;
                if n == 0 { break; }
            }
            continue;
        }
        if c.is_ascii_alphabetic() { let st = i; while i < s.len() && (s[i].is_ascii_alphabetic() || s[i] == b'.') { i += 1; } push(word(tz?, &s[st..i], year)?); continue; }
        let sign = matches!(c, b'+' | b'-');
        if sign || c.is_ascii_digit() {
            let mut neg = false;
            if sign {
                neg = c == b'-';
                i += 1;
                while s.get(i).is_some_and(|c| c.is_ascii_whitespace() || *c == 11) { i += 1; }
                // A sign on its own is nothing.
                if !s.get(i).is_some_and(u8::is_ascii_digit) { continue; }
            }
            let st = i;
            let mut v = integer(s, &mut i, neg)?;
            let n = i - st;
            if matches!(s.get(i), Some(b'.' | b',')) && s.get(i + 1).is_some_and(u8::is_ascii_digit) {
                let dot = s[i] == b'.';
                i += 1;
                let (mut f, mut k, mut more) = (0i64, 0, false);
                while let Some(d @ b'0'..=b'9') = s.get(i) { if k < 9 { f = f * 10 + (d - b'0') as i64; k += 1; } else { more |= *d != b'0'; } i += 1; }
                // A second dot before nanosecond precision means DAY.MONTH.[YEAR].
                if dot && !sign && k < 9 && s.get(i) == Some(&b'.') {
                    i += 1;
                    let start = i;
                    let y = integer(s, &mut i, false)?;
                    push(Dotted(v.try_into().ok()?, f.try_into().ok()?, y, i - start));
                    continue;
                }
                while k < 9 { f *= 10; k += 1; }
                if neg && (f != 0 || more) { v = v.checked_sub(1)?; f = 1_000_000_000 - f - more as i64; }
                push(Frac(v, f, sign));
            } else { push(Num(v, n, sign.then_some(neg))); }
            continue;
        }
        push(Ch(c));
        i += 1;
    }
    *input = &s[i..];
    Some(len)
}
fn stamp(t: Tok) -> Option<Timespec> {
    match t { Num(sec, ..) => Some(Timespec { sec, nsec: 0 }), Frac(sec, nsec, _) => Some(Timespec { sec, nsec }), _ => None }
}
/// Seconds east of UTC from +hh, +hhmm or +hh:mm.
fn zone(v: i64, digits: usize, min: Option<i64>) -> Option<i64> {
    let m = match min { Some(m) => v.checked_mul(60)?.checked_add(m)?, None if digits <= 2 => v * 60, None => v / 100 * 60 + v % 100 };
    if m.unsigned_abs() > 24 * 60 { None } else { Some(m * 60) }
}
/// The time that a date means, from the time it is now. None if it's no date.
pub fn read(s: &[u8], now: Timespec) -> Option<Timespec> { parse(s, Some(now)) }
/// Use the realtime clock only for dates that need a point of reference.
pub fn parse(s: &[u8], now: Option<Timespec>) -> Option<Timespec> { parse_in(s, now, None) }
pub fn parse_in(mut s: &[u8], now: Option<Timespec>, zone: Option<&time::Zone>) -> Option<Timespec> {
    while s.first().is_some_and(|c| c.is_ascii_whitespace() || *c == 11) { s = &s[1..]; }
    if let Some(mut r) = s.strip_prefix(b"@") {
        let mut i = usize::from(matches!(r.first(), Some(b'+' | b'-')));
        if r.get(i).is_some_and(u8::is_ascii_digit) {
            let sec = integer(r, &mut i, r[0] == b'-')?;
            if i == r.len() { return Some(Timespec { sec, nsec: 0 }); }
        }
        let mut t = [Ch(0); 2];
        return if tokens(None, &mut r, 1970, &mut t)? == 1 { stamp(t[0]) } else { None };
    }
    let now = now.unwrap_or_else(|| sys::now(0));
    if let Some(r) = s.strip_prefix(b"TZ=\"") {
        let mut name = vec![];
        let mut i = 0;
        loop {
            match *r.get(i)? {
                b'"' => return time::in_zone(Some(&name), |tz| date(tz, &r[i + 1..], now)),
                b'\\' => {
                    i += 1;
                    if !matches!(r.get(i), Some(b'\\' | b'"')) { return None; }
                }
                _ => (),
            }
            name.push(r[i]);
            i += 1;
        }
    }
    if let Some(tz) = zone { date(tz, s, now) } else { time::in_zone(None, |tz| date(tz, s, now)) }
}
fn date(tz: &time::Zone, mut s: &[u8], now: Timespec) -> Option<Timespec> {
    // The longest lookahead is an ISO date followed by T and a time of day.
    let mut t = [Ch(0); 16];
    let n: Tm = tz.checked_local(now.sec)?;
    let year = n.year.saturating_add(1900);
    let mut len = tokens(Some(tz), &mut s, year, &mut t)?;
    if let [Ch(b'@'), x] = t[..len] { return stamp(x); }
    let (mut y, mut mo, mut d, mut ydigits) = (n.year as i64 + 1900, n.mon as i64 + 1, n.mday as i64, 0);
    let (mut h, mut mi, mut sec, mut ns, mut pm) = (0, 0, 0, 0, 24);
    let (mut times, mut dates, mut days, mut zones, mut locals) = (0, 0, 0, 0, 0);
    let (mut weekday, mut nth, mut offset, mut dst) = (0, 0, 0, None);
    let (mut ry, mut rm, mut rd, mut rs, mut rn, mut rels) = (0i64, 0i64, 0i64, 0i64, 0i64, false);
    let short = |v: i64, digits: usize| if digits == 2 { v + if v < 69 { 2000 } else { 1900 } } else { v };
    let (mut i, mut bound) = (0, false);
    loop {
        if len - i < 10 && !s.is_empty() {
            t.copy_within(i..len, 0);
            len -= i;
            i = 0;
            len += tokens(Some(tz), &mut s, year, &mut t[len..])?;
        }
        if i == len { break; }
        let start = i;
        let r = &t[i..len];
        let at = |k: usize| r.get(k).copied().unwrap_or(Ch(0));
        let prev = core::mem::take(&mut bound);
        let rel = match (r[0], at(1)) {
            (Num(v, ..) | Ord(v), Unit(u, m)) => Some((v, 0, u, m, 2)),
            (Frac(v, f, _), Unit(self::Unit::Sec, 1)) => Some((v, f, self::Unit::Sec, 1, 2)),
            (Unit(u, m), _) => Some((1, 0, u, m, 1)),
            (Shift(v), _) => Some((v, 0, self::Unit::Day, 1, 1)),
            _ => None,
        };
        if let Some((v, f, u, mut m, k)) = rel {
            i += k;
            if let Ago(a) = at(k) {
                // A sign attached to a bare number or zone binds the relative item to it.
                if matches!(r[0], Shift(_)) || prev && matches!(r[0], Num(_, _, Some(_))) { return None; }
                m *= a;
                i += 1;
            }
            let slot = match u { self::Unit::Year => &mut ry, self::Unit::Month => &mut rm, self::Unit::Day => &mut rd, self::Unit::Sec => &mut rs };
            *slot = slot.checked_add(v.checked_mul(m)?)?;
            rn = rn.checked_add(f * m)?;
            rels = true;
            continue;
        }
        let secs = |x: Tok| match x { Num(v, _, None) => Some((v, 0)), Frac(v, f, false) => Some((v, f)), _ => None };
        // An offset from UTC. After hours and minutes even "+2 hours" is one, and an hour.
        let shift = |k: usize, clock: bool| match (at(k), at(k + 1), at(k + 2)) { (Num(_, _, Some(_)), Unit(..), _) if !clock => None, (Num(v, n, Some(neg)), Ch(b':'), Num(m, _, None)) => Some((zone(v, n, Some(if neg { -m } else { m })), k + 3)), (Num(v, n, Some(_)), ..) => Some((zone(v, n, None), k + 1)), _ => None };
        match (r[0], at(1), at(2)) {
            (Num(a, _, None), Pm(p), _) => { (h, mi, sec, ns, pm) = (a, 0, 0, 0, p); times += 1; i += 2; }
            (Num(a, _, None), Ch(b':'), Num(b, _, None)) => {
                (h, mi, sec, ns, pm) = (a, b, 0, 0, 24);
                times += 1;
                i += 3;
                if at(3) == Ch(b':') { (sec, ns) = secs(at(4))?; i += 2; }
                if let Some(Pm(p)) = r.get(i - start) { pm = *p; i += 1; } else if let Some((z, k)) = shift(i - start, true) { offset = z?; zones += 1; i = start + k; }
            }
            (Num(a, n, None), Ch(b'/'), Num(b, _, None)) => {
                dates += 1;
                if let (Ch(b'/'), Num(c, m, None)) = (at(3), at(4)) { i += 5; if n >= 4 { (y, mo, d, ydigits) = (a, b, c, n); } else { (y, mo, d, ydigits) = (short(c, m), a, b, m); } } else { i += 3; (mo, d) = (a, b); }
            }
            (Dotted(a, b, c, n), ..) => {
                dates += 1; i += 1; (d, mo) = (a as i64, b as i64);
                if n != 0 { (y, ydigits) = (short(c, n), n); }
            }
            (Num(a, _, None), Ch(b'.'), Num(b, _, None)) if at(3) == Ch(b'.') => { dates += 1; i += 4; (d, mo) = (a, b); }
            (Num(a, n, None), Num(b, _, Some(_)), Num(c, _, Some(_))) => {
                dates += 1; (y, mo, d, ydigits) = (short(a, n), b.checked_neg()?, c.checked_neg()?, n); i += 3;
                // After T only a time of day will do.
                if at(3) == T { i += 1; if !matches!((at(4), at(5)), (Num(_, _, None), Ch(b':') | Num(_, _, Some(_)))) || matches!(at(7), Pm(_)) || at(7) == Ch(b':') && matches!(at(9), Pm(_)) { return None; } }
            }
            (Num(a, _, None), Month(m), Num(c, n, Some(_))) => { dates += 1; (y, mo, d, ydigits) = (if c > 0 { c } else { short(c.checked_neg()?, n) }, m, a, n); i += 3; }
            (Num(a, _, None), Month(m), Num(c, n, None)) => { dates += 1; (y, mo, d, ydigits) = (short(c, n), m, a, n); i += 3; }
            (Num(a, _, None), Month(m), _) => { dates += 1; (mo, d) = (m, a); i += 2; }
            (Month(m), Num(b, _, Some(_)), Num(c, n, Some(_))) => { dates += 1; (y, mo, d, ydigits) = (if c > 0 { c } else { short(c.checked_neg()?, n) }, m, b.checked_abs()?, n); i += 3; }
            (Month(m), Num(a, _, None), Ch(b',')) => { let Num(c, n, None) = at(3) else { return None }; dates += 1; (y, mo, d, ydigits) = (short(c, n), m, a, n); i += 4; }
            (Month(m), Num(a, _, None), _) => { dates += 1; (mo, d) = (m, a); i += 2; }
            (Ord(k), Day(w), _) | (Num(k, _, None), Day(w), _) => { days += 1; (nth, weekday) = (k, w); i += 2; }
            (Day(w), ..) => { days += 1; (nth, weekday) = (0, w); i += 1; if at(1) == Ch(b',') { i += 1; } }
            (Here, ..) => { locals += 1; i += 1; }
            (Local(_), Dst, _) => { locals += 1; dst = Some(true); i += 2; }
            (Local(x), ..) => { locals += 1; dst = Some(x); i += 1; }
            (Daylight(z), ..) => { zones += 1; offset = z; i += 1; }
            (T, ..) => { bound = true; zones += 1; offset = -7 * 3600; i += 1; }
            (Zone(z), Dst, _) => { zones += 1; offset = z + 3600; i += 2; }
            (Zone(z), ..) => { bound = true; zones += 1; offset = z; i += 1; if let Some((x, k)) = shift(1, false) { bound = false; offset += x?; i += k - 1; } }
            (Num(a, _, None), Num(_, _, Some(_)), _) if shift(1, false).is_some() => { let (z, k) = shift(1, false)?; offset = z?; zones += 1; times += 1; (h, mi, sec, ns, pm) = (a, 0, 0, 0, 24); i += k; }
            (Num(a, n, None), ..) => {
                bound = true;
                i += 1;
                if dates > 0 && ydigits == 0 && !rels && (times > 0 || n > 2) { y = short(a, n); ydigits = n; }
                else if n > 4 { dates += 1; (y, mo, d, ydigits) = (short(a / 10000, n - 4), a / 100 % 100, a % 100, n - 4); }
                else { times += 1; (h, mi) = if n <= 2 { (a, 0) } else { (a / 100, a % 100) }; (sec, ns, pm) = (0, 0, 24); }
            }
            _ => return None,
        }
    }
    if times > 1 || dates > 1 || days > 1 || zones + locals > 1 { return None; }
    if times > 0 { match pm { 24 => if !(0..24).contains(&h) { return None; }, p => { if !(1..=12).contains(&h) { return None; } h = h % 12 + p; } } }
    else if rels && dates == 0 && days == 0 { (h, mi, sec, ns) = (n.hour as i64, n.min as i64, n.sec as i64, now.nsec); }
    if !(i32::MIN as i64 + 1900..=i32::MAX as i64 + 1900).contains(&y) || !(1..=12).contains(&mo) || d < 1 || d > time::month(y, mo) || mi > 59 || sec > 60 { return None; }
    // With a zone of its own, whether the local clock ever showed that time doesn't matter.
    let extra = (sec == 60) as i64;
    let clock = h * 3600 + mi * 60 + sec - extra;
    if extra != 0 && (!tz.has_leaps() || tz.local(tz.epoch(y, mo, d, clock) + 1).sec != 60) { return None; }
    let real = || {
        let e = tz.epoch(y, mo, d, clock);
        let l = tz.local(e);
        (l.mday as i64 == d && l.hour as i64 * 3600 + l.min as i64 * 60 + l.sec as i64 == clock).then_some(e)
    };
    // Given or, with nothing but amounts, as it is now.
    let summer = if locals > 0 { dst } else if rels && dates + days + times == 0 { Some(n.isdst > 0) } else { None };
    let start = real();
    if start.is_none() && zones == 0 { return None; }
    let mut e = start.unwrap_or(0);
    if let Some(dst) = dst {
        e = tz.epoch_by(e, dst);
        let t = tz.local(e);
        if (t.isdst > 0) != dst || t.hour as i64 != h || t.min as i64 != mi { return None; }
    }
    if days > 0 && dates == 0 {
        let w = time::weekday(y, mo, d);
        let n = nth - (nth > 0 && w != weekday) as i64;
        d = (d + (weekday - w).rem_euclid(7)).checked_add(n.checked_mul(7)?)?;
        i32::try_from(d).ok()?;
        (y, mo, d) = time::civil(time::utc(y, mo, d, 0) / 86400);
        if start.is_some() { e = tz.epoch(y, mo, d, clock); }
    }
    if ry != 0 || rm != 0 || rd != 0 {
        // Like mktime, relative dates must fit the three signed int fields of struct tm.
        y = i32::try_from((y - 1900).checked_add(ry)?).ok()? as i64 + 1900;
        mo = i32::try_from((mo - 1).checked_add(rm)?).ok()? as i64 + 1;
        d = i32::try_from(d.checked_add(rd)?).ok()? as i64;
        if start.is_some() { e = tz.epoch(y, mo, d, clock); }
    }
    if let Some(dst) = summer { e = tz.epoch_by(e, dst); }
    if zones > 0 {
        e = if start.is_none() { time::utc(y, mo, d, clock) } else { e + tz.local(e).gmtoff };
        e -= offset;
    }
    e += extra;
    if (ry != 0 || rm != 0 || rd != 0) && e.unsigned_abs() > 67_760_000_000_000_000 { tz.checked_local(e)?; }
    let ns = ns.checked_add(rn)?;
    Some(Timespec { sec: e.checked_add(rs)?.checked_add(ns.div_euclid(1_000_000_000))?, nsec: ns.rem_euclid(1_000_000_000) })
}
