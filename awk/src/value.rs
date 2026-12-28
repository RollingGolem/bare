// A record and the fields cut from it share the input buffer.
use super::*;
use alloc::{borrow::Cow, rc::Rc};
use core::cmp::Ordering;
use crate::output::Spec;

#[derive(Clone)]
pub struct Text { pub buf: Rc<Vec<u8>>, pub start: usize, pub end: usize }
impl Text {
    pub fn new(s: Vec<u8>) -> Self { Text { start: 0, end: s.len(), buf: Rc::new(s) } }
    pub fn part(&self, start: usize, end: usize) -> Self { Text { buf: self.buf.clone(), start: self.start + start, end: self.start + end } }
}
impl core::ops::Deref for Text {
    type Target = [u8];
    fn deref(&self) -> &[u8] { &self.buf[self.start..self.end] }
}

#[derive(Clone, Default)]
pub enum Value {
    #[default] Unset, Fresh, Null, Missing, Alias(Id), Member(Rc<(Id, Value)>),
    Num(f64), Str(Text), Input(Text), Short([u8; 22], u8, bool),
}
use Value::*;
impl Value {
    pub fn string(s: Vec<u8>) -> Self { Str(Text::new(s)) }
    pub fn literal(s: &[u8]) -> Self { Self::copy(s, false) }
    pub fn input(s: &[u8]) -> Self { Self::copy(s, true) }
    // Most saved fields and keys fit in the space of a Text.
    fn copy(s: &[u8], input: bool) -> Self {
        let mut bytes = [0; 22];
        if s.len() > bytes.len() {
            let t = Text::new(s.to_vec());
            return if input { Input(t) } else { Str(t) };
        }
        bytes[..s.len()].copy_from_slice(s);
        Short(bytes, s.len() as u8, input)
    }
    pub fn int(n: usize) -> Self { Num(n as f64) }
    pub fn yes(t: bool) -> Self { Num(t as u8 as f64) }
    pub fn saved(self) -> Self {
        match self {
            Input(s) if s.buf.capacity() > s.len() * 4 + 1024 => Self::input(&s),
            Str(s) if s.buf.capacity() > s.len() * 4 + 1024 => Self::literal(&s),
            v => v,
        }
    }
    pub fn raw(&self) -> &[u8] { match self { Str(s) | Input(s) => s, Short(s, n, _) => &s[..*n as usize], _ => b"" } }
    pub fn bytes(&self, format: Spec) -> Cow<'_, [u8]> {
        if let Num(n) = self {
            let mut b = Vec::new();
            format.number(*n, &mut b);
            Cow::Owned(b)
        } else { Cow::Borrowed(self.raw()) }
    }
    pub fn into_bytes(self, fmt: Spec) -> Vec<u8> {
        match self {
            Str(s) if s.start == 0 && s.end == s.buf.len() => Rc::unwrap_or_clone(s.buf),
            _ => self.bytes(fmt).into_owned(),
        }
    }
    pub fn write(&self, format: Spec, b: &mut Vec<u8>) {
        if let Num(n) = self { format.number(*n, b); } else { b.extend_from_slice(self.raw()); }
    }
    pub fn num(&self) -> f64 {
        match self { Num(n) => *n, Str(_) | Input(_) | Short(..) => number(self.raw()).0, _ => 0.0 }
    }
    pub fn numeric(&self) -> Option<f64> {
        match self {
            Num(n) => Some(*n), Null | Unset | Fresh => Some(0.0),
            Input(_) | Short(_, _, true) => { let (n, all) = number(self.raw()); all.then_some(n) }
            _ => None,
        }
    }
    pub fn truth(&self) -> bool { self.numeric().map_or_else(|| !self.raw().is_empty(), |x| x != 0.0) }
    pub fn compare(&self, other: &Self, fmt: Spec, icase: bool, utf8: bool) -> Option<Ordering> {
        if !matches!(other, Str(_) | Short(_, _, false) | Missing) {
            if let Some(a) = self.numeric() { if let Some(b) = other.numeric() { return a.partial_cmp(&b); } }
        }
        let (x, y) = (self.bytes(fmt), other.bytes(fmt));
        Some(if icase { caseless(&x, &y, utf8) } else { x.cmp(&y) })
    }
    pub fn kind(&self) -> B {
        match self {
            Unset | Fresh | Alias(_) | Member(_) => b"untyped", Null | Missing => b"unassigned", Num(_) => b"number",
            Input(_) | Short(_, _, true) if number(self.raw()).1 => b"strnum", _ => b"string",
        }
    }
}

fn caseless(a: &[u8], b: &[u8], utf8: bool) -> Ordering {
    let n = a.len().min(b.len());
    let next = |s: &[u8], i: &mut usize| {
        let (c, w) = bare::locale::decode(&s[..n], *i, utf8);
        *i += w;
        if !utf8 || c < 128 { (c as u8).to_ascii_lowercase() as i32 }
        else if w == 1 { -1 } else { bare::locale::lower(c) as i32 }
    };
    let (mut i, mut j) = (0, 0);
    while i < n && j < n {
        let order = next(a, &mut i).cmp(&next(b, &mut j));
        if order != Ordering::Equal { return order; }
    }
    a.len().cmp(&b.len())
}

