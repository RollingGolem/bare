const PAIRS: [[u8;2]; 100] = {
    let mut pairs = [[0;2]; 100];
    let mut i = 0;
    while i < pairs.len() {
        pairs[i] = [b'0' + i as u8 / 10, b'0' + i as u8 % 10];
        i += 1;
    }
    pairs
};
/// Write a decimal number backwards into a caller's buffer.
pub fn digits(mut n: u64, d: &mut [u8; 20]) -> &[u8] {
    let mut k = d.len();
    while n >= 100 {
        let pair = (n % 100) as u8;
        n /= 100;
        k -= 2;
        d[k..k+2].copy_from_slice(&PAIRS[pair as usize]);
    }
    d[k-2..k].copy_from_slice(&PAIRS[n as usize]);
    &d[k-2+(n < 10) as usize..]
}

/// SSE2 is part of x86-64. Core alone has no f64::sqrt.
#[inline]
#[expect(unsafe_code, reason = "SSE2 is part of the x86-64 ABI")]
pub fn sqrt(x: f64) -> f64 {
    use core::arch::x86_64::*;
    unsafe { let v = _mm_set_sd(x); _mm_cvtsd_f64(_mm_sqrt_sd(v, v)) }
}

// x87 80-bit floating point as printf %Lf/%Le/%Lg/%La and strtold see it, done exactly with integers.
use crate::prelude::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Num, Inf, Nan }
/// m * 2^e. Normal numbers have the top bit of m set; denormals have e == EMIN.
#[derive(Clone, Copy, Debug)]
pub struct Ld { pub neg: bool, pub kind: Kind, pub m: u64, pub e: i32 }
const EMIN: i32 = -16445;
const EMAX: i32 = 16320; // exponent of the largest finite value's lowest bit
pub const ZERO: Ld = Ld { neg: false, kind: Kind::Num, m: 0, e: 0 };

