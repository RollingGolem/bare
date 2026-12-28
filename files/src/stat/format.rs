use crate::*;
use bare::sys::Timespec;

#[derive(Clone, Copy, Default)]
pub struct Field {
    pub code: u8, pub part: u8, pub extra_s: bool,
    width: usize, prec: Option<usize>, left: bool, zeros: bool, alt: bool, group: bool, sign: u8,
}
pub enum Part<'a> { Text(usize), Escape(u8), Invalid(&'a [u8]), Field(Field) }

fn digits(s: &[u8], i: &mut usize) -> usize {
    let mut n = 0;
    while let Some(c @ b'0'..=b'9') = s.get(*i) { n = (n * 10 + (c - b'0') as usize).min(1 << 24); *i += 1; }
    n
}
fn escape(s: &[u8], i: &mut usize) -> Result<u8, u8> {
    let Some(&c) = s.get(*i) else { return Err(0); };
    *i += 1;
    Ok(match c {
        b'a' => 7, b'b' => 8, b'e' => 27, b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9, b'v' => 11, b'\\' | b'"' => c,
        b'0'..=b'7' | b'x' => {
            let hex = c == b'x';
            let mut v = if hex { 0 } else { c - b'0' };
            let start = *i;
            while *i < s.len() && *i < start + 2 {
                let base = if hex { 16 } else { 8 };
                let Some(d) = (s[*i] as char).to_digit(base) else { break };
                v = v.wrapping_mul(base as u8) + d as u8;
                *i += 1;
            }
            if hex && *i == start { return Err(c); }
            v
        }
        _ => return Err(c),
    })
}

/// Compile once, asking statx for just the attributes used by the format.
pub fn parse(s: &[u8], printf: bool, fs: bool) -> Option<(Vec<Part<'_>>, Vec<u8>, usize)> {
    let (mut i, mut parts, mut mask) = (0, vec![], 0);
    let mut text = Vec::with_capacity(s.len() + 1);
    let mut end = 0;
    let mut literal = |parts: &mut Vec<_>, n| { if n != end { parts.push(Part::Text(n)); end = n; } };
    while i < s.len() {
        let start = i;
        let c = s[i];
        i += 1;
        if printf && c == b'\\' {
            match escape(s, &mut i) {
                Ok(c) => text.push(c),
                Err(c) => { literal(&mut parts, text.len()); parts.push(Part::Escape(c)); }
            }
            continue;
        }
        if c != b'%' { text.push(c); continue; }
        if i == s.len() || s[i] == b'%' { i += (i < s.len()) as usize; text.push(b'%'); continue; }
        literal(&mut parts, text.len());
        let mut f = Field::default();
        let mut extra = 0;
        while let Some(&c) = s.get(i) {
            match c {
                b'-' => f.left = true, b'+' => f.sign = b'+', b' ' => if f.sign == 0 { f.sign = b' '; },
                b'0' => f.zeros = true, b'#' => f.alt = true, b'I' => (),
                b'\'' => f.group = date::category(b"LC_NUMERIC").starts_with(b"en_"),
                _ => break,
            }
            extra += (c != b'-') as usize;
            i += 1;
        }
        f.width = digits(s, &mut i);
        let mut dot = false;
        if s.get(i) == Some(&b'.') {
            i += 1;
            let begin = i;
            f.prec = Some(digits(s, &mut i));
            dot = i == begin;
        }
        if f.width > 1 << 20 || f.prec.unwrap_or(0) > 1 << 20 { return None; }
        if !fs && matches!(s.get(i), Some(b'H' | b'L')) && matches!(s.get(i + 1), Some(b'd' | b'r')) {
            f.part = s[i]; i += 1;
        }
        f.code = s.get(i).copied().unwrap_or(0);
        if matches!(f.code, 0 | b'%') {
            i += (f.code != 0) as usize;
            parts.push(Part::Invalid(&s[start..i])); break;
        }
        i += 1;
        if dot && matches!(f.code, b'W' | b'X' | b'Y' | b'Z') { f.prec = Some(9); }
        f.extra_s = extra == 1;
        mask |= match f.code {
            b'a' | b'N' | b't' | b'T' | b'r' | b'R' => 2, b'A' | b'f' => 3, b'F' => 0x201,
            b'h' => 4, b'u' | b'U' => 8, b'g' | b'G' => 16,
            b'x' | b'X' => 32, b'y' | b'Y' => 64, b'z' | b'Z' => 128, b'i' => 256, b's' => 512, b'b' => 1024,
            b'w' | b'W' => 2048, b'm' => 0x1102, _ => 0,
        };
        parts.push(Part::Field(f));
    }
    if !printf { text.push(b'\n'); }
    literal(&mut parts, text.len());
    Some((parts, text, mask))
}

