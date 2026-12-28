// expr keeps integers as decimal text between operations. Nine digits fit a limb,
// and the product plus the next carry fits u64.
use super::*;

const BASE: u64 = 1_000_000_000;
type Limbs = Vec<u32>;
fn limbs(s: &[u8]) -> Limbs {
    s.rchunks(9).map(|chunk| chunk.iter().fold(0, |x, c| x * 10 + (c - b'0') as u32)).collect()
}
fn trim(n: &mut Limbs) { while n.last() == Some(&0) { n.pop(); } }
fn show(mut n: Limbs, neg: bool) -> Vec<u8> {
    trim(&mut n);
    let mut s = Vec::with_capacity(9 * n.len() + 1);
    if neg && !n.is_empty() { s.push(b'-'); }
    s.extend(n.pop().unwrap_or(0).to_string().bytes());
    for mut x in n.into_iter().rev() {
        let k = s.len();
        s.resize(k + 9, 0);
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
// Karatsuba convolution. Delay carries until the end so the inner loop
// needs just a multiply and an add. Even ARG_MAX digits fit in u128 sums.
const LEAF: usize = 24;
fn convolution(a: &[u64], b: &[u64], z: &mut [u128], sums: &mut [u64], tmp: &mut [u128]) {
    let n = a.len();
    if n <= LEAF {
        z.fill(0);
        for (i, &x) in a.iter().enumerate() {
            let (rows, rem) = z[i..i + n].as_chunks_mut::<4>();
            let (cols, tail) = b.as_chunks::<4>();
            for (row, col) in rows.iter_mut().zip(cols) {
                row[0] += x as u128 * col[0] as u128;
                row[1] += x as u128 * col[1] as u128;
                row[2] += x as u128 * col[2] as u128;
                row[3] += x as u128 * col[3] as u128;
            }
            for (w, &y) in rem.iter_mut().zip(tail) { *w += x as u128 * y as u128; }
        }
        return;
    }
    let k = n / 2;
    let (l, h) = z.split_at_mut(n);
    convolution(&a[..k], &b[..k], l, sums, tmp);
    convolution(&a[k..], &b[k..], h, sums, tmp);
    let (s, rest) = sums.split_at_mut(n);
    let (x, y) = s.split_at_mut(k);
    for i in 0..k { x[i] = a[i] + a[k + i]; y[i] = b[i] + b[k + i]; }
    let (m, tmp) = tmp.split_at_mut(n);
    convolution(x, y, m, rest, tmp);
    for i in 0..n { m[i] -= l[i] + h[i]; }
    for i in 0..n { z[i + k] += m[i]; }
}

fn wide_product(a: &[u32], b: &[u32]) -> Limbs {
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let n = b.len().next_multiple_of(b.len().div_ceil(LEAF).next_power_of_two());
    let lift = |s: &[u32]| {
        let mut v = Vec::with_capacity(n);
        v.extend(s.iter().take(n).map(|&x| x as u64));
        v.resize(n, 0);
        v
    };
    let len = a.len() + b.len();
    let (mut sums, mut tmp, mut z) = (vec![0; 2 * n], vec![0; 2 * n], vec![0; 2 * n]);
    let (mut x, y) = (lift(a), lift(b));
    convolution(&x, &y, &mut z, &mut sums, &mut tmp);
    z.resize(len, 0);
    if a.len() > n {
        let mut part = vec![0; 2 * n];
        for (i, chunk) in a.chunks(n).enumerate().skip(1) {
            for (v, &d) in x.iter_mut().zip(chunk) { *v = d as u64; }
            x[chunk.len()..].fill(0);
            convolution(&x, &y, &mut part, &mut sums, &mut tmp);
            for (w, &v) in z[i * n..].iter_mut().zip(&part) { *w += v; }
        }
    }
    let mut carry = 0;
    z.into_iter().map(|x| {
        let x = x + carry;
        carry = x / BASE as u128;
        (x % BASE as u128) as u32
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
    if n.min(m) >= 64 {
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
    for i in (0..q.len()).rev() {
        let hi = a[i + n] as u64 * BASE + a[i + n - 1] as u64;
        let mut d = (hi / b[n - 1] as u64).min(BASE - 1);
        let mut borrow = 0;
        for (x, &y) in a[i..].iter_mut().zip(b) {
            let v = y as u64 * d + borrow + BASE - 1 - *x as u64;
            *x = (BASE - 1 - v % BASE) as u32;
            borrow = v / BASE;
        }
        while borrow > a[i + n] as u64 {
            d -= 1;
            let mut carry = 0;
            for (x, &y) in a[i..].iter_mut().zip(b) {
                let v = *x + y + carry;
                carry = (v >= BASE as u32) as u32;
                *x = v - carry * BASE as u32;
            }
            borrow -= carry as u64;
        }
        q[i] = d as u32;
    }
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
