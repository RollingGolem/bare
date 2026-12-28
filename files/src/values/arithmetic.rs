// Seven digits per limb leave room for a block of uncarried products.
use super::*;

const DIGITS: usize = 7;
const BASE: u64 = 10u64.pow(DIGITS as u32);
type Limbs = Vec<u32>;
fn limbs(s: &[u8]) -> Limbs {
    s.rchunks(DIGITS).map(|chunk| chunk.iter().fold(0, |x, c| x * 10 + (c - b'0') as u32)).collect()
}
fn trim(n: &mut Limbs) { while n.last() == Some(&0) { n.pop(); } }
fn show(mut n: Limbs, neg: bool) -> Vec<u8> {
    trim(&mut n);
    let mut s = Vec::with_capacity(DIGITS * n.len() + 1);
    if neg && !n.is_empty() { s.push(b'-'); }
    s.extend(n.pop().unwrap_or(0).to_string().bytes());
    for mut x in n.into_iter().rev() {
        let k = s.len();
        s.resize(k + DIGITS, 0);
        for d in s[k..].iter_mut().rev() { *d = b'0' + (x % 10) as u8; x /= 10; }
    }
    s
}

fn accumulate(a: &mut [u32], b: &[u32], subtract: bool) -> bool {
    let mut carry = 0;
    for (i, x) in a.iter_mut().enumerate() {
        let y = b.get(i).copied().unwrap_or(0) as i64;
        let mut v = *x as i64 + carry + if subtract { -y } else { y };
        carry = (v >= BASE as i64) as i64 - (v < 0) as i64;
        v -= carry * BASE as i64;
        *x = v as u32;
    }
    carry != 0
}
fn product(a: &[u32], b: &[u32]) -> Limbs {
    if a.is_empty() || b.is_empty() { return vec![]; }
    if a.len().min(b.len()) >= 48 { return wide_product(a, b); }
    let mut v = vec![0; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        if x == 0 { continue; }
        let mut c = 0;
        for (t, &y) in v[i..].iter_mut().zip(b) {
            c += *t as u64 + x as u64 * y as u64;
            *t = (c % BASE) as u32;
            c /= BASE;
        }
        v[i + b.len()] = c as u32;
    }
    v
}
// Karatsuba needs only the low 64 bits of intermediate results. The final
// coefficient plus its carry is bounded by the shorter length times B(B-1).
const MAX_TERMS: usize = (u64::MAX / (BASE * (BASE - 1))) as usize;
const LEAF: usize = 192;

// Accumulate eight rows together. Padding on both sides of b supplies zeros
// at the ends of the diagonals. Each leaf length is a multiple of eight.
#[target_feature(enable = "avx512f,avx512dq")]
unsafe fn rows(a: &[u64], b: &[u64], z: &mut [u64]) {
    use core::arch::x86_64::*;
    let mut pad = [0u64; LEAF + 16];
    pad[8..8 + b.len()].copy_from_slice(b);
    for i in (0..a.len()).step_by(8) {
        let row = a.as_ptr().add(i);
        let mut j = 0;
        while j <= b.len() {
            let dst = z.as_mut_ptr().add(i + j);
            let col = pad.as_ptr().add(8 + j);
            let mul = |k| _mm512_mullo_epi64(_mm512_set1_epi64(*row.add(k) as i64), _mm512_loadu_si512(col.sub(k).cast()));
            let sum = |k| _mm512_add_epi64(mul(k), mul(k + 1));
            let lo = _mm512_add_epi64(sum(0), sum(2));
            let hi = _mm512_add_epi64(sum(4), sum(6));
            let acc = _mm512_loadu_si512(dst.cast());
            _mm512_storeu_si512(dst.cast(), _mm512_add_epi64(acc, _mm512_add_epi64(lo, hi)));
            j += 8;
        }
    }
}