type Big = Vec<u64>; // little-endian
fn mul_add(b: &mut Big, k: u64, a: u64) { let mut c = a as u128; for x in b.iter_mut() { c += *x as u128 * k as u128; *x = c as u64; c >>= 64; } if c != 0 { b.push(c as u64); } }
fn pow10(b: &mut Big, mut n: u32) { while n >= 19 { mul_add(b, 10_000_000_000_000_000_000, 0); n -= 19; } if n > 0 { mul_add(b, 10u64.pow(n), 0); } }
fn bits(b: &Big) -> usize { match b.iter().rposition(|&x| x != 0) { Some(k) => k * 64 + 64 - b[k].leading_zeros() as usize, None => 0 } }
fn shl(b: &mut Big, n: usize) {
    let (w, s) = (n / 64, n % 64);
    if s > 0 { let mut c = 0; for x in b.iter_mut() { let y = *x; *x = y << s | c; c = y >> (64 - s); } if c != 0 { b.push(c); } }
    if w > 0 { b.splice(0..0, core::iter::repeat(0).take(w)); }
}
fn less(a: &Big, b: &Big) -> bool {
    for i in (0..a.len().max(b.len())).rev() { let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0)); if x != y { return x < y; } }
    false
}
fn sub(a: &mut Big, b: &Big) { let mut c = false; for (i, x) in a.iter_mut().enumerate() { let y = b.get(i).copied().unwrap_or(0); let (r, o) = x.overflowing_sub(y); let (r, p) = r.overflowing_sub(c as u64); *x = r; c = o || p; } }
// Drop low bits, rounding halfway cases to even. A negative shift pads with zeros.
fn rounded(q: u128, drop: i32, sticky: bool) -> u128 {
    if drop <= 0 { return q << -drop; }
    let mut m = 0u128;
    if drop <= 128 {
        let rest = if drop == 128 { q } else { m = q >> drop; q & ((1 << drop) - 1) };
        let half = 1u128 << (drop - 1);
        if rest > half || rest == half && (sticky || m & 1 == 1) { m += 1; }
    }
    m
}
/// The value of q * 2^e (plus something smaller if sticky), rounded half to even. q has at least 66 significant bits, or is exact.
fn round(neg: bool, q: u128, e: i32, sticky: bool) -> Ld {
    if q == 0 { return Ld { neg, ..ZERO }; }
    let len = 128 - q.leading_zeros() as i32;
    let mut drop = (len - 64).max(EMIN - e);
    if drop <= 0 { let s = (64 - len).min(e - EMIN); return finish(neg, (q << s) as u64, e - s); }
    let mut m = rounded(q, drop, sticky);
    if m >> 64 != 0 { m >>= 1; drop += 1; }
    finish(neg, m as u64, e + drop)
}
fn finish(neg: bool, m: u64, e: i32) -> Ld {
    if m == 0 { return Ld { neg, ..ZERO }; }
    if e > EMAX { return Ld { neg, kind: Kind::Inf, m: 0, e: 0 }; }
    Ld { neg, kind: Kind::Num, m, e }
}
fn decimal(neg: bool, digits: &[u8], x: i64) -> Ld {
    let k = digits.iter().position(|&c| c != b'0').unwrap_or(digits.len());
    let d = &digits[k..];
    let d = &d[..d.iter().rposition(|&c| c != b'0').map_or(0, |n| n + 1)];
    let x = x + (digits.len() - k - d.len()) as i64;
    if d.is_empty() { return Ld { neg, ..ZERO }; }
    if x + d.len() as i64 > 5000 { return Ld { neg, kind: Kind::Inf, m: 0, e: 0 }; }
    if x + (d.len() as i64) < -5000 { return Ld { neg, ..ZERO }; }
    let mut a: Big = vec![];
    for c in d.chunks(19) { mul_add(&mut a, 10u64.pow(c.len() as u32), c.iter().fold(0, |n, &c| n * 10 + (c - b'0') as u64)); }
    let mut e = 0i32;
    if x >= 0 {
        pow10(&mut a, x as u32);
        let n = bits(&a);
        if n <= 128 { return round(neg, a[0] as u128 | (a.get(1).copied().unwrap_or(0) as u128) << 64, 0, false); }
        // Keep the top 128 bits; anything below only matters as "not zero".
        let s = n - 128;
        let (w, r) = (s / 64, s % 64);
        let g = |i: usize| a.get(i).copied().unwrap_or(0);
        let part = |i: usize| if r == 0 { g(i) } else { g(i) >> r | g(i + 1) << (64 - r) };
        let sticky = a[..w].iter().any(|&v| v != 0) || r > 0 && a[w] << (64 - r) != 0;
        return round(neg, part(w) as u128 | (part(w + 1) as u128) << 64, s as i32, sticky);
    }
    let mut b: Big = vec![1];
    pow10(&mut b, -x as u32);
    // Scale so that the quotient has 67 or 68 bits, then divide bit by bit.
    let want = bits(&b) as i64 + 67 - bits(&a) as i64;
    if want > 0 { shl(&mut a, want as usize); } else if want < 0 { shl(&mut b, -want as usize); }
    e -= want as i32;
    shl(&mut b, 68);
    let mut q = 0u128;
    for _ in 0..69 {
        q <<= 1;
        if !less(&a, &b) { sub(&mut a, &b); q |= 1; }
        let mut c = 0; for v in b.iter_mut().rev() { let y = *v; *v = y >> 1 | c; c = y << 63; }
    }
    round(neg, q, e, a.iter().any(|&v| v != 0))
}
fn exponent(s: &[u8], mut j: usize) -> Option<(i64, usize)> {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let n = at(j + 1) == b'-';
    j += 1 + matches!(at(j + 1), b'-' | b'+') as usize;
    if !at(j).is_ascii_digit() { return None; }
    let mut v = 0i64;
    while at(j).is_ascii_digit() { v = (v * 10 + (at(j) - b'0') as i64).min(1 << 40); j += 1; }
    Some((if n { -v } else { v }, j))
}
fn hexadecimal(s: &[u8], i: usize) -> (u128, i32, bool, usize) {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut j = i + 2;
    let (mut q, mut e, mut sticky, mut dot) = (0u128, 0i64, false, false);
    loop {
        let c = at(j);
        if c == b'.' && !dot { dot = true; j += 1; continue; }
        let Some(d) = (c as char).to_digit(16) else { break };
        if q >> 120 == 0 { q = q << 4 | d as u128; if dot { e -= 4; } } else { sticky |= d != 0; if !dot { e += 4; } }
        j += 1;
    }
    if at(j) | 32 == b'p' { if let Some((x, k)) = exponent(s, j) { e += x; j = k; } }
    (q, e.clamp(-40000, 40000) as i32, sticky, j)
}

/// Hexadecimal magnitude starting with 0x. Round directly to binary64, including subnormals.
pub fn hex_float(s: &[u8]) -> f64 {
    let (q, e, sticky, _) = hexadecimal(s, 0);
    let top = 127 - q.leading_zeros() as i32 + e;
    if q == 0 || top < -1075 { return 0.0; }
    if top > 1023 { return f64::INFINITY; }
    let m = rounded(q, (top - 52).max(-1074) - e, sticky);
    // Include the leading bit in m so a carry increments the exponent.
    f64::from_bits((((top + 1022).max(0) as u64) << 52) + m as u64)
}

