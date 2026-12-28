// Text: how values look, formats, and what strings can do.
use crate::err::Py;
use crate::prelude::*;
use crate::{err::{self, fail, kind}, iter::*, over, val::*, vm::*};
use bare::sys::find;

pub fn floor(f: f64) -> f64 { if f.is_nan() || f.abs() >= 4503599627370496.0 { return f; } let i = f as i64 as f64; if i > f { i - 1.0 } else if i == 0.0 { f64::from_bits(f.to_bits() & 1 << 63) } else { i } }
pub fn sqrt(f: f64) -> f64 { use core::arch::x86_64::*; unsafe { let v = _mm_set_sd(f); _mm_cvtsd_f64(_mm_sqrt_sd(v, v)) } }
fn odd(f: f64) -> Option<&'static str> { if f.is_nan() { Some("nan") } else if f.is_infinite() { Some(if f > 0.0 { "inf" } else { "-inf" }) } else { None } }
/// 1.5e7 as Python writes it: 1.5e+07.
fn power(t: &str) -> String { let (m, e) = t.split_once('e').unwrap(); let e: i32 = e.parse().unwrap(); format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs()) }
pub fn float(f: f64) -> String {
    if let Some(o) = odd(f) { return o.to_string(); }
    let mut t = format!("{f:e}");
    // Of two equally near, the even one.
    let n = t.split_once('e').unwrap().0.bytes().filter(|c| c.is_ascii_digit()).count(); if n > 14 { let u = format!("{f:.*e}", n - 1); if u.parse() == Ok(f) { t = u; } }
    let (m, e) = t.split_once('e').unwrap(); let e: i32 = e.parse().unwrap();
    if !(-4..16).contains(&e) { return power(&t); }
    let (neg, m) = m.strip_prefix('-').map_or(("", m), |m| ("-", m)); let d: String = m.chars().filter(|c| *c != '.').collect();
    if e < 0 { return format!("{neg}0.{}{d}", "0".repeat(-e as usize - 1)); }
    let k = e as usize + 1; if d.len() <= k { format!("{neg}{d}{}.0", "0".repeat(k - d.len())) } else { format!("{neg}{}.{}", &d[..k], &d[k..]) }
}
fn general(f: f64, p: usize) -> String {
    let p = p.max(1); let t = format!("{:.*e}", p - 1, f); let e: i32 = t.split_once('e').unwrap().1.parse().unwrap();
    let cut = |t: &str| if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t.to_string() };
    if e >= -4 && e < p as i32 { cut(&format!("{:.*}", (p as i32 - 1 - e) as usize, f)) } else { let (m, x) = t.split_once('e').unwrap(); power(&format!("{}e{x}", cut(m))) }
}
pub fn repr(v: &V) -> Py<Vec<u8>> { let mut o = vec![]; show(v, &mut o)?; Ok(o) }
/// As str() shows it.
pub fn write(v: &V, o: &mut Vec<u8>) -> Py<()> { match v { V::Int(i) => number(*i, o), V::Path(s) => o.extend_from_slice(s.b()), V::Obj(e) if e.class.exc => o.extend(err::show(e)?), _ => match v.bytes() { Some(b) => o.extend_from_slice(b), None => show(v, o)? } } Ok(()) }
pub fn digits(i: i64, b: &mut [u8; 20]) -> &[u8] {
    let n = bare::num::digits(i.unsigned_abs(), b).len();
    let mut start = b.len() - n;
    if i < 0 { start -= 1; b[start] = b'-'; }
    &b[start..]
}
fn number(i: i64, o: &mut Vec<u8>) { o.extend_from_slice(digits(i, &mut [0; 20])); }
pub fn string(v: &V) -> Py<Vec<u8>> { let mut o = vec![]; write(v, &mut o)?; Ok(o) }
fn quoted(s: Text, o: &mut Vec<u8>) {
    let q = if s.b.contains(&b'\'') && !s.b.contains(&b'"') { '"' } else { '\'' };
    o.push(q as u8);
    for c in s.str().chars() {
        match c {
            '\n' => o.extend(b"\\n"), '\t' => o.extend(b"\\t"), '\r' => o.extend(b"\\r"), '\\' => o.extend(b"\\\\"), c if c == q => { o.push(b'\\'); o.push(q as u8); }
            ' '..='~' => o.push(c as u8), c if (c as u32) < 0xA1 || c == '\u{ad}' => o.extend(format!("\\x{:02x}", c as u32).bytes()),
            c => { if c.escape_debug().count() > 1 || c.is_whitespace() { over("a character to escape") } o.extend(c.encode_utf8(&mut [0; 4]).as_bytes()); }
        }
    }
    o.push(q as u8);
}
fn name(n: u32) -> String { String::from_utf8_lossy(crate::g().name(n as usize)).into_owned() }
fn show(v: &V, o: &mut Vec<u8>) -> Py<()> {
    if let Some(t) = v.text() { return Ok(quoted(t, o)); }
    let mut row = |a: &[u8], z: &[u8], v: &[V]| { o.extend(a); for (i, x) in v.iter().enumerate() { if i > 0 { o.extend(b", "); } show(x, o)?; } o.extend(z); Ok(()) };
    match v {
        V::None => o.extend(b"None"), V::Bool(b) => o.extend(if *b { &b"True"[..] } else { b"False" }), V::Int(i) => number(*i, o), V::Float(f) => o.extend(float(*f).bytes()), V::Big(b) => o.extend(b.show()?),
        V::Obj(e) if e.class.exc => o.extend(err::repr(e)?), V::Obj(x) => o.extend(format!("<__main__.{} object at {:#x}>", name(x.class.name), x.addr()).bytes()), V::Fun(f) => o.extend(format!("<function {} at {:#x}>", f.code.full, f.addr()).bytes()),
        V::Class(k) => o.extend(format!("<class '{}{}'>", if k.name == N::JSONDecodeError as u32 { "json.decoder." } else if err::own(k) { "" } else { "__main__." }, name(k.name)).bytes()), V::Fn(Mo::Builtin, n) if err::is_type(*n) => o.extend(format!("<class '{}'>", name(*n as u32)).bytes()),
        V::Path(s) => { o.extend(b"PosixPath("); quoted(s.t(), o); o.push(b')'); }
        V::List(l) => row(b"[", b"]", &l.all())?, V::Tuple(l) => row(b"(", if l.len() == 1 { b",)" } else { b")" }, l)?,
        V::Set(d) => if d.r().n == 0 { o.extend(b"set()") } else { let l = all(v)?; row(b"{", b"}", &l)? },
        V::Dict(d) => {
            let d = d.r();
            if d.kind == 2 { over("showing a defaultdict") }
            let mut e: Vec<(&V, &V)> = d.iter().collect();
            if d.kind == 1 { if d.n == 0 { return Ok(o.extend(b"Counter()")); } o.extend(b"Counter("); crate::val::sort(&mut e, |a, b| Ok(cmp(b.1, a.1, "<")?.unwrap()))?; }
            o.push(b'{'); for (i, (k, v)) in e.into_iter().enumerate() { if i > 0 { o.extend(b", "); } show(k, o)?; o.extend(b": "); show(v, o)?; } o.push(b'}');
            if d.kind == 1 { o.push(b')'); }
        }
        V::View(w) => { o.extend(match w.1 { N::keys => &b"dict_keys("[..], N::values => b"dict_values(", _ => b"dict_items(" }); let l = list(all(v)?); show(&l, o)?; o.push(b')'); }
        V::Range(r) => o.extend(if r.2 == 1 { format!("range({}, {})", r.0, r.1) } else { format!("range({}, {}, {})", r.0, r.1, r.2) }.bytes()),
        V::Bytes(b) => { let q = if b.b().contains(&b'\'') && !b.b().contains(&b'"') { b'"' } else { b'\'' }; o.push(b'b'); o.push(q); for &c in b.b().iter() { match c { b'\n' => o.extend(b"\\n"), b'\t' => o.extend(b"\\t"), b'\r' => o.extend(b"\\r"), b'\\' => o.extend(b"\\\\"), c if c == q => { o.push(b'\\'); o.push(c); } b' '..=b'~' => o.push(c), _ => o.extend(format!("\\x{c:02x}").bytes()) } } o.push(q); }
        _ => over("showing such a thing"),
    }
    Ok(())
}
struct Spec { fill: u8, align: u8, sign: u8, alt: bool, width: usize, comma: u8, prec: Option<usize>, kind: u8 }
fn pad(t: &[u8], s: &Spec, usual: u8, o: &mut Vec<u8>) {
    let n = s.width.saturating_sub(chars(t)); let a = if s.align == 0 { usual } else { s.align };
    // Zeros go after the sign.
    if a == b'=' { let k = (t.first().is_some_and(|c| b"+- ".contains(c))) as usize; o.extend(&t[..k]); o.extend(vec![s.fill; n]); o.extend(&t[k..]); return; }
    let l = match a { b'<' => 0, b'>' => n, _ => n / 2 };
    o.extend(vec![s.fill; l]); o.extend(t); o.extend(vec![s.fill; n - l]);
}
fn commas(t: String, c: u8) -> String { if c == 0 { return t; } let k = t.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(t.len()); let neg = t.starts_with('-') as usize; let mut o = t[..neg].to_string(); for (i, x) in t[neg..k].chars().enumerate() { if i > 0 && (k - neg - i) % 3 == 0 { o.push(c as char); } o.push(x); } o + &t[k..] }
/// As f"{v:spec}".
pub fn format(v: &V, spec: &[u8], o: &mut Vec<u8>) -> Py<()> {
    if spec.is_empty() { return Ok(o.extend(string(v)?)); }
    let mut p = Spec { fill: b' ', align: 0, sign: b'-', alt: false, width: 0, comma: 0, prec: None, kind: 0 };
    let mut i = 0; let at = |i: usize| spec.get(i).copied().unwrap_or(0);
    if spec.iter().any(|c| *c >= 128) { over("such a format") }
    if b"<>=^".contains(&at(1)) && spec.len() > 1 { p.fill = at(0); p.align = at(1); i = 2; } else if spec.len() > 0 && b"<>=^".contains(&at(0)) { p.align = at(0); i = 1; }
    if b"+- ".contains(&at(i)) { p.sign = at(i); i += 1; }
    if at(i) == b'#' { p.alt = true; i += 1; }
    if at(i) == b'0' { if p.align == 0 { p.fill = b'0'; if v.text().is_none() { p.align = b'='; } else { over("such a format") } } i += 1; }
    while at(i).is_ascii_digit() { p.width = p.width * 10 + (at(i) - b'0') as usize; i += 1; }
    if at(i) == b',' || at(i) == b'_' { p.comma = at(i); i += 1; }
    if at(i) == b'.' { i += 1; let mut n = 0; while at(i).is_ascii_digit() { n = n * 10 + (at(i) - b'0') as usize; i += 1; } p.prec = Some(n); }
    if i < spec.len() { p.kind = at(i); i += 1; }
    if i != spec.len() || p.width > 1 << 20 || p.comma != 0 && p.fill == b'0' { over("such a format") }
    let bad = || { err::error!(ValueError, "Unknown format code '{}' for object of type '{}'", p.kind as char, kind(v)) };
    if let Some(t) = v.text() { if !matches!(p.kind, 0 | b's') { return Err(bad()) } if false || p.comma != 0 || p.alt || p.sign != b'-' || p.align == b'=' { over("such a format") } let t = match p.prec { Some(n) => &t.b[..t.byte(n)], None => &t.b[..] }; return Ok(pad(t, &p, b'<', o)); }
    if let V::Big(b) = v { if p.prec.is_none() && matches!(p.kind, 0 | b'd' | b'x' | b'X' | b'b' | b'o') { if p.sign != b'-' && !b.negative() || p.alt || p.comma != 0 && !matches!(p.kind, 0 | b'd') { over("such a format") } let t = match p.kind { 0 | b'd' => commas(String::from_utf8(b.show()?).unwrap(), p.comma).into_bytes(), k => [if b.negative() { &b"-"[..] } else { b"" }, &b.radix(match k { b'b' => 1, b'o' => 3, _ => 4 }, k == b'X')].concat() }; return Ok(pad(&t, &p, b'>', o)); } }
    let n = match (num(v), v) { (Some(n), _) => n, (_, V::Big(b)) => Num::F(b.f()?), (_, V::None | V::List(_) | V::Tuple(_) | V::Dict(_) | V::Set(_) | V::Bytes(_) | V::Obj(_)) => fail!(TypeError, "unsupported format string passed to {}.__format__", kind(v)), _ => over("such a format") };
    let t = match (p.kind, n) {
        (0 | b'd', Num::I(i)) if p.prec.is_none() => commas(format!("{i}"), p.comma),
        (b'x' | b'X' | b'b' | b'o', Num::I(i)) if p.prec.is_none() && p.comma == 0 => { let a = i.unsigned_abs(); let t = match p.kind { b'x' => format!("{a:x}"), b'X' => format!("{a:X}"), b'b' => format!("{a:b}"), _ => format!("{a:o}") }; if p.alt && p.fill == b'0' { over("such a format") } format!("{}{}{t}", if i < 0 { "-" } else { "" }, if p.alt { match p.kind { b'x' => "0x", b'X' => "0X", b'b' => "0b", _ => "0o" } } else { "" }) }
        (0, Num::F(f)) if p.prec.is_none() => commas(float(f), p.comma),
        (b'f' | b'F' | b'e' | b'g' | b'%', n) => { if p.alt { over("such a format") } let f = n.f(); let f = if p.kind == b'%' { f * 100.0 } else { f }; let k = p.prec.unwrap_or(6); let t = if let Some(o) = odd(f) { o.to_string() } else { match p.kind { b'e' => power(&format!("{f:.k$e}")), b'g' => general(f, k), _ => format!("{f:.k$}") } }; commas(t, p.comma) + if p.kind == b'%' { "%" } else { "" } }
        (b'd', Num::I(_)) => fail!(ValueError, "Precision not allowed in integer format specifier"), _ if matches!(p.kind, b'n' | b'c' | b'E' | b'G' | 0 | b'x' | b'X' | b'b' | b'o') => over("such a format"), (0, _) => over("such a format"),
        _ => return Err(bad()),
    };
    let t = if p.sign != b'-' && !t.starts_with('-') { format!("{}{t}", p.sign as char) } else { t };
    pad(t.as_bytes(), &p, b'>', o);
    Ok(())
}
/// Which of the arguments, if there are several.
fn which(v: &V, k: usize, key: &Option<V>) -> Py<String> { Ok(match (v, key) { (_, Some(q)) => format!(" {}", String::from_utf8_lossy(&repr(q)?)), (V::Tuple(_), _) => format!(" {k}"), _ => String::new() }) }
/// "..." % v
pub fn percent(t: &[u8], v: &V) -> Py<Vec<u8>> {
    let vals: Vec<V> = match v { V::Tuple(t) => t.to_vec(), v => vec![v.clone()] };
    let (mut o, mut i, mut k, mut named) = (vec![], 0, 0, false);
    while i < t.len() {
        if t[i] != b'%' { o.push(t[i]); i += 1; continue; }
        i += 1; let at = |i: usize| t.get(i).copied().unwrap_or(0);
        if at(i) == b'%' { o.push(b'%'); i += 1; continue; }
        let mut key = None;
        if at(i) == b'(' { let e = find(&t[i..], b")").unwrap_or_else(|| over("such a format")); key = Some(s(&t[i + 1..i + e])); i += e + 1; named = true; }
        let mut p = Spec { fill: b' ', align: b'>', sign: b'-', alt: false, width: 0, comma: 0, prec: None, kind: 0 };
        loop { match at(i) { b'-' => p.align = b'<', b'0' => p.fill = b'0', b'+' => p.sign = b'+', b' ' => p.sign = b' ', b'#' => over("such a format"), _ => break } i += 1; }
        while at(i).is_ascii_digit() { p.width = p.width * 10 + (at(i) - b'0') as usize; i += 1; }
        if at(i) == b'.' { i += 1; let mut n = 0; while at(i).is_ascii_digit() { n = n * 10 + (at(i) - b'0') as usize; i += 1; } p.prec = Some(n); }
        let x = match &key { Some(q) => { if !matches!(v, V::Dict(_)) { over("such a format") } item(v, q)? } None => { k += 1; vals.get(k - 1).cloned().ok_or_else(|| err::error!(TypeError, "not enough arguments for format string (got {})", vals.len()))? } };
        let c = at(i); i += 1;
        let r = match c {
            b's' | b'r' => { p.fill = b' '; let r = if c == b's' { string(&x)? } else { repr(&x)? }; match p.prec { Some(n) => { let k = Text::from(&r[..]).byte(n); r[..k].to_vec() } None => r } }
            b'd' | b'i' => { if p.prec.is_some() { over("such a format") } match num(&x) { Some(Num::I(i)) => format!("{i}"), Some(Num::F(f)) if f.abs() < 9e15 => format!("{}", f as i64), Some(_) => over("such a format"), _ => if let V::Big(b) = &x { String::from_utf8(b.show()?).unwrap() } else { fail!(TypeError, "format argument{}: %{} requires a real number, not {}", which(v, k, &key)?, c as char, kind(&x)) } }.into_bytes() }
            b'x' | b'X' => match num(&x) { Some(Num::I(i)) if i >= 0 && p.prec.is_none() => if c == b'x' { format!("{i:x}") } else { format!("{i:X}") }, Some(Num::I(_)) => over("such a format"), _ => if let V::Big(_) = x { over("such a format") } else { fail!(TypeError, "format argument{}: %{} requires an integer, not {}", which(v, k, &key)?, c as char, kind(&x)) } }.into_bytes(),
            b'f' | b'e' | b'g' => { let f = match &x { V::Big(b) => b.f()?, _ => if let Some(number) = num(&x) { number.f() } else { fail!(TypeError, "format argument{}: %{} requires a real number, not {}", which(v, k, &key)?, c as char, kind(&x)) } }; let n = p.prec.unwrap_or(6); if odd(f).is_some() { over("such a format") } match c { b'f' => format!("{f:.n$}"), b'e' => power(&format!("{f:.n$e}")), _ => general(f, n) }.into_bytes() }
            _ => over("such a format"),
        };
        let r = if !matches!(c, b's' | b'r') && p.sign != b'-' && r[0] != b'-' { [&[p.sign], &r[..]].concat() } else { r };
        if p.fill == b'0' { if p.align == b'<' { p.fill = b' '; } else { p.align = b'='; } }
        pad(&r, &p, b'>', &mut o);
    }
    if !named && k != vals.len() && !matches!(v, V::Dict(_)) { fail!(TypeError, "not all arguments converted during string formatting (required {k}, got {})", vals.len()) }
    Ok(o)
}