fn space(c: u8) -> bool { c == b' ' || (9..=13).contains(&c) }
/// Numeric prefix and whether it spans the input (the strnum attribute).
pub fn number(mut s: &[u8]) -> (f64, bool) {
    while !s.is_empty() && space(s[0]) { s = &s[1..]; }
    let sign = matches!(s.first(), Some(b'+' | b'-'));
    let neg = s.first() == Some(&b'-');
    let mut i = sign as usize;
    let mut n = 0u64;
    while let Some(&c @ b'0'..=b'9') = s.get(i) { n = n.wrapping_mul(10).wrapping_add((c - b'0') as u64); i += 1; }
    if i == sign as usize && s.get(i) != Some(&b'.') {
        if sign && s.len() >= 4 && s[4..].iter().all(|&c| space(c)) {
            let x = if s[1..4].eq_ignore_ascii_case(b"inf") { f64::INFINITY }
                else if s[1..4].eq_ignore_ascii_case(b"nan") { f64::NAN } else { return (0.0, false) };
            return (if neg { -x } else { x }, true);
        }
        return (0.0, false);
    }
    let end = i;
    if s.get(i) == Some(&b'.') {
        i += 1;
        while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
        if i == sign as usize + 1 { return (0.0, false); }
    }
    if matches!(s.get(i), Some(b'e' | b'E')) {
        let k = i + 1 + matches!(s.get(i + 1), Some(b'+' | b'-')) as usize;
        if s.get(k).is_some_and(u8::is_ascii_digit) {
            i = k + 1;
            while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
        }
    }
    let v = if i == end && i <= 19 {
        if neg { -(n as f64) } else { n as f64 }
    } else { core::str::from_utf8(&s[..i]).unwrap().parse().unwrap_or(0.0) };
    (v, s[i..].iter().all(|&c| space(c)))
}

pub fn nondecimal(s: &[u8]) -> f64 {
    if s.len() > 1 && s[0] == b'0' {
        let hex = s[1].eq_ignore_ascii_case(&b'x');
        let mut n = 0.0;
        for &c in &s[1 + hex as usize..] {
            if !hex && matches!(c, b'8' | b'9' | b'.' | b'e' | b'E') { return number(s).0; }
            let radix = if hex { 16 } else { 8 };
            let Some(d) = (c as char).to_digit(radix) else { break };
            n = n * radix as f64 + d as f64;
        }
        return n;
    }
    number(s).0
}

pub fn trunc(n: f64) -> f64 {
    if n.abs() < (1u64 << 52) as f64 { (n as i64 as f64).copysign(n) } else { n }
}
pub fn signed(n: f64) -> i64 {
    if n.is_nan() || n >= (1u64 << 63) as f64 { i64::MIN } else { n as i64 }
}
pub fn sqrt(n: f64) -> f64 {
    unsafe { let x; core::arch::asm!("sqrtsd {x}, {n}", x = out(xmm_reg) x, n = in(xmm_reg) n, options(pure, nomem, nostack)); x }
}
pub fn ln(n: f64) -> f64 {
    let mut x = n;
    unsafe { core::arch::asm!("fldln2", "fld qword ptr [{x}]", "fyl2x", "fstp qword ptr [{x}]", x = in(reg) &mut x, options(nostack)); }
    x
}
pub fn rem(n: f64, d: f64) -> f64 {
    if n.abs() < 9007199254740992. && d.abs() < 9007199254740992. && n == trunc(n) && d == trunc(d) {
        return ((n as i64 % d as i64) as f64).copysign(n);
    }
    let mut x = n;
    unsafe {
        core::arch::asm!("fld qword ptr [{d}]", "fld qword ptr [{x}]", "2: fprem", "fnstsw ax", "test ah,4", "jnz 2b",
            "fstp qword ptr [{x}]", "fstp st(0)", x = in(reg) &mut x, d = in(reg) &d, out("ax") _, options(nostack));
    }
    x
}

pub fn hex_float(s: &[u8]) -> f64 {
    let (v, _) = bare::num::parse(s);
    if v.kind == bare::num::Kind::Inf || v.e > 960 { return f64::INFINITY; }
    if v.m == 0 || v.e < -1138 { return 0.; }
    let wide = [v.m, (v.e + 63 + 16383) as u64];
    let mut n = 0.;
    unsafe { core::arch::asm!("fld tbyte ptr [{v}]", "fstp qword ptr [{n}]", v = in(reg) &wide, n = in(reg) &mut n, options(nostack)); }
    n
}

pub fn case(s: &[u8], upper: bool, utf8: bool) -> Vec<u8> {
    use bare::locale;
    if !utf8 || s.is_ascii() { return if upper { s.to_ascii_uppercase() } else { s.to_ascii_lowercase() }; }
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let (ch, n) = locale::decode(s, i, true);
        if n == 1 && ch > 127 { locale::push_utf8(&mut out, 0xfffd); }
        else { locale::push_utf8(&mut out, if upper { locale::upper(ch) } else { locale::lower(ch) }); }
        i += n;
    }
    out
}