impl Field {
    pub fn text(self, out: &mut Vec<u8>, s: &[u8]) {
        let n = self.prec.unwrap_or(s.len()).min(s.len());
        let pad = self.width.saturating_sub(n);
        if !self.left { out.resize(out.len() + pad, b' '); }
        out.extend_from_slice(&s[..n]);
        if self.left { out.resize(out.len() + pad, b' '); }
    }
    pub fn unsigned(self, out: &mut Vec<u8>, n: u64, base: u8) { self.number(out, n, base, 0, None); }
    pub fn signed(self, out: &mut Vec<u8>, n: i64) { self.number(out, n.unsigned_abs(), 10, if n < 0 { b'-' } else { self.sign }, None); }
    pub fn seconds(self, out: &mut Vec<u8>, t: Timespec) { self.number(out, t.sec.unsigned_abs(), 10, 0, Some(t)); }
    fn number(self, out: &mut Vec<u8>, mut n: u64, base: u8, mut sign: u8, time: Option<Timespec>) {
        let prec = self.prec.unwrap_or(0);
        let mut frac = 0;
        let mut after = 0;
        if let Some(t) = time {
            sign = if t.sec < 0 { b'-' } else { self.sign };
            if prec > 0 {
                after = prec + 1;
                let ns = if t.sec < 0 && t.nsec != 0 { 1_000_000_000 - t.nsec } else { t.nsec };
                frac = ns / 10i64.pow(9u32.saturating_sub(prec as u32));
                if t.sec < 0 && frac != 0 { n -= 1; }
            }
        }
        let hex = self.alt && base == 16 && n != 0;
        let mut buf = [0u8; 28];
        let mut k = buf.len();
        if n != 0 || self.prec != Some(0) || time.is_some() {
            loop {
                k -= 1; buf[k] = b"0123456789abcdef"[(n % base as u64) as usize]; n /= base as u64;
                if n == 0 { break; }
                if base == 10 && self.group && (buf.len() - k) % 4 == 3 { k -= 1; buf[k] = b','; }
            }
        }
        let s = &buf[k..];
        let digits = if self.group && base == 10 { s.len() - s.len() / 4 } else { s.len() };
        let mut leading = if time.is_some() { 0 } else { prec.saturating_sub(digits) };
        if base == 8 && self.alt && s.first() != Some(&b'0') { leading = leading.max(1); }
        let pad = self.width.saturating_sub(leading + s.len() + after + (sign != 0) as usize + hex as usize * 2);
        let zero = !self.left && self.zeros && (time.is_some() || self.prec.is_none());
        if !self.left && !zero { out.resize(out.len() + pad, b' '); }
        if sign != 0 { out.push(sign); }
        if hex { out.extend(b"0x"); }
        out.resize(out.len() + leading + if zero { pad } else { 0 }, b'0');
        out.extend_from_slice(s);
        if after > 0 {
            out.push(b'.');
            let i = out.len();
            out.resize(i + prec, b'0');
            for d in out[i..i + prec.min(9)].iter_mut().rev() { *d += (frac % 10) as u8; frac /= 10; }
            // A too-narrow field can give GNU's fractional part a negative printf width.
            let w = self.width.saturating_sub(s.len() + (sign != 0) as usize + 1);
            if w != 0 { out.resize(out.len() + (2 * prec.min(9)).saturating_sub(w + prec), b' '); }
        }
        if self.left { out.resize(out.len() + pad, b' '); }
    }
}