/// strtold: the value and how many bytes it used (0 if there is no number).
pub fn parse(s: &[u8]) -> (Ld, usize) {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut i = s.iter().position(|c| !(c.is_ascii_whitespace() || *c == 11)).unwrap_or(s.len());
    let neg = at(i) == b'-';
    if matches!(at(i), b'-' | b'+') { i += 1; }
    let word = |w: &[u8]| s.len() >= i + w.len() && s[i..i + w.len()].eq_ignore_ascii_case(w);
    if word(b"inf") { return (Ld { neg, kind: Kind::Inf, m: 0, e: 0 }, i + if word(b"infinity") { 8 } else { 3 }); }
    if word(b"nan") {
        let mut e = i + 3;
        if at(e) == b'(' { let mut j = e + 1; while at(j).is_ascii_alphanumeric() || at(j) == b'_' { j += 1; } if at(j) == b')' { e = j + 1; } }
        return (Ld { neg, kind: Kind::Nan, m: 0, e: 0 }, e);
    }
    if at(i) == b'0' && at(i + 1) | 32 == b'x' && (at(i + 2).is_ascii_hexdigit() || at(i + 2) == b'.' && at(i + 3).is_ascii_hexdigit()) {
        let (q, e, sticky, j) = hexadecimal(s, i);
        return (round(neg, q, e, sticky), j);
    }
    let (mut j, mut dot, mut x) = (i, false, 0i64);
    let mut d = vec![];
    loop {
        match at(j) { c @ b'0'..=b'9' => { d.push(c); if dot { x -= 1; } } b'.' if !dot => dot = true, _ => break }
        j += 1;
    }
    if d.is_empty() { return (ZERO, 0); }
    if at(j) | 32 == b'e' { if let Some((v, k)) = exponent(s, j) { x += v; j = k; } }
    (decimal(neg, &d, x), j)
}

/// Exact decimal expansion: digits, and how many of them are before the point (negative: zeros after it).
fn expand(v: &Ld) -> (Vec<u8>, i32) {
    if v.m == 0 { return (vec![], 0); }
    // An integer: m * 2^e, or m * 5^-e with the point moved left -e places.
    let tz = v.m.trailing_zeros() as i32;
    let (m, e) = if v.e < 0 { let k = tz.min(-v.e); (v.m >> k, v.e + k) } else { (v.m, v.e) };
    let mut a: Big = vec![m];
    if e > 0 { shl(&mut a, e as usize); } else { let mut n = -e; while n >= 27 { mul_add(&mut a, 7_450_580_596_923_828_125, 0); n -= 27; } mul_add(&mut a, 5u64.pow(n as u32), 0); }
    let mut parts = vec![];
    while let Some(k) = a.iter().rposition(|&x| x != 0) {
        a.truncate(k + 1);
        let mut r = 0u128;
        for x in a.iter_mut().rev() { r = r << 64 | *x as u128; *x = (r / 10_000_000_000_000_000_000) as u64; r %= 10_000_000_000_000_000_000; }
        parts.push(r as u64);
    }
    let mut d = parts.pop().unwrap().to_string().into_bytes();
    for p in parts.iter().rev() { let mut p = *p; let mut b = [b'0'; 19]; for c in b.iter_mut().rev() { *c = b'0' + (p % 10) as u8; p /= 10; } d.extend_from_slice(&b); }
    let point = d.len() as i32 + e.min(0);
    (d, point)
}
/// Cuts to n digits, rounding half to even. True if a carry added a digit in front.
fn cut(d: &mut Vec<u8>, n: i64) -> bool {
    if n < 0 { d.clear(); return false; }
    let n = n as usize;
    if d.len() <= n { return false; }
    let up = d[n] > b'5' || d[n] == b'5' && (d[n + 1..].iter().any(|&c| c != b'0') || n > 0 && d[n - 1] & 1 == 1);
    d.truncate(n);
    if !up { return false; }
    for c in d.iter_mut().rev() { if *c == b'9' { *c = b'0'; } else { *c += 1; return false; } }
    d.insert(0, b'1');
    true
}
#[derive(Clone, Copy, Default)]
pub struct Flags { pub left: bool, pub plus: bool, pub space: bool, pub alt: bool, pub zero: bool }

