use super::*;
use bare::{locale, num::{self, Flags, Kind, Ld}, pattern::{char_count, char_offset}};
use crate::value::{trunc, Value};

#[derive(Clone, Copy)]
pub struct Spec { flags: Flags, width: usize, prec: Option<usize>, conv: u8 }
impl Default for Spec {
    fn default() -> Self { Self { flags: Flags::default(), width: 0, prec: Some(6), conv: b'g' } }
}

const STAR: usize = usize::MAX;

/// Whole numbers bypass OFMT and CONVFMT.
impl Spec {
    pub fn number(self, n: f64, out: &mut Vec<u8>) {
        if n == trunc(n) && n.is_finite() {
            if n.abs() < u64::MAX as f64 {
                if n < 0.0 { out.push(b'-'); }
                decimal(n.abs() as u64, out);
            } else { Self { conv: b'f', prec: Some(0), ..Self::default() }.float(n, out) }
        } else if n.is_finite() { self.float(n, out); }
        else { Self::default().float(n, out); }
    }
    pub fn float(self, n: f64, out: &mut Vec<u8>) {
        if !n.is_finite() {
            let sign = if n.is_sign_negative() { b"-" } else { b"+" };
            let text = match (n.is_nan(), self.conv.is_ascii_uppercase()) {
                (true, true) => b"NAN", (true, false) => b"nan", (false, true) => b"INF", _ => b"inf",
            };
            return self.padded(sign, 0, text, false, out);
        }
        let p = self.prec.unwrap_or(6);
        match self.conv | 32 {
            // On a carry into scientific notation glibc keeps only the decimal point.
            b'g' if self.flags.alt && (2..=15).contains(&p) && n.abs() < POW10[p] as f64 && n.abs() >= POW10[p] as f64 - 0.5 => {
                let conv = if self.conv == b'g' { b'e' } else { b'E' };
                return Spec { conv, prec: Some(0), ..self }.float(n, out);
            }
            b'f' if p <= 15 => if let Some(v) = scaled(n.abs(), p) { return self.fixed(n, v, p, false, out); }
            b'g' if p <= 12 && !self.flags.alt && (0.0001..1e12).contains(&n.abs()) => {
                let n_digits = p.max(1);
                let powers = [0.001,0.01,0.1,1.,10.,100.,1000.,1e4,1e5,1e6,1e7,1e8,1e9,1e10,1e11];
                let exponent = powers.partition_point(|&p| p <= n.abs()) as i32 - 4;
                if exponent < n_digits as i32 {
                    let places = (n_digits as i32 - 1 - exponent) as usize;
                    if let Some(v) = scaled(n.abs(), places) {
                        if v < POW10[n_digits] { return self.fixed(n, v, places, true, out); }
                    }
                }
            }
            _ => (),
        }
        let bits = n.to_bits();
        let e = ((bits >> 52) & 2047) as i32;
        let m = (bits << 12 >> 1) | ((e != 0) as u64) << 63;
        num::format(&Ld { neg: n.is_sign_negative(), kind: Kind::Num, m, e: e.max(1) - 1086 },
            self.flags, self.width, self.prec, self.conv, out);
    }
    fn fixed(self, n: f64, mut value: u64, prec: usize, trim: bool, out: &mut Vec<u8>) {
        let mut digits = [0; 24];
        let mut start = digits.len();
        for _ in 0..prec {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        let mut end = digits.len();
        if trim { while end > start && digits[end - 1] == b'0' { end -= 1; } }
        if end > start || self.flags.alt { start -= 1; digits[start] = b'.'; } else { end = start; }
        loop {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 { break; }
        }
        let f = self.flags;
        let sign: &[u8] = if n.is_sign_negative() { b"-" } else if f.plus { b"+" } else if f.space { b" " } else { b"" };
        self.padded(sign, 0, &digits[start..end], f.zero, out);
    }
    fn padded(self, pre: &[u8], zeros: usize, digits: &[u8], zero: bool, out: &mut Vec<u8>) {
        let pad = self.width.saturating_sub(pre.len() + digits.len() + zeros);
        let left = self.flags.left;
        if !left && !zero { out.resize(out.len() + pad, b' '); }
        out.extend_from_slice(pre);
        out.resize(out.len() + zeros + if zero && !left { pad } else { 0 }, b'0');
        out.extend_from_slice(digits);
        if left { out.resize(out.len() + pad, b' '); }
    }
    fn integer(mut self, n: f64, out: &mut Vec<u8>) {
        if !n.is_finite() { return self.float(n, out); }
        let signed = matches!(self.conv, b'd' | b'i');
        if n.abs() >= u64::MAX as f64 || !signed && n < i64::MIN as f64 {
            self.flags.alt &= !signed && self.conv != b'u';
            self.flags.zero &= self.prec.is_none();
            let spec = if signed { Spec { conv: b'f', prec: Some(0), ..self } } else { Spec { conv: b'g', ..self } };
            return spec.float(trunc(n), out);
        }
        let f = self.flags;
        let neg = n <= -1.0;
        let mut val = n.abs() as u64;
        if neg && !signed { val = val.wrapping_neg(); }
        if self.width == 0 && self.prec.is_none() && signed && !f.plus && !f.space {
            if neg { out.push(b'-'); }
            return decimal(val, out);
        }
        let radix = match self.conv { b'x' | b'X' => 16, b'o' => 8, _ => 10 };
        let digits = if self.conv == b'X' { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
        let mut buf = [0; 24];
        let mut i = buf.len();
        if n != 0.0 || self.prec != Some(0) {
            loop {
                i -= 1;
                buf[i] = digits[(val % radix) as usize];
                val /= radix;
                if val == 0 { break; }
            }
        }
        let len = buf.len() - i;
        let zeros = self.prec.unwrap_or(0).saturating_sub(len);
        let pre: &[u8] = if signed {
            if neg { b"-" } else if f.plus { b"+" } else if f.space { b" " } else { b"" }
        } else if f.alt && (buf.get(i) != Some(&b'0') || n != 0. && radix == 16) {
            if radix == 8 && zeros == 0 { b"0" } else if radix == 16 && len > 0 { if self.conv == b'X' { b"0X" } else { b"0x" } } else { b"" }
        } else { b"" };
        self.padded(pre, zeros, &buf[i..], f.zero && self.prec.is_none(), out);
    }
    fn write(self, v: &Value, conv: Spec, utf8: bool, out: &mut Vec<u8>) {
        match self.conv {
            b's' if self.width == 0 && self.prec.is_none() => v.write(conv, out),
            b's' | b'c' => {
                if self.conv == b'c' {
                    if let Some(x) = v.numeric() {
                        let mut c = [0; 6];
                        let n = if x >= u64::MAX as f64 { 0 } else if x < 0. { x as i64 as u32 } else { x as u64 as u32 };
                        return self.padded(b"", 0, character(n, utf8, &mut c), false, out);
                    }
                }
                let text = v.bytes(conv);
                let s = if self.conv == b'c' {
                    if text.is_empty() { &[0][..] } else { &text[..locale::decode(&text, 0, utf8).1] }
                } else if let Some(k) = self.prec { &text[..char_offset(&text, k, utf8)] } else { &text };
                let pad = if self.width == 0 { 0 } else { self.width.saturating_sub(char_count(s, utf8)) };
                if !self.flags.left { out.resize(out.len() + pad, b' '); }
                out.extend_from_slice(s);
                if self.flags.left { out.resize(out.len() + pad, b' '); }
            }
            b'd' | b'i' | b'o' | b'u' | b'x' | b'X' => self.integer(v.num(), out),
            _ => self.float(v.num(), out),
        }
    }
    pub fn conversion(s: &[u8]) -> Option<Self> {
        let mut i = 1;
        let f = Self::parse(s, &mut i)?;
        (f.width != STAR && f.prec != Some(STAR) && i == s.len() && s.first() == Some(&b'%') && b"egfEGF".contains(&f.conv)).then_some(f)
    }
    fn parse(s: &[u8], i: &mut usize) -> Option<Self> {
        let mut flags = Flags::default();
        loop {
            match s.get(*i)? {
                b'-' => flags.left = true, b'0' => flags.zero = true, b'+' => flags.plus = true,
                b' ' => flags.space = true, b'#' => flags.alt = true, _ => break,
            }
            *i += 1;
        }
        let digits = |i: &mut usize| {
            if s.get(*i) == Some(&b'*') { *i += 1; return Some(STAR); }
            let mut n = 0;
            while let Some(&c @ b'0'..=b'9') = s.get(*i) {
                n = n * 10 + (c - b'0') as usize;
                if n > 65536 { return None; }
                *i += 1;
            }
            Some(n)
        };
        let width = digits(i)?;
        let prec = if s.get(*i) == Some(&b'.') { *i += 1; Some(digits(i)?) } else { None };
        let conv = *s.get(*i)?;
        if !b"scdiuoxXegfEGF".contains(&conv) { return None; }
        *i += 1;
        Some(Self { flags, width, prec, conv })
    }
}

// glibc's %c also encodes 31-bit values above the Unicode range.
fn character(mut n: u32, utf8: bool, buf: &mut [u8; 6]) -> &[u8] {
    if !utf8 || n < 128 || (0xd800..=0xdfff).contains(&n) || n > 0x7fffffff {
        buf[0] = n as u8;
        return &buf[..1];
    }
    let len = match n { ..=0x7ff => 2, 0x800..=0xffff => 3, 0x10000..=0x1fffff => 4, 0x200000..=0x3ffffff => 5, _ => 6 };
    for b in buf[1..len].iter_mut().rev() { *b = 0x80 | (n as u8 & 63); n >>= 6; }
    buf[0] = (0xff << (8 - len)) | n as u8;
    &buf[..len]
}

const POW10: [u64; 16] = [1,10,100,1000,10000,100000,1000000,10000000,100000000,1000000000,
    10000000000,100000000000,1000000000000,10000000000000,100000000000000,1000000000000000];
// Scale the IEEE significand exactly, then round once to an even last digit.
fn scaled(n: f64, places: usize) -> Option<u64> {
    let bits = n.to_bits();
    let shift = 1075 - (bits >> 52) as i32 - places as i32;
    if shift > 96 { return Some(0); }
    if shift <= 0 { return None; }
    let sig = (bits & ((1 << 52) - 1)) | 1 << 52;
    let wide = sig as u128 * (POW10[places] >> places) as u128;
    let floor = wide >> shift;
    let half = 1u128 << (shift - 1);
    let tail = wide & ((half << 1) - 1);
    u64::try_from(floor + (tail > half || tail == half && floor & 1 == 1) as u128).ok()
}

pub fn digits(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    while n >= 10 { i -= 1; buf[i] = b'0' + (n % 10) as u8; n /= 10; }
    i -= 1;
    buf[i] = b'0' + n as u8;
    &buf[i..]
}
pub fn decimal(n: u64, out: &mut Vec<u8>) { out.extend_from_slice(digits(n, &mut [0; 20])); }

pub struct Format { text: Vec<u8>, parts: Vec<(usize, Spec)> }
impl Format {
    pub fn parse(s: &[u8], argc: usize) -> Option<Self> {
        let mut f = Format { text: vec![], parts: vec![] };
        let mut i = 0;
        while i < s.len() {
            let c = s[i]; i += 1;
            if c != b'%' { f.text.push(c); }
            else if s.get(i) == Some(&b'%') { i += 1; f.text.push(c); }
            else { f.parts.push((f.text.len(), Spec::parse(s, &mut i)?)); }
        }
        let used: usize = f.parts.iter().map(|(_, s)| 1 + (s.width == STAR) as usize + (s.prec == Some(STAR)) as usize).sum();
        (used <= argc).then_some(f)
    }
    pub fn write(&self, args: &[Value], conv: Spec, utf8: bool, out: &mut Vec<u8>) {
        let mut at = 0;
        let mut args = args.iter();
        for &(i, mut spec) in &self.parts {
            out.extend_from_slice(&self.text[at..i]);
            if spec.width == STAR {
                let w = args.next().unwrap().num() as i32;
                spec.flags.left |= w < 0;
                spec.width = w.unsigned_abs() as usize;
            }
            if spec.prec == Some(STAR) {
                spec.prec = usize::try_from(args.next().unwrap().num() as i32).ok();
            }
            spec.write(args.next().unwrap(), conv, utf8, out);
            at = i;
        }
        out.extend_from_slice(&self.text[at..]);
    }
}
