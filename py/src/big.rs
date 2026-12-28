// Whole numbers beyond 64 bits.
use crate::err::Py;
use crate::prelude::*;
use crate::{err::fail, over, parse::Op, val::*};
use core::cmp::Ordering;

/// A sign and 64 bits at a time, the lowest first, without zeros at the end.
#[derive(Clone)]
pub struct Big { neg: bool, d: Vec<u64> }
fn trim(d: &mut Vec<u64>) { while d.last() == Some(&0) { d.pop(); } }
fn order(a: &[u64], b: &[u64]) -> Ordering { a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev())) }
fn plus(a: &[u64], b: &[u64]) -> Vec<u64> { let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) }; let mut o = Vec::with_capacity(a.len() + 1); let mut c = false; for i in 0..a.len() { let (x, p) = a[i].overflowing_add(b.get(i).copied().unwrap_or(0)); let (x, q) = x.overflowing_add(c as u64); c = p | q; o.push(x); } if c { o.push(1); } o }
/// a isn't less than b.
fn minus(a: &[u64], b: &[u64]) -> Vec<u64> { let mut o = Vec::with_capacity(a.len()); let mut c = false; for i in 0..a.len() { let (x, p) = a[i].overflowing_sub(b.get(i).copied().unwrap_or(0)); let (x, q) = x.overflowing_sub(c as u64); c = p | q; o.push(x); } trim(&mut o); o }
fn times(a: &[u64], b: &[u64]) -> Vec<u64> {
    if a.is_empty() || b.is_empty() { return vec![]; }
    if a.len().min(b.len()) >= 40 {
        // Karatsuba: three products of half the size instead of four.
        let h = a.len().max(b.len()).div_ceil(2); let cut = |x: &[u64]| -> (Vec<u64>, Vec<u64>) { let (l, u) = x.split_at(h.min(x.len())); let mut l = l.to_vec(); trim(&mut l); (l, u.to_vec()) };
        let ((a0, a1), (b0, b1)) = (cut(a), cut(b)); let (lo, hi) = (times(&a0, &b0), times(&a1, &b1)); let mid = minus(&minus(&times(&plus(&a0, &a1), &plus(&b0, &b1)), &lo), &hi);
        let mut o = lo; o.resize(a.len() + b.len() + 1, 0); let mut add = |x: &[u64], at: usize| { let mut c = false; let mut i = 0; while i < x.len() || c { let (y, p) = o[at + i].overflowing_add(x.get(i).copied().unwrap_or(0)); let (y, q) = y.overflowing_add(c as u64); c = p | q; o[at + i] = y; i += 1; } }; add(&mid, h); add(&hi, 2 * h); trim(&mut o); return o;
    }
    let mut o = vec![0; a.len() + b.len()]; for (i, x) in a.iter().enumerate() { let mut c = 0; for (j, y) in b.iter().enumerate() { let t = *x as u128 * *y as u128 + o[i + j] as u128 + c as u128; o[i + j] = t as u64; c = (t >> 64) as u64; } o[i + b.len()] = c; } trim(&mut o); o
}
/// (hi, lo) by d, which is more than hi.
fn div2(hi: u64, lo: u64, d: u64) -> (u64, u64) {
    let n = (hi as u128) << 64 | lo as u128;
    ((n / d as u128) as u64, (n % d as u128) as u64)
}
fn by_one(a: &[u64], d: u64) -> (Vec<u64>, u64) { let mut o = vec![0; a.len()]; let mut r = 0; for i in (0..a.len()).rev() { (o[i], r) = div2(r, a[i], d); } trim(&mut o); (o, r) }
fn up(a: &[u64], n: usize) -> Vec<u64> { if a.is_empty() { return vec![]; } let (w, b) = (n / 64, n % 64); let mut o = vec![0; w]; if b == 0 { o.extend(a); } else { let mut c = 0; for x in a { o.push(x << b | c); c = x >> (64 - b); } o.push(c); } trim(&mut o); o }
fn down(a: &[u64], n: usize) -> Vec<u64> { let (w, b) = (n / 64, n % 64); if w >= a.len() { return vec![]; } let a = &a[w..]; let mut o: Vec<u64> = (0..a.len()).map(|i| if b == 0 { a[i] } else { a[i] >> b | a.get(i + 1).map_or(0, |x| x << (64 - b)) }).collect(); trim(&mut o); o }
/// Knuth's algorithm D: quotient and rest.
fn split(a: &[u64], b: &[u64]) -> (Vec<u64>, Vec<u64>) {
    if order(a, b) == Ordering::Less { return (vec![], a.to_vec()); }
    if b.len() == 1 { let (q, r) = by_one(a, b[0]); return (q, if r == 0 { vec![] } else { vec![r] }); }
    let sh = b[b.len() - 1].leading_zeros() as usize; let v = up(b, sh); let mut u = up(a, sh); u.resize(a.len() + 1, 0); let n = v.len(); let m = u.len() - n; let mut q = vec![0; m];
    for j in (0..m).rev() {
        let (hi, lo) = (u[j + n], u[j + n - 1]); let (mut g, mut r) = if hi >= v[n - 1] { (u64::MAX as u128, hi as u128 * (1u128 << 64) + lo as u128 - u64::MAX as u128 * v[n - 1] as u128) } else { let (g, r) = div2(hi, lo, v[n - 1]); (g as u128, r as u128) };
        while r >> 64 == 0 && g * v[n - 2] as u128 > (r << 64 | u[j + n - 2] as u128) { g -= 1; r += v[n - 1] as u128; }
        let (mut c, mut w) = (0u128, false); for i in 0..n { let t = g * v[i] as u128 + c; c = t >> 64; let (x, p) = u[j + i].overflowing_sub(t as u64); let (x, z) = x.overflowing_sub(w as u64); w = p | z; u[j + i] = x; }
        let (x, p) = u[j + n].overflowing_sub(c as u64); let (x, z) = x.overflowing_sub(w as u64); u[j + n] = x;
        if p | z { g -= 1; let mut c = false; for i in 0..n { let (x, p) = u[j + i].overflowing_add(v[i]); let (x, z) = x.overflowing_add(c as u64); c = p | z; u[j + i] = x; } u[j + n] = u[j + n].wrapping_add(c as u64); }
        q[j] = g as u64;
    }
    trim(&mut q); u.truncate(n); trim(&mut u); (q, down(&u, sh))
}
fn bits(a: &[u64]) -> usize { a.last().map_or(0, |x| a.len() * 64 - x.leading_zeros() as usize) }

