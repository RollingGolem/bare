// The parts of printf shared with seq and numfmt.
use super::*;
use bare::num::{self, Flags, Kind, Ld};

pub(super) fn grouping() -> bool {
    [b"LC_ALL" as &[u8], b"LC_NUMERIC", b"LANG"].iter().find_map(|k| rt::getenv(k).filter(|v| !v.is_empty()))
        .is_some_and(|name| name.starts_with(b"en_US"))
}

pub(super) fn decimal(s: &[u8], i: &mut usize) -> usize {
    let mut v = 0usize;
    while let Some(c @ b'0'..=b'9') = s.get(*i) {
        v = v.saturating_mul(10).saturating_add((c - b'0') as usize);
        *i += 1;
    }
    v
}

pub(super) fn fill(out: &mut Out, mut count: usize, c: u8) {
    while count != 0 {
        let n = count.min(128 << 10);
        out.buf.resize(out.buf.len() + n, c);
        if out.buf.len() >= 128 << 10 { out.flush(); }
        count -= n;
    }
}

pub(super) fn grouped(out: &mut Vec<u8>, d: &[u8]) {
    for (i, &c) in d.iter().enumerate() {
        if i != 0 && (d.len() - i) % 3 == 0 { out.push(b','); }
        out.push(c);
    }
}