fn space(c: char) -> bool { c.is_whitespace() || ('\x1c'..='\x1f').contains(&c) }
pub fn trim<'a>(t: &'a str, of: Option<&str>, l: bool, r: bool) -> &'a str { let f = |c: char| of.map_or(space(c), |o| o.contains(c)); let t = if l { t.trim_start_matches(f) } else { t }; if r { t.trim_end_matches(f) } else { t } }
pub fn rfind(h: &[u8], n: &[u8]) -> Option<usize> { if n.len() > h.len() { return None; } let mut i = h.len() - n.len(); loop { if h[i..].starts_with(n) { return Some(i); } if i == 0 { return None; } i -= 1; } }
fn gather(mut i: It) -> Py<V> { let mut l = Vec::new(); while let Some(x) = i.next()? { l.push(x); } l.shrink_to_fit(); Ok(list(l)) }
pub fn count(h: &[u8], n: &[u8]) -> usize { let (mut i, mut k) = (0, 0); while let Some(j) = find(&h[i..], n) { i += j + n.len(); k += 1; } k }
pub fn replace(h: &[u8], a: &[u8], b: &[u8], max: usize) -> Vec<u8> { let mut o = Vec::with_capacity(h.len() + b.len()); let (mut i, mut k) = (0, 0); while k < max { let Some(j) = find(&h[i..], a) else { break }; o.extend(&h[i..i + j]); o.extend(b); i += j + a.len(); k += 1; } o.extend(&h[i..]); o }
/// The next word from i, and where it ends.
#[inline(always)]
pub fn word(b: &[u8], mut i: usize) -> Option<(&[u8], usize)> {
    let blank = |c: u8| c == b' ' || (9..=13).contains(&c) || (28..=31).contains(&c);
    while i < b.len() && blank(b[i]) { i += 1; }
    let mut a = i;
    loop {
        // Skip printable ASCII. Only the first byte below 33 or above 127 matters.
        while let Some(chunk) = b[i..].first_chunk() {
            let v = u64::from_le_bytes(*chunk);
            let m = (v | v.wrapping_sub(0x2121212121212121)) & 0x8080808080808080;
            if m != 0 { i += m.trailing_zeros() as usize / 8; break; }
            i += 8;
        }
        while i < b.len() && b[i] < 128 && !blank(b[i]) { i += 1; }
        if i == b.len() || b[i] < 128 { return (i > a).then(|| (&b[a..i], i)); }
        let (c, width) = bare::locale::decode(b, i, true);
        if space(char::from_u32(c).unwrap_or_else(|| over("invalid text"))) {
            if i > a { return Some((&b[a..i], i)); }
            i += width;
            while i < b.len() && blank(b[i]) { i += 1; }
            a = i;
        } else { i += width; }
    }
}
/// Where the line from i ends, and where the next one starts.
pub fn line_end(b: &[u8], i: usize) -> (usize, usize) {
    let mut k = i;
    while k < b.len() {
        match b[k] { b'\r' if b.get(k + 1) == Some(&b'\n') => return (k, k + 2), 10..=13 | 0x1c..=0x1e => return (k, k + 1), 0xC2 if b.get(k + 1) == Some(&0x85) => return (k, k + 2), 0xE2 if b.get(k + 1) == Some(&0x80) && matches!(b.get(k + 2), Some(0xA8 | 0xA9)) => return (k, k + 3), _ => k += 1 }
    }
    (k, k)
}
pub fn arg<'a>(a: &'a [V], kw: &'a [(u32, V)], i: usize, n: N) -> Option<&'a V> { a.get(i).or_else(|| kw.iter().find(|k| k.0 == n as u32).map(|k| &k.1)) }
/// Hands over if there are arguments beyond the known ones.
pub fn only(a: &[V], most: usize, kw: &[(u32, V)], n: &[N]) { if a.len() > most || kw.iter().any(|k| !n.iter().any(|n| *n as u32 == k.0)) { over("an argument") } }
/// Lazy: whether an iterator will do where the original makes a list.
pub fn method(o: &V, n: N, a: &[V], kw: &[(u32, V)], lazy: bool) -> Py<V> {
    let t = o.text().unwrap();
    let text = |i: usize| -> Text { a.get(i).and_then(|v| v.text()).unwrap_or_else(|| over("such an argument")) };
    let int = |i: usize, d: i64| match a.get(i) { Some(V::Int(i)) => *i, None | Some(V::None) => d, _ => over("such an argument") };
    if !kw.is_empty() && !matches!(n, N::split | N::rsplit | N::splitlines | N::encode | N::replace | N::format) { over("an argument") }
    let most = match n { N::count | N::index | N::find | N::rfind | N::rindex | N::replace | N::startswith | N::endswith => 3, N::split | N::rsplit | N::ljust | N::rjust | N::center | N::encode => 2, N::format => 99, _ => 1 };
    if a.len() > most { over("an argument") }
    let b = t.b;
    // The part of the text that a search is limited to.
    let part = || { if a.len() < 2 { return (0, b.len()); } let n = t.len() as i64; let f = |i: i64| (if i < 0 { i + n } else { i }).clamp(0, n) as usize; if int(1, 0) > n { over("a search beyond the end") } let (x, y) = (t.byte(f(int(1, 0))), t.byte(f(int(2, n)))); (x, y.max(x)) };
    Ok(match n {
        N::replace => { let k = arg(a, kw, 2, N::count).map_or(-1, |v| if let V::Int(i) = v { *i } else { over("such an argument") }); only(a, 3, kw, &[N::count]); let (x, y) = (text(0), text(1)); if x.b.is_empty() { over("replacing nothing") } if find(b, x.b).is_none() { return Ok(o.clone()); } s(replace(b, x.b, y.b, if k < 0 { usize::MAX } else { k as usize })) }
        N::count => { let (x, y) = part(); let n = text(0); if n.b.is_empty() { over("counting nothing") } V::Int(count(&b[x..y], n.b) as i64) }
        N::find | N::index | N::rfind | N::rindex => { let (x, y) = part(); let w = text(0).b; let r = if matches!(n, N::find | N::index) { if w.is_empty() { Some(0) } else { find(&b[x..y], w) } } else { rfind(&b[x..y], w) }; match r { Some(i) => V::Int(t.char(x + i) as i64), None if matches!(n, N::find | N::rfind) => V::Int(-1), _ => fail!(ValueError, "substring not found") } }
        N::startswith | N::endswith => { let (x, y) = part(); let f = |v: &V| { let Some(w) = v.bytes() else { over("such an argument") }; if n == N::startswith { b[x..y].starts_with(w) } else { b[x..y].ends_with(w) } }; V::Bool(match a.first() { Some(V::Tuple(v)) => v.iter().any(f), Some(v) => f(v), None => over("a missing argument") }) }
        N::split | N::rsplit => {
            only(a, 2, kw, &[N::sep, N::maxsplit]);
            let max = arg(a, kw, 1, N::maxsplit).map_or(-1, |v| if let V::Int(i) = v { *i } else { over("such an argument") });
            let mut v: Vec<V> = vec![];
            match arg(a, kw, 0, N::sep) {
                None | Some(V::None) => {
                    if max < 0 { let i = It::Words(o.clone(), 0); return Ok(if lazy { V::Iter(Shared::new(i)) } else { gather(i)? }); }
                    if n == N::rsplit { let mut r = trim(t.str(), None, false, true); while v.len() < max as usize && !r.is_empty() { match r.rfind(space) { Some(i) => { let k = i + r[i..].chars().next().unwrap().len_utf8(); v.push(s(&r[k..])); r = trim(&r[..i], None, false, true); } None => break } } if !r.is_empty() { v.push(s(r)); } v.reverse(); return Ok(list(v)); }
                    let mut r = trim(t.str(), None, true, false); while v.len() < max as usize { match r.find(space) { Some(i) => { v.push(s(&r[..i])); r = trim(&r[i..], None, true, false); if r.is_empty() { break; } } None => break } } if !r.is_empty() { v.push(s(r)); }
                }
                Some(sep) => {
                    let w = sep.bytes().unwrap_or_else(|| over("such an argument")); if w.is_empty() { fail!(ValueError, "empty separator") }
                    if n == N::split && max < 0 { let i = It::Parts(o.clone(), sep.clone(), 0); return Ok(if lazy { V::Iter(Shared::new(i)) } else { gather(i)? }); }
                    let max = if max < 0 { usize::MAX } else { max as usize };
                    if n == N::rsplit { let mut e = b.len(); while v.len() < max { match rfind(&b[..e], w) { Some(i) => { v.push(s(&b[i + w.len()..e])); e = i; } None => break } } v.push(s(&b[..e])); v.reverse(); }
                    else { let mut i = 0; while v.len() < max { match find(&b[i..], w) { Some(j) => { v.push(s(&b[i..i + j])); i += j + w.len(); } None => break } } v.push(s(&b[i..])); }
                }
            }
            list(v)
        }
        N::splitlines => { only(a, 1, kw, &[N::keepends]); let i = It::Lines(o.clone(), 0, arg(a, kw, 0, N::keepends).is_some_and(truth)); if lazy { V::Iter(Shared::new(i)) } else { gather(i)? } }
        N::strip | N::lstrip | N::rstrip => { let r = trim(t.str(), match a.first() { None | Some(V::None) => None, _ => Some(text(0).str()) }, n != N::rstrip, n != N::lstrip); if r.len() == b.len() { o.clone() } else { s(r) } }
        N::join => { let mut o = vec![]; let mut first = true; if a.is_empty() { over("a missing argument") } if !iterable(&a[0]) { fail!(TypeError, "can only join an iterable") } let mut i = 0; each(&a[0], &mut |x| { let Some(x) = x.bytes() else { fail!(TypeError, "sequence item {i}: expected str instance, {} found", kind(&x)) }; if !first { o.extend(b); } first = false; i += 1; o.extend(x); Ok(true) })?; s(o) }
        N::lower if b.is_ascii() => s(b.to_ascii_lowercase()), N::upper if b.is_ascii() => s(b.to_ascii_uppercase()),
        N::lower | N::upper => { if !t.str().is_ascii() && t.str().contains(['Σ', 'ß', 'İ', 'ŉ']) { over("odd letters") } s(if n == N::lower { t.str().to_lowercase() } else { t.str().to_uppercase() }) }
        N::isdigit | N::isalpha | N::isalnum | N::isspace | N::isupper | N::islower => {
            if n == N::isspace { return Ok(V::Bool(!b.is_empty() && t.str().chars().all(space))); }
            if !t.str().is_ascii() { over("kinds of letters") }
            V::Bool(!b.is_empty() && match n { N::isdigit => b.iter().all(|c| c.is_ascii_digit()), N::isalpha => b.iter().all(|c| c.is_ascii_alphabetic()), N::isalnum => b.iter().all(|c| c.is_ascii_alphanumeric()), N::isupper => b.iter().any(|c| c.is_ascii_uppercase()) && !b.iter().any(|c| c.is_ascii_lowercase()), _ => b.iter().any(|c| c.is_ascii_lowercase()) && !b.iter().any(|c| c.is_ascii_uppercase()) })
        }
        N::partition | N::rpartition => { let w = text(0).b; if w.is_empty() { fail!(ValueError, "empty separator") } tuple(match if n == N::partition { find(b, w) } else { rfind(b, w) } { Some(i) => vec![s(&b[..i]), s(w), s(&b[i + w.len()..])], None if n == N::partition => vec![o.clone(), s(""), s("")], None => vec![s(""), s(""), o.clone()] }) }
        N::encode if arg(a, kw, 0, N::encoding).and_then(|v| v.bytes()) == Some(b"ascii") && a.len() + kw.len() == 1 => {
            let Some(i) = b.iter().position(|c| *c > 127) else { return Ok(raw(b)) }; let i = chars(&b[..i]); let c: Vec<char> = t.str().chars().skip(i).take_while(|c| !c.is_ascii()).collect();
            let what = if let [c] = c[..] { let c = c as u32; format!("character '{}' in position {i}", if c < 256 { format!("\\x{c:02x}") } else if c < 65536 { format!("\\u{c:04x}") } else { format!("\\U{c:08x}") }) } else { format!("characters in position {i}-{}", i + c.len() - 1) };
            fail!(UnicodeEncodeError, "'ascii' codec can't encode {what}: ordinal not in range(128)")
        }
        N::encode => { crate::files::plain(arg(a, kw, 0, N::encoding)); only(a, 2, kw, &[N::encoding, N::errors]); raw(b) }
        N::ljust | N::rjust | N::zfill => { let k = (int(0, 0).max(0) as usize).saturating_sub(t.len()); let f = if n == N::zfill { if b.first().is_some_and(|c| b"+-".contains(c)) { return Ok(s([&b[..1], &b"0".repeat(k), &b[1..]].concat())); } b"0".to_vec() } else if a.len() > 1 { text(1).b.to_vec() } else { b" ".to_vec() }; let f = f.repeat(k); s(if n == N::ljust { [b, &f].concat() } else { [&f, b].concat() }) }
        N::removeprefix => s(b.strip_prefix(text(0).b).unwrap_or(b)), N::removesuffix => s(b.strip_suffix(text(0).b).unwrap_or(b)),
        N::format => {
            let (mut out, mut i, mut k) = (vec![], 0, 0);
            while i < b.len() {
                let c = b[i]; i += 1;
                if c != b'{' && c != b'}' { out.push(c); continue; }
                if b.get(i) == Some(&c) { out.push(c); i += 1; continue; }
                let e = find(&b[i..], b"}").unwrap_or_else(|| over("such a format")); let f = &b[i..i + e]; i += e + 1;
                if c == b'}' || f.iter().any(|c| b"{![.".contains(c) && find(f, b":").is_none_or(|k| k > f.iter().position(|x| x == c).unwrap())) { over("such a format") }
                let (name, spec) = match find(f, b":") { Some(k) => (&f[..k], &f[k + 1..]), None => (f, &b""[..]) };
                let v = if name.is_empty() { k += 1; a.get(k - 1) } else if name.iter().all(|c| c.is_ascii_digit()) { if k > 0 { over("such a format") } a.get(core::str::from_utf8(name).unwrap().parse::<usize>().unwrap_or(99)) } else { kw.iter().find(|x| crate::g().name(x.0 as usize) == name).map(|x| &x.1) };
                format(v.ok_or_else(|| if name.is_empty() || name[0].is_ascii_digit() { err::error!(IndexError, "Replacement index {} out of range for positional args tuple", if name.is_empty() { (k - 1).to_string() } else { String::from_utf8_lossy(name).into_owned() }) } else { err::fail_with(N::KeyError, vec![s(name)]) })?, spec, &mut out)?;
            }
            s(out)
        }
        _ => return Err(err::no_attr(o, n as u32)),
    })
}
