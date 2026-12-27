// Dates as people write them, as GNU's date -d reads them: "2026-12-27 18:05", "2 days ago", "next friday", "@1700000000".
use crate::{prelude::*, sys::{self, Timespec, Tm}, time};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tok { /** value, digits, a sign was there */ Num(i64, usize, bool), Frac(i64, i64, bool), Ch(u8), Pm(i64), Month(i64), Day(i64), Zone(i64), Dst, Local(bool), Letter(u8), Unit(Unit, i64), Ord(i64), Shift(i64), Ago(i64) }
#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit { Year, Month, Day, Sec }
use Tok::*;
const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
const DAYS: [&str; 7] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
/// Hours from UTC, in halves.
const ZONES: &[(&str, i64)] = &[("wet", 0), ("west", 2), ("bst", 2), ("art", -6), ("brt", -6), ("brst", -4), ("nst", -7), ("ndt", -5), ("ast", -8), ("adt", -6), ("clt", -8), ("clst", -6), ("est", -10), ("edt", -8), ("cst", -12), ("cdt", -10), ("mst", -14), ("mdt", -12), ("pst", -16), ("pdt", -14), ("akst", -18), ("akdt", -16), ("hst", -20), ("hast", -20), ("hadt", -18), ("sst", -24), ("wat", 2), ("cet", 2), ("cest", 4), ("met", 2), ("mez", 2), ("mest", 4), ("mesz", 4), ("eet", 4), ("eest", 6), ("cat", 4), ("sast", 4), ("eat", 6), ("msk", 6), ("msd", 8), ("ist", 11), ("sgt", 16), ("kst", 18), ("jst", 18), ("gst", 20), ("nzst", 24), ("nzdt", 26)];

