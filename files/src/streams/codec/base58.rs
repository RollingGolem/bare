// Base58 is one integer. Join halves by multiplying the high half by the place value of the low half.
use super::*;
mod ntt;

pub(super) fn run(fd: i32, decoding: bool, ignore: bool, width: usize) {
    let mut input = vec![];
    let end = sys::read_all(fd, &mut input).map(|()| true);
    if let Err(e) = end { if decoding || input.is_empty() { read_error(&[], e); } }
    if decoding {
        let n = translate(&mut input, &Base58.table(ignore));
        input.truncate(n);
        if input.contains(&INVALID) { die(1, &[b"invalid input"]); }
    }
    let zeros = input.iter().take_while(|&&b| b == 0).count();
    let data = &input[zeros..];
    let chunks = data.len().div_ceil(128).next_power_of_two();
    let leaf = data.len().div_ceil(chunks).max(1);
    let vector = chunks > 1 && rt::has(2) && rt::cpu().seven_b >> 21 & 1 != 0;
    // Split large products into bounded exact convolutions above the Karatsuba levels.
    let large = vector && data.len() > (if decoding { 40 } else { 64 }) << 10;
    let levels = if large { 8 } else { chunks.ilog2() as usize };
    let (from, to, mut digits) = if decoding { (58, 256u64, 7) } else { (256, 58, 10) };
    if large {
        digits = if decoding { 6 } else { 8 };
    } else {
        // Each split doubles the largest operand. IFMA takes 52 bits and 24 scalar products of 60 bits fit in u128.
        let bound = if vector { 1u64 << 52 } else { 1 << 60 };
        let max_bits = leaf * (chunks / 2) * if decoding { 6 } else { 8 };
        loop {
            let radix = to.pow(digits);
            let limbs = max_bits / radix.ilog2() as usize + 1;
            if radix <= bound / splits(limbs, vector) as u64 { break; }
            digits -= 1;
        }
    }
    let base = Radix { from, leaf, vector, radix: to.pow(digits), shift: if decoding { digits * 8 } else { 0 } };
    let mut powers = vec![];
    if chunks > 1 {
        let mut one = [0; 129];
        one[0] = 1;
        powers.push(base.small(&one[..=leaf]));
        while powers.len() < levels {
            let p = powers.last().unwrap();
            powers.push(base.combine(p, p, vec![]));
        }
    }
    #[expect(unsafe_code, reason = "large requires AVX-512 IFMA support")]
    let (limbs, mut out) = if large {
        (unsafe { ntt::convert(&base, input, zeros, powers) }, vec![])
    } else {
        let limbs = base.convert(data, &powers);
        input.clear();
        (limbs, input)
    };
    out.reserve_exact(limbs.len() * digits as usize + zeros);
    if decoding {
        for x in limbs { out.extend_from_slice(&x.to_le_bytes()[..digits as usize]); }
    } else {
        for mut x in limbs {
            for _ in 0..digits { out.push((x % 58) as u8); x /= 58; }
        }
    }
    while out.last() == Some(&0) { out.pop(); }
    out.resize(out.len() + zeros, 0);
    out.reverse();
    if decoding { write(&out); } else {
        for d in &mut out { *d = Base58.alphabet()[*d as usize]; }
        let mut lines = Lines::new(width);
        for (i, chunk) in out.chunks(BLOCK).enumerate() { lines.put(chunk, if (i + 1) * BLOCK >= out.len() { end } else { Ok(false) }); }
    }
}

const WIDE: usize = 192;
fn cutoff(vector: bool) -> usize { if vector { WIDE } else { 24 } }
fn splits(n: usize, vector: bool) -> usize { n.div_ceil(cutoff(vector)).next_power_of_two() }

struct Radix { from: u64, leaf: usize, vector: bool, radix: u64, shift: u32 }

impl Radix {
    #[inline]
    fn carry(&self, value: u128, digit: &mut u64) -> u128 {
        if self.shift > 0 {
            *digit = value as u64 & (self.radix - 1);
            value >> self.shift
        } else {
            *digit = (value % self.radix as u128) as u64;
            value / self.radix as u128
        }
    }

    fn small(&self, data: &[u8]) -> Vec<u64> {
        let mut limbs = Vec::with_capacity(data.len() / 4 + 2);
        for chunk in data.chunks(if self.from == 58 { 10 } else { 7 }) {
            let (mut n, mut mul) = (0, 1);
            for &d in chunk { n = n * self.from + d as u64; mul *= self.from; }
            let mut carry = n as u128;
            for x in &mut limbs { carry = self.carry(*x as u128 * mul as u128 + carry, x); }
            while carry != 0 { let mut x = 0; carry = self.carry(carry, &mut x); limbs.push(x); }
        }
        limbs
    }

    fn convert(&self, data: &[u8], powers: &[Vec<u64>]) -> Vec<u64> {
        if data.len() <= self.leaf { return self.small(data); }
        let k = ((data.len() - 1) / self.leaf).ilog2() as usize;
        let (hi, lo) = data.split_at(data.len() - (self.leaf << k));
        self.combine(&self.convert(hi, powers), &powers[k], self.convert(lo, powers))
    }