fn convolution(a: &[u64], b: &[u64], z: &mut [u64], sums: &mut [u64], tmp: &mut [u64], vector: bool) {
    let n = a.len();
    if n <= LEAF {
        z.fill(0);
        if vector { return unsafe { rows(a, b, z) }; }
        for (i, &x) in a.iter().enumerate() {
            for (v, &y) in z[i..].iter_mut().zip(b) { *v = v.wrapping_add(x.wrapping_mul(y)); }
        }
        return;
    }
    let k = n / 2;
    let (l, h) = z.split_at_mut(n);
    convolution(&a[..k], &b[..k], l, sums, tmp, vector);
    convolution(&a[k..], &b[k..], h, sums, tmp, vector);
    let (s, rest) = sums.split_at_mut(n);
    let (x, y) = s.split_at_mut(k);
    for i in 0..k { x[i] = a[i] + a[k + i]; y[i] = b[i] + b[k + i]; }
    let (m, tmp) = tmp.split_at_mut(n);
    convolution(x, y, m, rest, tmp, vector);
    for i in 0..n { m[i] = m[i].wrapping_sub(l[i].wrapping_add(h[i])); }
    for i in 0..n { z[i + k] = z[i + k].wrapping_add(m[i]); }
}

fn wide_product(a: &[u32], b: &[u32]) -> Limbs {
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    if b.len() > MAX_TERMS {
        let mut z = vec![0; a.len() + b.len()];
        for (i, part) in a.chunks(MAX_TERMS).enumerate() {
            accumulate(&mut z[i * MAX_TERMS..], &wide_product(part, b), false);
        }
        return z;
    }
    let vector = rt::has(2) && rt::cpu().seven_b & (1 << 17) != 0;
    let n = b.len().next_multiple_of(8 * b.len().div_ceil(LEAF).next_power_of_two());
    let lift = |s: &[u32]| {
        let mut v = Vec::with_capacity(n);
        v.extend(s.iter().take(n).map(|&x| x as u64));
        v.resize(n, 0);
        v
    };
    let len = a.len() + b.len();
    let (mut sums, mut tmp, mut z) = (vec![0; 2 * n], vec![0; 2 * n], vec![0; 2 * n]);
    let (mut x, y) = (lift(a), lift(b));
    convolution(&x, &y, &mut z, &mut sums, &mut tmp, vector);
    z.resize(len, 0);
    if a.len() > n {
        let mut part = vec![0; 2 * n];
        for (i, chunk) in a.chunks(n).enumerate().skip(1) {
            for (v, &d) in x.iter_mut().zip(chunk) { *v = d as u64; }
            x[chunk.len()..].fill(0);
            convolution(&x, &y, &mut part, &mut sums, &mut tmp, vector);
            for (w, &v) in z[i * n..].iter_mut().zip(&part) { *w += v; }
        }
    }
    let mut carry = 0;
    z.into_iter().map(|x| {
        let x = x + carry;
        carry = x / BASE;
        (x % BASE) as u32
    }).collect()
}
fn div_small(a: &mut [u32], b: u64) -> u32 {
    let mut r = 0;
    for x in a.iter_mut().rev() {
        r = r * BASE + *x as u64;
        *x = (r / b) as u32;
        r %= b;
    }
    r as u32
}

fn divide(mut a: Limbs, mut b: Limbs, rem: bool) -> Limbs {
    if b.is_empty() { die(2, &[b"division by zero"]) }
    if a.len() < b.len() { return if rem { a } else { vec![] }; }
    if b.len() == 1 {
        let r = div_small(&mut a, b[0] as u64);
        return if rem { vec![r] } else { a };
    }
    // Normalize so the high limb is at least BASE/2. Each trial digit is then at most two too high.
    let n = b.len();
    let scale = BASE / (1 + b[n - 1] as u64);
    a = product(&a, &[scale as u32]);
    b = product(&b, &[scale as u32]);
    b.pop();
    let mut q = vec![0; a.len() - n];
    quotient(&mut a, &b, &mut q);
    if !rem { return q; }
    a.truncate(n);
    div_small(&mut a, scale);
    a
}

