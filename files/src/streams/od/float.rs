// The first %g precision whose nearest decimal rounds back to the input.
use bare::prelude::*;
use core::cmp::Ordering::{self, Equal, Greater, Less};

/// m * 2^e, with m's high bit set.
#[derive(Clone, Copy)]
struct Power { m: u128, e: i32 }
impl Power {
    const fn times(self, rhs: Power) -> Power {
        let mask = u64::MAX as u128;
        let (a, b) = (self.m >> 64, self.m & mask);
        let (c, d) = (rhs.m >> 64, rhs.m & mask);
        let (x, y) = (a * d, b * c);
        let high = a * c + (x >> 64) + (y >> 64) + (((x & mask) + (y & mask) + (b * d >> 64)) >> 64);
        let shift = high.leading_zeros();
        Power { m: high << shift, e: self.e + rhs.e + 128 - shift as i32 }
    }
    const fn squares(mut p: Power) -> [Power; 13] {
        let mut a = [p; 13];
        let mut i = 1;
        while i < a.len() { p = p.times(p); a[i] = p; i += 1; }
        a
    }
    fn ten(q: i32) -> Power {
        const POS: [Power; 13] = Power::squares(Power { m: 10 << 124, e: -124 });
        const NEG: [Power; 13] = Power::squares(Power { m: u128::MAX / 5 * 4, e: -131 });
        let powers = if q < 0 { &NEG } else { &POS };
        let mut k = q.unsigned_abs();
        let mut p = Power { m: 1 << 127, e: -127 };
        while k != 0 { p = p.times(powers[k.trailing_zeros() as usize]); k &= k - 1; }
        p
    }
}

/// Compare m * 2^e * 10^q to n exactly at a rounding boundary.
#[cold]
fn exact(m: u128, e: i32, q: i32, n: u128) -> Ordering {
    fn integer(n: u128, five: i32, two: i32) -> Vec<u64> {
        let shift = two.max(0) as usize;
        let mut a = vec![0; shift / 64];
        let start = a.len();
        a.push(n as u64);
        if n >> 64 != 0 { a.push((n >> 64) as u64); }
        let mut multiply = |k: u64| {
            let mut carry = 0u128;
            for x in &mut a[start..] { carry += *x as u128 * k as u128; *x = carry as u64; carry >>= 64; }
            if carry != 0 { a.push(carry as u64); }
        };
        if shift % 64 != 0 { multiply(1 << (shift % 64)); }
        let mut k = five;
        while k > 0 { multiply(5u64.pow(k.min(27) as u32)); k -= 27; }
        a
    }
    let a = integer(m, q, e + q);
    let b = integer(n, -q, -e - q);
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

fn log10(bits: i32) -> i32 { ((bits as i64 * 1292913986) >> 32) as i32 }

/// Compare the nearest decimal with the midpoints between this float and its two neighbors.
fn decimal(mut m: u64, mut e: i32, narrow: bool, pseudo: bool) -> (u128, i32) {
    // glibc prints noncanonical x87 pseudo-denormals with the integer bit removed, at full precision.
    if pseudo {
        m &= !(1 << 63);
        e -= m.leading_zeros() as i32;
        m <<= m.leading_zeros();
    }
    let top = 63 - m.leading_zeros() as i32;
    let mut q = (if pseudo { 20 } else { (log10(top) - 2).max(-1) }) - log10(e + top);
    let p = Power::ten(q);
    const F: i32 = 48;
    let shift = -(p.e + e + 64 + F);
    let mut v = ((p.m >> 64) * m as u128 + ((p.m as u64 as u128 * m as u128) >> 64)) >> shift;
    let mut half = p.m >> (65 + shift);
    // Even 5000 factors of ten lose fewer than 16 bits of the 128. Keep a bound in fixed-point units.
    let mut error = if pseudo { 1 << 20 } else { 8 };
    if pseudo && v >= 10u128.pow(21) << F { v /= 10; q -= 1; }
    let m = m as u128;
    loop {
        let mut n = v >> F;
        let mid = (n << F) + (1 << (F - 1));
        let side = if v.abs_diff(mid) > error { v.cmp(&mid) } else { exact(m, e + 1, q, 2 * n + 1) };
        if side == Greater || side == Equal && n & 1 != 0 { n += 1; }
        if pseudo { return (n, q); }
        let test = |bound: u128, lower: bool| {
            if bound.abs_diff(n << F) > error { return bound.cmp(&(n << F)); }
            if lower {
                let k = 1 + narrow as i32;
                exact((m << k) - 1, e - k, q, n)
            } else { exact(2 * m + 1, e - 1, q, n) }
        };
        let lo = test(v - (half >> narrow as u32), true);
        let hi = test(v + half, false);
        if (lo == Less || lo == Equal && m & 1 == 0) && (hi == Greater || hi == Equal && m & 1 == 0) { return (n, q); }
        v *= 10;
        half *= 10;
        error *= 10;
        q += 1;
    }
}

fn right(dst: &mut [u8], text: &[u8]) {
    let k = dst.len() - text.len();
    dst[k..].copy_from_slice(text);
}

pub(super) fn put(bytes: &[u8], size: usize, brain: bool, big: bool, dst: &mut [u8]) {
    let mut b = [0; 16];
    b[..bytes.len()].copy_from_slice(bytes);
    if big { b[..size].reverse(); }
    let mut x = u128::from_le_bytes(b);
    if size == 2 {
        let h = x as u32;
        x = if brain { h << 16 } else {
            let m = h & 1023;
            (h & 32768) << 16 | match h >> 10 & 31 {
                0 => ((m as f32) * (1.0 / 16777216.0)).to_bits(),
                31 => 0x7f800000 | m << 13,
                exp => (exp + 112) << 23 | m << 13,
            }
        } as u128;
    }
    let (bits, bias, frac, precision) = match size { 16 => (64, 16383, 63, 18), 8 => (52, 1023, 52, 15), _ => (23, 127, 23, 6) };
    let se = (x >> bits) as i32;
    let max = 2 * bias + 1;
    let neg = se & (max + 1) != 0;
    let exp = se & max;
    let mut m = (x & ((1 << bits) - 1)) as u64;
    if exp > 0 && size != 16 { m |= 1 << frac; }
    if exp == max || exp > 0 && m >> frac == 0 {
        let nan = m != 1 << frac;
        return right(dst, match (nan, neg) { (true, true) => b"-nan", (true, false) => b"nan", (false, true) => b"-inf", _ => b"inf" });
    }
    if m == 0 { return right(dst, if neg { b"-0" } else { b"0" }); }
    let (n, q) = decimal(m, exp.max(1) - bias - frac, exp > 1 && m == 1 << frac, exp == 0 && m > 1 << 63);
    let (text, len) = super::general(neg, n, q, precision);
    right(dst, &text[..len]);
}