/// printf("%[flags][width][.prec]L<conv>").
pub fn format(v: &Ld, f: Flags, width: usize, prec: Option<usize>, conv: u8, o: &mut Vec<u8>) {
    let c = conv | 32;
    let mut b: Vec<u8> = vec![];
    let mut pre = 0;
    match v.kind {
        Kind::Inf => b.extend(b"inf"), Kind::Nan => b.extend(b"nan"),
        Kind::Num if c == b'a' => { b.extend(b"0x"); pre = 2; hex(v, f, prec, &mut b); }
        Kind::Num => {
            let (mut d, mut point) = expand(v);
            let zero = d.is_empty();
            let p = prec.unwrap_or(6) as i64;
            let fixed = |mut d: Vec<u8>, mut point: i32, p: i64, trim: bool, b: &mut Vec<u8>| {
                if cut(&mut d, point as i64 + p) { point += 1; }
                if point <= 0 || d.is_empty() { b.push(b'0'); } else { for i in 0..point as usize { b.push(d.get(i).copied().unwrap_or(b'0')); } }
                let at = b.len();
                b.push(b'.');
                for i in 0..p { let k = point as i64 + i; b.push(if k < 0 { b'0' } else { d.get(k as usize).copied().unwrap_or(b'0') }); }
                tidy(b, at, trim, f.alt);
            };
            let sci = |mut d: Vec<u8>, mut point: i32, p: i64, trim: bool, b: &mut Vec<u8>| {
                if cut(&mut d, p + 1) { point += 1; }
                b.push(d.first().copied().unwrap_or(b'0'));
                let at = b.len();
                b.push(b'.');
                for i in 0..p { b.push(d.get(i as usize + 1).copied().unwrap_or(b'0')); }
                tidy(b, at, trim, f.alt);
                let x = if d.is_empty() { 0 } else { point - 1 };
                b.push(b'e');
                b.push(if x < 0 { b'-' } else { b'+' });
                if x.abs() < 10 { b.push(b'0'); }
                b.extend(x.abs().to_string().bytes());
            };
            match c {
                b'f' => fixed(d, point, p, false, &mut b),
                b'e' => sci(d, point, p, false, &mut b),
                _ => {
                    let p = p.max(1);
                    let carry = cut(&mut d, p);
                    if carry { point += 1; d.truncate(p as usize); }
                    let x = if zero { 0 } else { point as i64 - 1 };
                    if x >= -4 && x < p { fixed(d, if zero { 1 } else { point }, p - 1 - x, !f.alt, &mut b); }
                    // Rounding from fixed to scientific leaves only the decimal point for %#g.
                    else { sci(d, point, if carry && x == p { 0 } else { p - 1 }, !f.alt, &mut b); }
                }
            }
        }
    }
    if conv < b'a' { b.make_ascii_uppercase(); }
    let sign: &[u8] = if v.neg { b"-" } else if f.plus { b"+" } else if f.space { b" " } else { b"" };
    let k = width.saturating_sub(sign.len() + b.len());
    let zeros = f.zero && !f.left && v.kind == Kind::Num;
    if !zeros && !f.left { o.resize(o.len() + k, b' '); }
    o.extend_from_slice(sign);
    o.extend_from_slice(&b[..pre]);
    if zeros { o.resize(o.len() + k, b'0'); }
    o.extend_from_slice(&b[pre..]);
    if f.left { o.resize(o.len() + k, b' '); }
}
/// Drops trailing zeros (for %g) and a bare point. The point is at `at`.
fn tidy(b: &mut Vec<u8>, at: usize, trim: bool, alt: bool) {
    if trim { while b.len() > at + 1 && b.last() == Some(&b'0') { b.pop(); } }
    if b.len() == at + 1 && !alt { b.pop(); }
}
fn hex(v: &Ld, f: Flags, prec: Option<usize>, b: &mut Vec<u8>) {
    let mut e = if v.m == 0 { 0 } else { v.e + 60 };
    let mut m = v.m as u128; // one digit, then 15 more
    let digits = match prec { Some(p) => p, None => if v.m == 0 { 0 } else { 15 - v.m.trailing_zeros().min(60) as usize / 4 } };
    if digits < 15 {
        let drop = 60 - digits as u32 * 4;
        let (rest, half) = (m & ((1 << drop) - 1), 1u128 << (drop - 1));
        m >>= drop;
        if rest > half || rest == half && m & 1 == 1 { m += 1; }
        m <<= drop;
        if m >> 64 != 0 { m >>= 4; e += 4; }
    }
    b.push(char::from_digit((m >> 60) as u32, 16).unwrap() as u8);
    if digits > 0 || f.alt { b.push(b'.'); }
    for i in 0..digits { b.push(if i < 15 { char::from_digit((m >> (56 - i * 4)) as u32 & 15, 16).unwrap() as u8 } else { b'0' }); }
    b.push(b'p');
    b.push(if e < 0 { b'-' } else { b'+' });
    b.extend(e.abs().to_string().bytes());
}
