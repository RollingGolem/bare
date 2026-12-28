use bare::{decimal::*, num::digits, prelude::*};
use core::cmp::Ordering;

pub const LIMIT: usize = 32768;
pub fn spend(left: &mut usize, n: usize) -> Option<()> {
    *left = left.checked_sub(n)?;
    Some(())
}

#[derive(Default, Clone)]
pub struct Num {
    pub neg: bool,
    pub scale: usize,
    d: Limbs,
}

fn length(d: &[u32]) -> usize {
    d.last().map_or(1, |x| DIGITS * (d.len() - 1) + x.ilog10() as usize + 1)
}
fn magnitude(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

// Convert as many base-b digits as fit in one div_small remainder.
fn group(base: usize) -> (usize, u64) {
    let (mut n, mut radix) = (1, base);
    while radix <= u32::MAX as usize / base { radix *= base; n += 1; }
    (n, radix as u64)
}

fn mul_add(d: &mut Limbs, k: u64, mut carry: u64) {
    for x in d.iter_mut() {
        carry += *x as u64 * k;
        *x = (carry % BASE) as u32;
        carry /= BASE;
    }
    while carry != 0 { d.push((carry % BASE) as u32); carry /= BASE; }
}

impl Num {
    fn new(mut d: Limbs, scale: usize, neg: bool) -> Self {
        trim(&mut d);
        Self { neg: neg && !d.is_empty(), scale, d }
    }
    pub fn int(n: usize) -> Self {
        let mut d = vec![];
        mul_add(&mut d, 0, n as u64);
        Self { d, ..Self::default() }
    }
    pub fn zero(&self) -> bool { self.d.is_empty() }
    pub fn len(&self) -> usize { length(&self.d).max(self.scale) }
    pub fn odd(&self) -> bool { self.d.first().is_some_and(|x| x & 1 != 0) }
    pub fn fraction(s: &[u8]) -> Self { Self::new(limbs(s), s.len(), false) }
    pub fn cmp(&self, b: &Self) -> Ordering {
        if self.neg != b.neg { return b.neg.cmp(&self.neg); }
        let cmp = match self.scale.cmp(&b.scale) {
            Ordering::Less => magnitude(&self.clone().at(b.scale).d, &b.d),
            Ordering::Greater => magnitude(&self.d, &b.clone().at(self.scale).d),
            Ordering::Equal => magnitude(&self.d, &b.d),
        };
        if self.neg { cmp.reverse() } else { cmp }
    }
    pub fn small(&self) -> Option<usize> {
        let d = self.d.get(self.scale / DIGITS..).unwrap_or_default();
        let n = d.iter().rev().try_fold(0usize, |a, &b| a.checked_mul(BASE as usize)?.checked_add(b as usize))?;
        Some(n / 10usize.pow((self.scale % DIGITS) as u32))
    }
    pub fn minus(mut self) -> Self { self.neg = !self.neg && !self.zero(); self }

    pub fn read(s: &[u8], base: usize, left: &mut usize) -> Option<Self> {
        if s.len() > LIMIT { return None; }
        let mut parts = s.split(|&c| c == b'.');
        let whole = parts.next()?;
        let whole = &whole[whole.iter().take_while(|&&c| c == b'0').count()..];
        let frac = parts.next().unwrap_or_default();
        if parts.next().is_some() { return None; }
        let scale = frac.len();
        let digit = |c: u8| if c <= b'9' { c - b'0' } else { c - b'A' + 10 };
        if scale == 0 && whole.len() == 1 { return Some(Self::int(digit(whole[0]) as usize)); }
        if base == 10 {
            let d = if scale == 0 && whole.iter().all(u8::is_ascii_digit) { limbs(whole) }
                else { limbs(&whole.iter().chain(frac).map(|&c| c.min(b'9')).collect::<Vec<_>>()) };
            return Some(Self::new(d, scale, false));
        }
        let (chunk, radix) = group(base);
        spend(left, s.len() * s.len() / chunk)?;
        let (mut d, mut acc, mut used) = (vec![], 0, 0);
        for (i, &c) in whole.iter().chain(frac).enumerate() {
            let x = digit(c);
            let x = if whole.len() == 1 && i == 0 { x } else { x.min(base as u8 - 1) };
            acc = acc * base as u64 + x as u64;
            used += 1;
            if used == chunk { mul_add(&mut d, radix, acc); used = 0; acc = 0; }
        }
        if used != 0 { mul_add(&mut d, (base as u64).pow(used as u32), acc); }
        let n = Self::new(d, 0, false);
        if scale == 0 { return (n.len() <= LIMIT).then_some(n); }
        let mut power = Self::int(base.pow((scale % chunk) as u32)).d;
        for _ in 0..scale / chunk { mul_add(&mut power, radix, 0); }
        Some(Self::new(divide(n.at(scale).d, power, false), scale, false))
    }

    // Move the decimal point in the coefficient, truncating toward zero.
    pub fn at(mut self, scale: usize) -> Self {
        let shift = self.scale.abs_diff(scale);
        let (words, digits) = (shift / DIGITS, shift % DIGITS);
        if !self.zero() && scale > self.scale {
            if digits != 0 { mul_add(&mut self.d, 10u64.pow(digits as u32), 0); }
            if words != 0 {
                let len = self.d.len();
                self.d.resize(len + words, 0);
                self.d.copy_within(..len, words);
                self.d[..words].fill(0);
            }
        } else if scale < self.scale {
            self.d.drain(..words.min(self.d.len()));
            if digits != 0 { div_small(&mut self.d, 10u64.pow(digits as u32)); }
            trim(&mut self.d);
            if self.zero() { self.neg = false; }
        }
        self.scale = scale;
        self
    }

    pub fn add(self, other: Self, sub: bool) -> Self {
        let scale = self.scale.max(other.scale);
        let (mut a, mut b) = (self.at(scale), other.at(scale));
        b.neg ^= sub;
        if magnitude(&a.d, &b.d).is_lt() { core::mem::swap(&mut a, &mut b); }
        if accumulate(&mut a.d, &b.d, a.neg != b.neg) { a.d.push(1); }
        trim(&mut a.d);
        if a.zero() { a.neg &= b.neg; }
        a
    }
    pub fn mul(&self, b: &Self, scale: usize) -> Self {
        let full = self.scale + b.scale;
        let keep = full.min(scale.max(self.scale).max(b.scale));
        Self::new(product(&self.d, &b.d), full, self.neg != b.neg).at(keep)
    }
    pub fn div(self, b: Self, scale: usize, rem: bool) -> Option<Self> {
        if b.zero() { return None; }
        let full = self.scale.max(scale + b.scale);
        if rem && self.zero() { return Some(Self { scale: full, ..self }); }
        let neg = self.neg ^ (!rem && b.neg);
        let d = divide(self.at(full).d, b.at(full - scale).d, rem);
        Some(Self::new(d, if rem { full } else { scale }, neg))
    }
    fn pow(self, b: Self, scale: usize, left: &mut usize) -> Option<Self> {
        if b.scale != 0 { return None; }
        let mut e = b.small()?;
        if e == 0 { return Some(Self::int(1)); }
        if e > LIMIT / self.len() { return None; }
        spend(left, (self.len() * e / DIGITS + 1).pow(2))?;
        let full = self.scale * e;
        let keep = full.min(scale.max(self.scale));
        let neg = self.neg && e & 1 != 0 && (e == 1 || !self.zero());
        let (mut x, mut p) = (self.d, vec![1]);
        while e != 0 {
            if e & 1 != 0 { p = product(&p, &x); trim(&mut p); }
            e >>= 1;
            if e != 0 { x = product(&x, &x); trim(&mut x); }
        }
        let n = Self::new(p, full, neg);
        if b.neg { return Self::int(1).div(n, scale, false); }
        let mut n = n.at(keep);
        n.neg = neg; // GNU bc keeps the sign if the final power truncates to zero.
        Some(n)
    }
    pub fn sqrt(self, scale: usize, left: &mut usize) -> Option<Self> {
        if self.neg { return None; }
        if self.zero() { return Some(Self::default()); }
        if self.cmp(&Self::int(1)).is_eq() { return Some(Self::int(1)); }
        let scale = self.scale.max(scale);
        let n = self.at(2 * scale).d;
        let low = (n.len() - 1) & !1;
        let top = n[low] as u64 + n.get(low + 1).copied().unwrap_or(0) as u64 * BASE;
        let root = top.isqrt() as usize;
        if low == 0 { return Some(Self { scale, ..Self::int(root) }); }
        let mut x = Self::int(root + 1).at(low / 2 * DIGITS).d;
        // Integer Newton iteration from above stops at floor(sqrt(n)).
        loop {
            spend(left, n.len() * x.len())?;
            let mut q = divide(n.clone(), x.clone(), false);
            trim(&mut q);
            if magnitude(&q, &x).is_ge() { return Some(Self::new(x, scale, false)); }
            if accumulate(&mut x, &q, false) { x.push(1); }
            div_small(&mut x, 2);
            trim(&mut x);
        }
    }
    pub fn op(self, op: &[u8], b: Self, scale: usize, left: &mut usize) -> Option<Self> {
        let w = (self.len() + b.len()) / DIGITS + 2;
        spend(left, w)?;
        let n = match op {
            b"+" | b"-" => self.add(b, op == b"-"),
            b"*" => { spend(left, self.d.len() * b.d.len())?; self.mul(&b, scale) }
            b"/" | b"%" => {
                spend(left, (w + scale / DIGITS) * (w + 1))?;
                self.div(b, scale, op == b"%")?
            }
            b"^" => self.pow(b, scale, left)?,
            b"&&" if b.zero() => b,
            b"&&" | b"||" => Self::int((!b.zero()) as usize),
            _ => {
                let cmp = self.cmp(&b);
                Self::int(match op {
                    b"<" => cmp.is_lt(), b">" => cmp.is_gt(), b"<=" => cmp.is_le(), b">=" => cmp.is_ge(),
                    b"==" => cmp.is_eq(), b"!=" => cmp.is_ne(), _ => return None,
                } as usize)
            }
        };
        (n.len() <= LIMIT).then_some(n)
    }

    pub fn format(&self, base: usize, left: &mut usize) -> Option<Vec<u8>> {
        if self.zero() { return Some(if self.neg { b"-0".to_vec() } else { b"0".to_vec() }); }
        if base == 10 {
            let mut out = show(&self.d, self.neg);
            if self.scale != 0 {
                let end = out.len();
                let point = end.saturating_sub(self.scale).max(self.neg as usize);
                let gap = self.scale + point + 1 - end;
                out.resize(end + gap, 0);
                out.copy_within(point..end, point + gap);
                out[point] = b'.';
                out[point + 1..point + gap].fill(b'0');
            }
            return Some(out);
        }
        let (chunk, radix) = group(base);
        spend(left, self.len().pow(2) / chunk)?;
        // The fractional part uses the fewest base-b places spanning 10^scale.
        let (mut places, mut power) = (0, vec![1]);
        while length(&power) + 10 <= self.scale {
            mul_add(&mut power, radix, 0);
            places += chunk;
        }
        while length(&power) <= self.scale {
            mul_add(&mut power, base as u64, 0);
            places += 1;
        }
        let mut d = if places == 0 { self.d.clone() } else { Self::new(product(&self.d, &power), self.scale, false).at(0).d };
        let mut parts = vec![];
        while !d.is_empty() {
            let mut rem = div_small(&mut d, radix);
            trim(&mut d);
            for _ in 0..chunk {
                parts.push(rem % base as u32);
                rem /= base as u32;
                if rem == 0 && d.is_empty() { break; }
            }
        }
        parts.resize(places.max(parts.len()), 0);
        let mut out = vec![];
        if self.neg { out.push(b'-'); }
        let width = (base - 1).ilog10() as usize + 1;
        while let Some(x) = parts.pop() {
            if parts.len() + 1 == places { out.push(b'.'); }
            else if base > 16 { out.push(b' '); }
            if base <= 16 { out.push(b"0123456789ABCDEF"[x as usize]); }
            else {
                let mut buf = [0; 20];
                let s = digits(x as u64, &mut buf);
                out.resize(out.len() + width - s.len(), b'0');
                out.extend_from_slice(s);
            }
        }
        Some(out)
    }
}