    fn combine(&self, hi: &[u64], place: &[u64], mut lo: Vec<u64>) -> Vec<u64> {
        if hi.is_empty() { return lo; }
        let n = hi.len().max(place.len());
        // Each leaf must have an integral number of 16-coefficient vectors.
        let size = n.next_multiple_of(8 * splits(n, self.vector));
        let mut buf = vec![0; 4 * size];
        let (coeffs, tmp) = buf.split_at_mut(2 * size);
        if n <= 12 || !self.vector && n <= cutoff(false) { multiply(hi, place, coeffs); }
        else {
            let mut sums = vec![0; 4 * size];
            let (x, rest) = sums.split_at_mut(size);
            let (y, rest) = rest.split_at_mut(size);
            x[..hi.len()].copy_from_slice(hi);
            y[..place.len()].copy_from_slice(place);
            product(x, y, coeffs, tmp, rest, self.vector);
        }
        lo.resize(hi.len() + place.len(), 0);
        let mut carry = 0;
        for (x, &c) in lo.iter_mut().zip(coeffs.iter()) { carry = self.carry(c + *x as u128 + carry, x); }
        if carry != 0 { lo.push(carry as u64); }
        while lo.last() == Some(&0) { lo.pop(); }
        lo
    }
}

fn multiply(x: &[u64], y: &[u64], out: &mut [u128]) {
    for (i, &a) in x.iter().enumerate() {
        for (&b, z) in y.iter().zip(&mut out[i..]) { *z += a as u128 * b as u128; }
    }
}

// Karatsuba on little-endian coefficients. The outermost call propagates the carries.
fn product(x: &[u64], y: &[u64], out: &mut [u128], tmp: &mut [u128], sums: &mut [u64], vector: bool) {
    if x.len() <= cutoff(vector) {
        #[expect(unsafe_code, reason = "vector requires AVX-512 IFMA support")]
        if vector { unsafe { wide(x, y, out); } }
        else { out.fill(0); multiply(x, y, out); }
        return;
    }
    let k = x.len() / 2;
    let (xl, xh) = x.split_at(k);
    let (yl, yh) = y.split_at(k);
    let (lo, hi) = out.split_at_mut(2 * k);
    product(xl, yl, lo, tmp, sums, vector);
    product(xh, yh, hi, tmp, sums, vector);
    let (cross, rest) = tmp.split_at_mut(2 * k);
    let (a, rest_sums) = sums.split_at_mut(k);
    let (b, rest_sums) = rest_sums.split_at_mut(k);
    for (dst, low, high) in [(a.as_mut(), xl, xh), (b.as_mut(), yl, yh)] {
        for ((d, &l), &h) in dst.iter_mut().zip(low).zip(high) { *d = l + h; }
    }
    product(a, b, cross, rest, rest_sums, vector);
    for ((d, &l), &h) in cross.iter_mut().zip(lo.iter()).zip(hi.iter()) { *d -= l + h; }
    for (d, &v) in out[k..].iter_mut().zip(cross.iter()) { *d += v; }
}

// Accumulate sixteen adjacent coefficients as sums of 52-bit halves.
#[target_feature(enable = "avx512ifma")]
fn wide(x: &[u64], y: &[u64], out: &mut [u128]) {
    use core::arch::x86_64::*;
    let mut padded = [0u64; WIDE + 30];
    padded[15..15 + y.len()].copy_from_slice(y);
    let evens = _mm512_set_epi64(11, 3, 10, 2, 9, 1, 8, 0);
    let odds = _mm512_set_epi64(15, 7, 14, 6, 13, 5, 12, 4);
    for (k, dst) in out.chunks_exact_mut(16).enumerate() {
        let i = 16 * k;
        let (mut lo, mut hi) = ([_mm512_setzero_si512(); 2], [_mm512_setzero_si512(); 2]);
        let start = (i + 1).saturating_sub(y.len());
        let pairs = padded[..i + 31 - start].array_windows::<16>().rev();
        for (&v, pair) in x[start..].iter().zip(pairs) {
            let a = _mm512_set1_epi64(v as i64);
            let b = bare::simd::lanes64(pair.first_chunk().unwrap());
            let c = bare::simd::lanes64(pair.last_chunk().unwrap());
            lo[0] = _mm512_madd52lo_epu64(lo[0], a, b);
            hi[0] = _mm512_madd52hi_epu64(hi[0], a, b);
            lo[1] = _mm512_madd52lo_epu64(lo[1], a, c);
            hi[1] = _mm512_madd52hi_epu64(hi[1], a, c);
        }
        for (z, d) in dst.chunks_exact_mut(8).enumerate() {
            let hi = _mm512_add_epi64(hi[z], _mm512_srli_epi64::<52>(lo[z]));
            let low = _mm512_or_si512(_mm512_and_si512(lo[z], _mm512_set1_epi64((1 << 52) - 1)), _mm512_slli_epi64::<52>(hi));
            let upper = _mm512_srli_epi64::<12>(hi);
            let words = |x| bare::simd::bytes64(x).as_chunks::<16>().0.first_chunk::<4>().unwrap().map(u128::from_le_bytes);
            d[..4].copy_from_slice(&words(_mm512_permutex2var_epi64(low, evens, upper)));
            d[4..].copy_from_slice(&words(_mm512_permutex2var_epi64(low, odds, upper)));
        }
    }
}