impl Big {
    pub fn of(v: &V) -> Option<Big> { let i = match v { V::Big(b) => return Some((**b).clone()), V::Int(i) => *i, V::Bool(b) => *b as i64, _ => return None }; Some(Big { neg: i < 0, d: if i == 0 { vec![] } else { vec![i.unsigned_abs()] } }) }
    /// As small as it can be.
    pub fn v(self) -> V { match self.d[..] { [] => V::Int(0), [x] if x < 1 << 63 => V::Int(if self.neg { -(x as i64) } else { x as i64 }), [x] if self.neg && x == 1 << 63 => V::Int(i64::MIN), _ => V::Big(Rc::new(self)) } }
    fn new(neg: bool, d: Vec<u64>) -> Big { Big { neg: neg && !d.is_empty(), d } }
    fn add(&self, o: &Big, minus_it: bool) -> Big { let n = o.neg != minus_it; if self.neg == n { return Big::new(n, plus(&self.d, &o.d)); } match order(&self.d, &o.d) { Ordering::Less => Big::new(n, minus(&o.d, &self.d)), _ => Big::new(self.neg, minus(&self.d, &o.d)) } }
    /// Rounded down, and what's left.
    pub fn divide(&self, o: &Big) -> Py<(Big, Big)> { if o.d.is_empty() { fail!(ZeroDivisionError, "division by zero") } let (q, r) = split(&self.d, &o.d); let (q, r) = (Big::new(self.neg != o.neg, q), Big::new(self.neg, r)); Ok(if !r.d.is_empty() && r.neg != o.neg { (q.add(&Big { neg: false, d: vec![1] }, true), r.add(o, false)) } else { (q, r) }) }
    /// As two's complement of n words, and back.
    fn two(&self, n: usize) -> Vec<u64> { let mut d = self.d.clone(); d.resize(n, 0); if self.neg { let mut c = true; for x in &mut d { let (y, k) = (!*x).overflowing_add(c as u64); *x = y; c = k; } } d }
    fn back(mut d: Vec<u64>) -> Big { let neg = d.last().is_some_and(|x| x >> 63 == 1); if neg { let mut c = true; for x in &mut d { let (y, k) = (!*x).overflowing_add(c as u64); *x = y; c = k; } } trim(&mut d); Big::new(neg, d) }
    fn small(&self) -> Option<usize> { match self.d[..] { [] => Some(0), [x] if x < 1 << 40 => Some(x as usize), _ => None } }
    pub fn f(&self) -> Py<f64> { ratio(&self.d, &[1], self.neg).ok_or_else(|| crate::err::error!(OverflowError, "int too large to convert to float")) }
    pub fn from_f(f: f64) -> Big { let b = f.to_bits(); let e = (b >> 52 & 2047) as i64 - 1075; let m = b & (1 << 52) - 1 | 1 << 52; let d = if e >= 0 { up(&[m], e as usize) } else if e > -64 { down(&[m], -e as usize) } else { vec![] }; Big::new(f < 0.0, d) }
    pub fn cmp(&self, o: &Big) -> Ordering { match (self.neg, o.neg) { (false, true) => Ordering::Greater, (true, false) => Ordering::Less, (n, _) => { let r = order(&self.d, &o.d); if n { r.reverse() } else { r } } } }
    pub fn show(&self) -> Py<Vec<u8>> {
        let mut parts = vec![]; let mut d = self.d.clone(); if bits(&d) > 14290 { fail!(ValueError, "Exceeds the limit (4300 digits) for integer string conversion; use sys.set_int_max_str_digits() to increase the limit") }
        while !d.is_empty() { let (q, r) = by_one(&d, 10_000_000_000_000_000_000); parts.push(r); d = q; }
        let mut o = if self.neg { b"-".to_vec() } else { vec![] }; o.extend(format!("{}", parts.pop().unwrap_or(0)).bytes()); for p in parts.iter().rev() { o.extend(format!("{p:019}").bytes()); } if o.len() > 4300 + self.neg as usize { fail!(ValueError, "Exceeds the limit (4300 digits) for integer string conversion; use sys.set_int_max_str_digits() to increase the limit") } Ok(o)
    }
    /// In base 2^k, without a sign.
    pub fn radix(&self, k: usize, up: bool) -> Vec<u8> { let n = bits(&self.d).div_ceil(k).max(1); (0..n).rev().map(|i| { let b = i * k; let w = b / 64; let mut x = self.d.get(w).copied().unwrap_or(0) >> (b % 64); if b % 64 + k > 64 { x |= self.d.get(w + 1).copied().unwrap_or(0) << (64 - b % 64); } let c = char::from_digit((x & (1 << k) - 1) as u32, 1 << k).unwrap(); if up { c.to_ascii_uppercase() as u8 } else { c as u8 } }).collect() }
    pub fn negative(&self) -> bool { self.neg }
    /// Digits, already checked.
    pub fn read(t: &[u8], base: u64) -> Big { let mut d: Vec<u64> = vec![]; let (n, m) = match base { 16 => (15, 1 << 60), 8 => (20, 1 << 60), 2 => (60, 1 << 60), _ => (18, 1_000_000_000_000_000_000) }; let first = t.len() % n; let mut one = |p: &[u8], m: u64| { let x = p.iter().fold(0u64, |a, c| a * base + (*c as char).to_digit(16).unwrap() as u64); let mut c = x; for y in &mut d { let t = *y as u128 * m as u128 + c as u128; *y = t as u64; c = (t >> 64) as u64; } if c > 0 { d.push(c); } }; if first > 0 { one(&t[..first], m); } for p in t[first..].chunks(n) { one(p, m); } Big::new(false, d) }
    pub fn hash(&self) -> u64 { self.d.iter().fold(self.neg as u64 + 40, |h, x| (h ^ x).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29)) }
    pub fn abs(&self) -> Big { Big { neg: false, d: self.d.clone() } }
}
/// a / b, rounded to the nearest fraction there is, or None if it's too big.
fn ratio(a: &[u64], b: &[u64], neg: bool) -> Option<f64> {
    if a.is_empty() { return Some(if neg { -0.0 } else { 0.0 }); }
    // 55 or 56 bits of the quotient, and whether anything is left.
    let e = bits(a) as i64 - bits(b) as i64 - 55; let (q, r) = if e >= 0 { split(a, &up(b, e as usize)) } else { split(&up(a, -e as usize), b) };
    let mut q0 = q[0] | (!r.is_empty()) as u64; let mut e = e; if e < -1074 { let k = (-1074 - e).min(63) as u32; let lost = q0 & ((1 << k) - 1) != 0; q0 = q0 >> k | lost as u64; e += k as i64; }
    // The processor rounds 64 bits to 53, half to even.
    let extra = 64 - q0.leading_zeros() as i64 - 53; if extra > 0 { let half = 1u64 << (extra - 1); let low = q0 & ((1 << extra) - 1); q0 >>= extra; if low > half || low == half && q0 & 1 == 1 { q0 += 1; } e += extra; }
    let mut f = q0 as f64; while e > 0 { let k = e.min(1000); f *= f64::from_bits(((k + 1023) as u64) << 52); e -= k; } while e < 0 { let k = (-e).min(1000); f *= f64::from_bits(((1023 - k) as u64) << 52); e += k; }
    if f.is_infinite() { None } else { Some(if neg { -f } else { f }) }
}
/// What two whole numbers make, when 64 bits don't do.
pub fn op(o: Op, a: &V, b: &V) -> Py<Option<V>> {
    // A machine-word divisor needs no quotient or temporary Big operands.
    if let (Op::Mod, V::Big(a), V::Int(d)) = (o, a, b) {
        if *d == 0 { fail!(ZeroDivisionError, "division by zero") }
        let r = a.d.iter().rev().fold(0, |r, &x| div2(r, x, d.unsigned_abs()).1) as i64;
        let r = if a.neg { -r } else { r };
        return Ok(Some(V::Int(if r != 0 && (r < 0) != (*d < 0) { r + d } else { r })));
    }
    if let (Op::Mul, V::Int(x), V::Int(y)) = (o, a, b) {
        let n = *x as i128 * *y as i128;
        let m = n.unsigned_abs();
        let mut digits = vec![m as u64, (m >> 64) as u64];
        trim(&mut digits);
        return Ok(Some(Big::new(n < 0, digits).v()));
    }
    let (Some(a), Some(b)) = (Big::of(a), Big::of(b)) else { return Ok(None) };
    Ok(Some(match o {
        Op::Add => a.add(&b, false), Op::Sub => a.add(&b, true), Op::Mul => Big::new(a.neg != b.neg, times(&a.d, &b.d)), Op::Floor => a.divide(&b)?.0, Op::Mod => a.divide(&b)?.1,
        Op::Div => { if b.d.is_empty() { fail!(ZeroDivisionError, "division by zero") } return Ok(Some(V::Float(ratio(&a.d, &b.d, a.neg != b.neg).ok_or_else(|| crate::err::error!(OverflowError, "integer division result too large for a float"))?))); }
        Op::Pow => { if b.neg { return Ok(Some(crate::vm::bin(Op::Pow, &V::Float(a.f()?), &V::Float(b.f()?))?)); } let mut n = b.small().unwrap_or_else(|| over("a huge power")); if bits(&a.d) * n > 1 << 32 { over("a huge power") } let mut r = Big { neg: false, d: vec![1] }; let mut x = a; while n > 0 { if n & 1 == 1 { r = Big::new(r.neg != x.neg, times(&r.d, &x.d)); } n >>= 1; if n > 0 { x = Big::new(false, times(&x.d, &x.d)); } } r }
        Op::Shl => { if b.neg { fail!(ValueError, "negative shift count") } let n = b.small().filter(|n| *n < 1 << 32).unwrap_or_else(|| over("a huge number")); Big::new(a.neg, up(&a.d, n)) }
        Op::Shr => { if b.neg { fail!(ValueError, "negative shift count") } let n = b.small().unwrap_or(usize::MAX >> 1); let q = down(&a.d, n); let lost = a.neg && { let k = n / 64; a.d.iter().take(k).any(|x| *x != 0) || a.d.get(k).is_some_and(|x| x & ((1u64 << (n % 64)) - 1) != 0) }; let r = Big::new(a.neg, q); if lost { r.add(&Big { neg: false, d: vec![1] }, true) } else { r } }
        Op::And | Op::Or | Op::Xor => { let n = a.d.len().max(b.d.len()) + 1; Big::back(a.two(n).iter().zip(b.two(n)).map(|(x, y)| match o { Op::And => x & y, Op::Or => x | y, _ => x ^ y }).collect()) }
        _ => return Ok(None),
    }.v()))
}
/// pow(a, b, m)
pub fn power(a: &V, b: &V, m: &V) -> Py<Option<V>> { let (Some(a), Some(b), Some(m)) = (Big::of(a), Big::of(b), Big::of(m)) else { return Ok(None) }; if m.d.is_empty() { fail!(ValueError, "pow() 3rd argument cannot be 0") } if b.neg { over("a negative power") } let mut x = a.divide(&m)?.1; let mut r = Big { neg: false, d: vec![1] }.divide(&m)?.1; for i in 0..bits(&b.d) { if b.d[i / 64] >> (i % 64) & 1 == 1 { r = Big::new(r.neg != x.neg, times(&r.d, &x.d)).divide(&m)?.1; } x = Big::new(false, times(&x.d, &x.d)).divide(&m)?.1; } Ok(Some(r.v())) }
/// A whole number and a fraction, exactly. None for nan.
pub fn against(a: &V, f: f64) -> Option<Ordering> { if f.is_nan() { return None; } if f.is_infinite() { return Some(if f > 0.0 { Ordering::Less } else { Ordering::Greater }); } let t = Big::from_f(f); let part = f - if t.d.is_empty() { 0.0 } else { t.f().unwrap() }; Some(Big::of(a)?.cmp(&t).then(if part > 0.0 { Ordering::Less } else if part < 0.0 { Ordering::Greater } else { Ordering::Equal })) }