fn word(w: &[u8], year: i32) -> Option<Tok> {
    let l = w.to_ascii_lowercase();
    match &l[..] { b"am" | b"a.m." => return Some(Pm(0)), b"pm" | b"p.m." => return Some(Pm(12)), _ => {} }
    let short = l.len() == 3 || l.len() == 4 && l[3] == b'.';
    let named = |t: &[&str]| t.iter().position(|n| n.as_bytes() == &l[..] || short && n.as_bytes()[..3] == l[..3]);
    if let Some(m) = named(&MONTHS) { return Some(Month(m as i64 + 1)); }
    if let Some(d) = named(&DAYS) { return Some(Day(d as i64)); }
    match &l[..] { b"sept" => return Some(Month(9)), b"tues" => return Some(Day(2)), b"wednes" => return Some(Day(3)), b"thur" | b"thurs" => return Some(Day(4)), _ => {} }
    let zone = |l: &[u8]| {
        if matches!(l, b"gmt" | b"ut" | b"utc") { return Some(Zone(0)); }
        for m in [1, 7] { let t = time::local(time::epoch(year as i64, m, 1, 0)); if unsafe { sys::from_c(t.zone as *const u8) }.eq_ignore_ascii_case(l) { return Some(Local(t.isdst > 0)); } }
        ZONES.iter().find(|z| z.0.as_bytes() == l).map(|z| Zone(z.1 * 1800))
    };
    if let Some(z) = zone(&l) { return Some(z); }
    if l == b"dst" { return Some(Dst); }
    let unit = |l: &[u8]| Some(match l { b"year" => Unit(self::Unit::Year, 1), b"month" => Unit(self::Unit::Month, 1), b"fortnight" => Unit(self::Unit::Day, 14), b"week" => Unit(self::Unit::Day, 7), b"day" => Unit(self::Unit::Day, 1), b"hour" => Unit(self::Unit::Sec, 3600), b"minute" | b"min" => Unit(self::Unit::Sec, 60), b"second" | b"sec" => Unit(self::Unit::Sec, 1), _ => return None });
    if let Some(u) = unit(&l).or_else(|| unit(l.strip_suffix(b"s")?)) { return Some(u); }
    match &l[..] { b"tomorrow" => return Some(Shift(1)), b"yesterday" => return Some(Shift(-1)), b"today" | b"now" => return Some(Shift(0)), b"ago" => return Some(Ago(-1)), b"hence" => return Some(Ago(1)), b"last" => return Some(Ord(-1)), b"this" => return Some(Ord(0)), b"next" => return Some(Ord(1)), _ => {} }
    const NTH: [&[u8]; 12] = [b"first", b"", b"third", b"fourth", b"fifth", b"sixth", b"seventh", b"eighth", b"ninth", b"tenth", b"eleventh", b"twelfth"];
    if let Some(n) = NTH.iter().position(|n| *n == &l[..]) { return Some(Ord(n as i64 + 1)); }
    if l.len() == 1 { return if l[0] == b'j' { None } else { Some(Letter(l[0])) }; }
    if l.contains(&b'.') { let p: Vec<u8> = l.iter().copied().filter(|c| *c != b'.').collect(); return if p.len() == 1 { Some(Letter(p[0])) } else { zone(&p) }; }
    None
}
fn tokens(s: &[u8], year: i32) -> Option<Vec<Tok>> {
    let (mut o, mut i) = (vec![], 0);
    while i < s.len() {
        let c = s[i];
        if c.is_ascii_whitespace() || c == 11 { i += 1; continue; }
        if c == b'(' { let mut n = 0; loop { match s.get(i)? { b'(' => n += 1, b')' => n -= 1, _ => {} } i += 1; if n == 0 { break; } } continue; }
        if c.is_ascii_alphabetic() { let st = i; while i < s.len() && (s[i].is_ascii_alphabetic() || s[i] == b'.') { i += 1; } o.push(word(&s[st..i], year)?); continue; }
        let sign = matches!(c, b'+' | b'-');
        if sign || c.is_ascii_digit() {
            let mut neg = false;
            if sign {
                neg = c == b'-';
                i += 1;
                while s.get(i).map_or(false, |c| c.is_ascii_whitespace()) { i += 1; }
                // A sign on its own is nothing.
                if !s.get(i).map_or(false, |c| c.is_ascii_digit()) { continue; }
            }
            let st = i;
            let mut v = 0i64;
            while let Some(d @ b'0'..=b'9') = s.get(i) { v = v.checked_mul(10)?.checked_add((d - b'0') as i64)?; i += 1; }
            let n = i - st;
            if matches!(s.get(i), Some(b'.' | b',')) && s.get(i + 1).map_or(false, |c| c.is_ascii_digit()) {
                i += 1;
                let (mut f, mut k, mut more) = (0i64, 0, false);
                while let Some(d @ b'0'..=b'9') = s.get(i) { if k < 9 { f = f * 10 + (d - b'0') as i64; k += 1; } else { more |= *d != b'0'; } i += 1; }
                while k < 9 { f *= 10; k += 1; }
                if neg { if more { f += 1; } if f > 0 { v = -v - 1; f = 1_000_000_000 - f; if f == 0 { v += 1; } } else { v = -v; } }
                o.push(Frac(v, f, sign));
            } else { o.push(Num(if neg { -v } else { v }, n, sign)); }
            continue;
        }
        o.push(Ch(c));
        i += 1;
    }
    Some(o)
}
/// Seconds east of UTC from +hh, +hhmm or +hh:mm.
fn zone(v: i64, digits: usize, min: Option<i64>) -> Option<i64> {
    let m = match min { Some(m) => v * 60 + if v < 0 { -m } else { m }, None if digits <= 2 => v * 60, None => v / 100 * 60 + v % 100 };
    if m.abs() > 24 * 60 { None } else { Some(m * 60) }
}
/// The time that a date means, from the time it is now. None if it's no date.
pub fn read(s: &[u8], now: Timespec) -> Option<Timespec> {
    let mut s = s.trim_ascii_start();
    if let Some(r) = s.strip_prefix(b"TZ=\"") {
        let e = sys::find_byte(r, b'"')?;
        time::set_tz(Some(r[..e].to_vec()));
        s = &r[e + 1..];
        let r = date(s, now);
        time::clear_tz();
        return r;
    }
    date(s, now)
}
fn date(s: &[u8], now: Timespec) -> Option<Timespec> {
    let n: Tm = time::local(now.sec);
    let t = tokens(s, n.year + 1900)?;
    if let [Ch(b'@'), x] = t[..] { return match x { Num(v, ..) => Some(Timespec { sec: v, nsec: 0 }), Frac(v, f, _) => Some(Timespec { sec: v, nsec: f }), _ => None }; }
    let (mut y, mut mo, mut d, mut ydigits) = (n.year as i64 + 1900, n.mon as i64 + 1, n.mday as i64, 0);
    let (mut h, mut mi, mut sec, mut ns, mut pm) = (0, 0, 0, 0, 24);
    let (mut times, mut dates, mut days, mut zones, mut locals) = (0, 0, 0, 0, 0);
    let (mut weekday, mut nth, mut offset, mut dst) = (0, 0, 0, false);
    let (mut ry, mut rm, mut rd, mut rs, mut rn, mut rels) = (0i64, 0i64, 0i64, 0i64, 0i64, false);
    let short = |v: i64, digits: usize| if digits == 2 { v + if v < 69 { 2000 } else { 1900 } } else { v };
    let mut i = 0;
    while i < t.len() {
        let r = &t[i..];
        let at = |k: usize| r.get(k).copied().unwrap_or(Ch(0));
        let unit = |v: i64, f: i64, u: Unit, m: i64| match u { self::Unit::Year => (v * m, 0, 0, 0, 0), self::Unit::Month => (0, v * m, 0, 0, 0), self::Unit::Day => (0, 0, v * m, 0, 0), self::Unit::Sec => (0, 0, 0, v * m, f * m) };
        // Amounts of time.
        let rel = match (r[0], at(1)) { (Num(v, ..), Unit(u, m)) => Some((unit(v, 0, u, m), 2)), (Frac(v, f, _), Unit(self::Unit::Sec, 1)) => Some((unit(v, f, self::Unit::Sec, 1), 2)), (Ord(v), Unit(u, m)) => Some((unit(v, 0, u, m), 2)), (Unit(u, m), _) => Some((unit(1, 0, u, m), 1)), (Shift(v), _) => Some((unit(v, 0, self::Unit::Day, 1), 1)), _ => None };
        if let Some((mut x, k)) = rel {
            i += k;
            // An amount with a sign right after a zone or a number can't be "ago".
            let bound = i > k && matches!(t[i - k - 1], Num(..) | Zone(_) | Letter(_)) && matches!(r[0], Num(_, _, true));
            if !matches!(r[0], Shift(_)) { if let Ago(m) = at(k) { if bound { return None; } x = (x.0 * m, x.1 * m, x.2 * m, x.3 * m, x.4 * m); i += 1; } }
            (ry, rm, rd, rs, rn) = (ry.checked_add(x.0)?, rm.checked_add(x.1)?, rd.checked_add(x.2)?, rs.checked_add(x.3)?, rn + x.4);
            rels = true;
            continue;
        }
        let secs = |x: Tok| match x { Num(v, _, false) => Some((v, 0)), Frac(v, f, false) => Some((v, f)), _ => None };
        // An offset from UTC. After hours and minutes even "+2 hours" is one, and an hour.
        let shift = |k: usize, clock: bool| match (at(k), at(k + 1), at(k + 2)) { (Num(_, _, true), Unit(..), _) if !clock => None, (Num(v, n, true), Ch(b':'), Num(m, _, false)) => Some((zone(v, n, Some(m)), k + 3)), (Num(v, n, true), ..) => Some((zone(v, n, None), k + 1)), _ => None };
        match (r[0], at(1), at(2)) {
            (Num(a, _, false), Pm(p), _) => { (h, mi, sec, ns, pm) = (a, 0, 0, 0, p); times += 1; i += 2; }
            (Num(a, _, false), Ch(b':'), Num(b, _, false)) => {
                (h, mi, sec, ns, pm) = (a, b, 0, 0, 24);
                times += 1;
                i += 3;
                if at(3) == Ch(b':') { (sec, ns) = secs(at(4))?; i += 2; }
                if let Some(Pm(p)) = t.get(i) { pm = *p; i += 1; } else if let Some((z, k)) = shift(i - (t.len() - r.len()), true) { offset = z?; zones += 1; i += k - (i - (t.len() - r.len())); }
            }
            (Num(a, n, false), Ch(b'/'), Num(b, _, false)) => {
                dates += 1;
                if let (Ch(b'/'), Num(c, m, false)) = (at(3), at(4)) { i += 5; if n >= 4 { (y, mo, d, ydigits) = (a, b, c, n); } else { (y, mo, d, ydigits) = (short(c, m), a, b, m); } } else { i += 3; (mo, d) = (a, b); }
            }
            (Num(a, n, false), Num(b, _, true), Num(c, _, true)) if b <= 0 && c <= 0 => { dates += 1; (y, mo, d, ydigits) = (short(a, n), -b, -c, n); i += 3; 
                // After T only a time of day will do.
                if at(3) == Letter(b't') { i += 1; if !matches!((at(4), at(5)), (Num(_, _, false), Ch(b':') | Num(_, _, true))) || matches!(at(7), Pm(_)) || at(7) == Ch(b':') && matches!(at(9), Pm(_)) { return None; } }
            }
            (Num(a, _, false), Month(m), Num(c, n, true)) => { dates += 1; (y, mo, d, ydigits) = (if c > 0 { c } else { short(-c, n) }, m, a, n); i += 3; }
            (Num(a, _, false), Month(m), Num(c, n, false)) => { dates += 1; (y, mo, d, ydigits) = (short(c, n), m, a, n); i += 3; }
            (Num(a, _, false), Month(m), _) => { dates += 1; (mo, d) = (m, a); i += 2; }
            (Month(m), Num(b, _, true), Num(c, n, true)) => { dates += 1; (y, mo, d, ydigits) = (if c > 0 { c } else { short(-c, n) }, m, b.abs(), n); i += 3; }
            (Month(m), Num(a, _, false), Ch(b',')) => { let Num(c, n, false) = at(3) else { return None }; dates += 1; (y, mo, d, ydigits) = (short(c, n), m, a, n); i += 4; }
            (Month(m), Num(a, _, false), _) => { dates += 1; (mo, d) = (m, a); i += 2; }
            (Ord(k), Day(w), _) | (Num(k, _, false), Day(w), _) => { days += 1; (nth, weekday) = (k, w); i += 2; }
            (Day(w), ..) => { days += 1; (nth, weekday) = (0, w); i += 1; if at(1) == Ch(b',') { i += 1; } }
            (Local(x), Dst, _) => { locals += 1; dst = x; i += 2; }
            (Local(x), ..) => { locals += 1; dst = x; i += 1; }
            (Zone(z), Dst, _) => { zones += 1; offset = z + 3600; i += 2; }
            (Zone(z), ..) => { zones += 1; offset = z; i += 1; if let Some((x, k)) = shift(1, false) { offset += x?; i += k - 1; } }
            (Letter(c), ..) => {
                zones += 1;
                offset = 3600 * match c { b'a'..=b'i' => (c - b'a') as i64 + 1, b'k'..=b'm' => (c - b'k') as i64 + 10, b'n'..=b'y' => -((c - b'n') as i64 + 1), _ => 0 };
                i += 1;
                if at(1) == Dst { offset += 3600; i += 1; } else if c == b't' { } else if let Some((x, k)) = shift(1, false) { offset += x?; i += k - 1; }
            }
            (Num(a, _, false), Num(_, _, true), _) if shift(1, false).is_some() => { let (z, k) = shift(1, false)?; offset = z?; zones += 1; times += 1; (h, mi, sec, ns, pm) = (a, 0, 0, 0, 24); i += k; }
            (Num(a, n, false), ..) => {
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
    if !(1..=12).contains(&mo) || d < 1 || d > time::month(y, mo) || mi > 59 || sec > 59 { return None; }
    // With a zone of its own, whether the local clock ever showed that time doesn't matter.
    let clock = h * 3600 + mi * 60 + sec;
    let real = |d: i64| -> Option<i64> { let e = time::epoch(y, mo, d, clock); let l = time::local(e); (l.hour as i64 * 3600 + l.min as i64 * 60 + l.sec as i64 == clock).then_some(e) };
    // Given or, with nothing but amounts, as it is now.
    let summer = if locals > 0 { Some(dst) } else if dates + days + times == 0 { Some(n.isdst > 0) } else { None };
    let mut e = if zones > 0 { 0 } else { real(d)? };
    if locals > 0 && (time::local(e).isdst > 0) != dst { return None; }
    if days > 0 && dates == 0 { let w = time::weekday(y, mo, d); d += (weekday - w).rem_euclid(7) + 7 * (nth - (nth > 0 && w != weekday) as i64); (y, mo, d) = time::civil(time::utc(y, mo, d, 0) / 86400); if zones == 0 { e = time::epoch(y, mo, d, clock); } }
    if ry != 0 || rm != 0 || rd != 0 { y += ry; mo += rm; d += rd; if zones == 0 { e = time::epoch(y, mo, d, clock); } }
    if zones > 0 { e = time::utc(y, mo, d, clock) - offset; }
    if let Some(dst) = summer { if zones == 0 { e = time::epoch_by(e, dst); } else { let l = time::epoch_by(time::epoch(y, mo, d, clock), dst); e = l + time::local(l).gmtoff - offset; } }
    let ns = ns + rn;
    Some(Timespec { sec: e.checked_add(rs)?.checked_add(ns.div_euclid(1_000_000_000))?, nsec: ns.rem_euclid(1_000_000_000) })
}