// The top n limbs of a are less than b. Leave the remainder in a[..n].
// On large dividends divide in blocks, estimating each quotient block from
// the same number of high divisor limbs and correcting any overestimate.
fn quotient(a: &mut [u32], b: &[u32], q: &mut [u32]) {
    let (n, m) = (b.len(), q.len());
    if m >= 192 {
        if m >= n {
            let k = m / 2;
            quotient(&mut a[k..], b, &mut q[k..]);
            quotient(&mut a[..n + k], b, &mut q[..k]);
            return;
        }
        let k = n - m;
        if a[n..] == b[k..] {
            q.fill(BASE as u32 - 1);
            accumulate(&mut a[m..n], &b[..k], true);
            if accumulate(&mut a[..n], b, false) { return; }
        } else {
            quotient(&mut a[k..], &b[k..], q);
            if !accumulate(&mut a[..n], &product(q, &b[..k]), true) { return; }
        }
        loop {
            accumulate(q, &[1], true);
            if accumulate(&mut a[..n], b, false) { return; }
        }
    }
    // Estimate signed quotient digits using the leading 11 decimal places.
    // Below 192 rows, even the uncarried tail changes a digit by less than
    // 0.001. Carry once at the end, then correct against the exact remainder.
    const B: i64 = BASE as i64;
    let div = b[n - 1] as i64 * 10000 + b[n - 2] as i64 / 1000;
    let mut t: Vec<_> = a.iter().map(|&x| x as i64).collect();
    for i in (0..m).rev() {
        let h = i + n - 1;
        t[h] += t[h + 1] * B;
        let d = (t[h] * 10000 + t[h - 1] / 1000) / div;
        q[i] = d as u32;
        let row = &mut t[i..i + n];
        if rt::has(2) { unsafe { subtract(row, b, d); } }
        else { for (x, &y) in row.iter_mut().zip(b) { *x -= d * y as i64; } }
    }
    let rem = &mut a[..n];
    let mut carry = 0;
    for (x, &v) in rem.iter_mut().zip(&t) {
        let v = v + carry;
        *x = v.rem_euclid(B) as u32;
        carry = v.div_euclid(B);
    }
    let mut adjust = 0;
    while carry < 0 {
        carry += accumulate(rem, b, false) as i64;
        adjust -= 1;
    }
    while carry > 0 || rem.iter().rev().cmp(b.iter().rev()) != Ordering::Less {
        carry -= accumulate(rem, b, true) as i64;
        adjust += 1;
    }
    for x in q {
        let v = *x as i32 as i64 + adjust;
        *x = v.rem_euclid(B) as u32;
        adjust = v.div_euclid(B);
    }
}

#[target_feature(enable = "avx512f")]
unsafe fn subtract(row: &mut [i64], b: &[u32], d: i64) {
    use core::arch::x86_64::*;
    let v = _mm512_set1_epi64(d);
    let mut j = 0;
    while j + 8 <= b.len() {
        let p = row.as_mut_ptr().add(j);
        let x = _mm512_loadu_si512(p.cast());
        let y = _mm512_cvtepu32_epi64(_mm256_loadu_si256(b.as_ptr().add(j).cast()));
        _mm512_storeu_si512(p.cast(), _mm512_sub_epi64(x, _mm512_mul_epi32(v, y)));
        j += 8;
    }
    for k in j..b.len() { row[k] -= d * b[k] as i64; }
}

pub(super) fn calc(op: u8, a: &[u8], b: &[u8]) -> Vec<u8> {
    let (Some(mut x), Some(mut y)) = (Integer::parse(a), Integer::parse(b)) else { die(2, &[b"non-integer argument"]) };
    if matches!(op, b'+' | b'-') {
        y.neg ^= op == b'-';
        if (x.digits.len(), x.digits) < (y.digits.len(), y.digits) { core::mem::swap(&mut x, &mut y); }
        let mut a = limbs(x.digits);
        if accumulate(&mut a, &limbs(y.digits), x.neg != y.neg) { a.push(1); }
        return show(a, x.neg);
    }
    let (a, b) = (limbs(x.digits), limbs(y.digits));
    let v = if op == b'*' { product(&a, &b) } else { divide(a, b, op == b'%') };
    show(v, x.neg ^ (op != b'%' && y.neg))
}