#[derive(Default)]
pub(super) struct Format {
    pub f: Flags, pub group: bool, pub local: bool, pub width: usize, pub prec: Option<usize>, pub conv: u8,
}
impl Format {
    pub fn flags(s: &[u8], i: &mut usize, printf: bool) -> Self {
        let mut fmt = Self::default();
        while let Some(&c) = s.get(*i) {
            match c {
                b'-' => fmt.f.left = true, b'+' => fmt.f.plus = true, b' ' => fmt.f.space = true,
                b'#' => fmt.f.alt = true, b'0' => fmt.f.zero = true, b'\'' => fmt.group = true,
                b'I' if printf => fmt.local = true,
                _ => break,
            }
            *i += 1;
        }
        fmt
    }
    fn padded(&self, out: &mut Out, pre: &[u8], body: &[u8], zeros: usize, tail: usize, pad_zero: bool) {
        let split = if self.group { body.iter().take_while(|c| c.is_ascii_digit()).count() } else { 0 };
        let n = self.width.saturating_sub(pre.len() + body.len() + zeros + tail + split.saturating_sub(1) / 3);
        let z = self.f.zero && pad_zero && !self.f.left;
        if !z && !self.f.left { fill(out, n, b' '); }
        out.buf.extend_from_slice(pre);
        fill(out, zeros + if z { n } else { 0 }, b'0');
        grouped(&mut out.buf, &body[..split]);
        let end = if tail > 0 { body.iter().rposition(|c| b"eEpP".contains(c)).unwrap_or(body.len()) } else { body.len() };
        out.put(&body[split..end]);
        fill(out, tail, b'0');
        out.buf.extend_from_slice(&body[end..]);
        if self.f.left { fill(out, n, b' '); }
    }
    pub fn integer(&self, out: &mut Out, mut n: u64) {
        let signed = matches!(self.conv, b'd' | b'i');
        let neg = signed && (n as i64) < 0;
        if neg { n = n.wrapping_neg(); }
        let mut b = [0; 22];
        let mut i = b.len();
        let hex = self.conv | 32 == b'x';
        let oct = self.conv == b'o';
        let prefix = hex && self.f.alt && n != 0;
        if n != 0 || self.prec != Some(0) {
            loop {
                i -= 1;
                b[i] = if hex {
                    let d = (n & 15) as u8;
                    n >>= 4;
                    if d < 10 { b'0' + d } else { self.conv - (b'x' - b'a') + d - 10 }
                } else if oct {
                    let d = (n & 7) as u8;
                    n >>= 3;
                    b'0' + d
                } else {
                    let d = (n % 10) as u8;
                    n /= 10;
                    b'0' + d
                };
                if n == 0 { break; }
            }
        }
        let d = &b[i..];
        let mut zeros = self.prec.unwrap_or(0).saturating_sub(d.len());
        if oct && self.f.alt && d.first() != Some(&b'0') { zeros = zeros.max(1); }
        let pre: &[u8] = if neg { b"-" } else if signed && self.f.plus { b"+" } else if signed && self.f.space { b" " }
            else if prefix && self.conv == b'x' { b"0x" } else if prefix { b"0X" } else { b"" };
        self.padded(out, pre, d, zeros, 0, self.prec.is_none());
    }
    // Avoid expanding the whole decimal when the requested digits fit in u64.
    fn compact<'a>(&self, v: &Ld, b: &'a mut [u8; 40]) -> Option<&'a [u8]> {
        let c = self.conv | 32;
        let p = self.prec.unwrap_or(6);
        if c == b'f' && (p != 0 || !self.f.alt) { return Some(fixed(scaled(v, p)?, p, b)); }
        if self.f.alt || !matches!(c, b'e' | b'g') || p > 18 || v.e > 0 { return None; }
        let digits = if c == b'e' { p + 1 } else { p.max(1) };
        let k = -v.e as u32;
        let exp = if v.m == 0 { 0 }
            else if k < 64 { (v.m >> k).ilog10() as i32 }
            else {
                let fraction = (v.m as u128 * 1_000_000_000_000_000_000).checked_shr(k)? as u64;
                fraction.checked_ilog10()? as i32 - 18
            };
        let places = digits as i32 - 1 - exp;
        let mut n = scaled(v, places as usize)?;
        if n == 10u64.pow(digits as u32) { return None; } // carry to a new exponent
        let sci = c == b'e' || exp < -4 || exp >= digits as i32;
        let mut places = if sci { digits - 1 } else { places as usize };
        if c == b'g' { while places > 0 && n % 10 == 0 { n /= 10; places -= 1; } }
        if !sci { return Some(fixed(n, places, b)); }
        let e = exp.unsigned_abs() as u8;
        let n = fixed(n, places, &mut b[..36]).len();
        b[36..].copy_from_slice(&[if self.conv < b'a' { b'E' } else { b'e' }, if exp < 0 { b'-' } else { b'+' }, b'0' + e / 10, b'0' + e % 10]);
        Some(&b[36 - n..])
    }
    pub fn float(&self, out: &mut Out, n: &Ld) {
        // Even the smallest x87 subnormal ends within 16445 decimal places.
        let prec = self.prec.map(|p| p.min(17000));
        let no_digits = self.local && !locale::cur(0).utf8 && n.kind == Kind::Num;
        if !no_digits && n.kind == Kind::Num {
            if let Some(body) = self.compact(n, &mut [0; 40]) {
                let sign: &[u8] = if n.neg { b"-" } else if self.f.plus { b"+" } else if self.f.space { b" " } else { b"" };
                self.padded(out, sign, body, 0, 0, true);
                return;
            }
        }
        if !no_digits && !self.group && self.width <= 128 << 10 && self.prec == prec {
            num::format(n, self.f, self.width, prec, self.conv, &mut out.buf);
            if out.buf.len() >= 128 << 10 { out.flush(); }
            return;
        }
        let mut s = vec![];
        num::format(n, self.f, 0, prec, self.conv, &mut s);
        let finite = n.kind == Kind::Num;
        let pre = matches!(s.first(), Some(b'-' | b' ' | b'+')) as usize + 2 * (finite && self.conv | 32 == b'a') as usize;
        let tail = if finite && (self.conv | 32 != b'g' || self.f.alt) { self.prec.unwrap_or(0).saturating_sub(17000) } else { 0 };
        // In glibc's C locale, %I on a float counts digits for padding but emits none.
        if no_digits {
            let group = if self.group { s[pre..].iter().take_while(|c| c.is_ascii_digit()).count().saturating_sub(1) / 3 } else { 0 };
            let pad = self.width.saturating_sub(s.len() + tail + group);
            if !self.f.zero && !self.f.left { fill(out, pad, b' '); }
            s.retain(|c| !c.is_ascii_digit());
            out.put(&s[..pre]);
            fill(out, group, b',');
            out.put(&s[pre..]);
            if self.f.left { fill(out, pad, b' '); }
        } else { self.padded(out, &s[..pre], &s[pre..], 0, tail, finite); }
    }
}

// The shortest fixed-point representation of n / 10^p with exactly p places.
pub(super) fn fixed(mut n: u64, p: usize, b: &mut [u8]) -> &[u8] {
    let mut i = b.len();
    loop {
        if p != 0 && b.len() - i == p { i -= 1; b[i] = b'.'; }
        i -= 1;
        b[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 && b.len() - i > p { break; }
    }
    &b[i..]
}

pub(super) fn scaled(v: &Ld, p: usize) -> Option<u64> {
    if p > 18 || v.e > 0 { return None; }
    let n = v.m as u128 * 10u64.pow(p as u32) as u128;
    if v.e == 0 { return n.try_into().ok(); }
    let k = -v.e as u32;
    if k >= 128 { return Some(0); }
    let mut x = n >> k;
    let rem = n & ((1 << k) - 1);
    let half = 1 << (k - 1);
    if rem > half || rem == half && x & 1 != 0 { x += 1; }
    x.try_into().ok()
}
