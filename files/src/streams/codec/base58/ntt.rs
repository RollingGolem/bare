// Exact convolution for large Base58 conversions. At each level all pairs use the same transformed power.
use super::*;
use core::arch::x86_64::*;

const P: u64 = (2097145 << 30) + 1;
const ROOT: u64 = 152270725297500; // ROOT^(2^29) = -1 mod P
const MASK: u64 = (1 << 52) - 1;
type V = __m512i;

fn quotient(v: u64) -> u64 { (((v as u128) << 52) / P as u128) as u64 }

/// Bit-reversed powers. Every shorter transform uses a prefix of this table.
fn roots(n: usize) -> Vec<u64> {
    let times = |x: u64, y: u64| ((x as u128 * y as u128) % P as u128) as u64;
    let mut w = vec![1; n / 2];
    let mut v = ROOT;
    for _ in n.ilog2()..30 { v = times(v, v); }
    let mut k = n / 4;
    while k > 0 { w[k] = v; v = times(v, v); k /= 2; }
    for i in 1..w.len() {
        let j = i & (i - 1);
        if j > 0 { w[i] = times(w[i - j], w[j]); }
    }
    for v in &mut w { *v = quotient(*v); }
    w
}

// Values stay below 2P < 2^52. Multiplication by v uses q = floor(v * 2^52 / P).
#[target_feature(enable = "avx512ifma")]
unsafe fn mul(x: V, v: V, q: V) -> V {
    let a = _mm512_madd52hi_epu64(_mm512_setzero_si512(), x, q);
    let b = _mm512_madd52lo_epu64(_mm512_setzero_si512(), x, v);
    _mm512_and_si512(_mm512_madd52lo_epu64(b, a, _mm512_set1_epi64(-(P as i64))), _mm512_set1_epi64(MASK as i64))
}

#[target_feature(enable = "avx512ifma")]
unsafe fn butterfly<const REV: bool>(x: V, y: V, q: V) -> (V, V) {
    let twice = _mm512_set1_epi64((2 * P) as i64);
    let reduce = |v| _mm512_min_epu64(v, _mm512_sub_epi64(v, twice));
    let w = _mm512_madd52hi_epu64(_mm512_set1_epi64(1), q, _mm512_set1_epi64(P as i64));
    let y = if REV { y } else { mul(y, w, q) };
    let a = reduce(_mm512_add_epi64(x, y));
    let b = reduce(_mm512_add_epi64(_mm512_sub_epi64(x, y), twice));
    (a, if REV { mul(b, w, q) } else { b })
}

#[target_feature(enable = "avx512ifma")]
unsafe fn transform<const REV: bool>(data: &mut [u64], roots: &[u64]) {
    // In each interval [2^k, 2^(k+1)) inverse powers are the negated roots in reverse order.
    let inverse = |j: usize| (3 << j.ilog2()) - 1 - j;
    let value = |j| if REV && j > 0 { MASK - roots[inverse(j)] } else { roots[j] };
    let mut step = if REV { 1 } else { data.len() / 2 };
    while step != 0 && step < data.len() {
        if step >= 8 {
            for (j, group) in data.chunks_exact_mut(2 * step).enumerate() {
                let q = _mm512_set1_epi64(value(j) as i64);
                let (x, y) = group.split_at_mut(step);
                for (a, b) in x.chunks_exact_mut(8).zip(y.chunks_exact_mut(8)) {
                    let (a, b) = (a.as_mut_ptr().cast(), b.as_mut_ptr().cast());
                    let (u, v) = butterfly::<REV>(_mm512_loadu_si512(a), _mm512_loadu_si512(b), q);
                    _mm512_storeu_si512(a, u);
                    _mm512_storeu_si512(b, v);
                }
            }
        } else {
            // Pack eight short butterflies into two vectors, then interleave the results.
            let lanes = |f: fn(usize, usize) -> usize| _mm512_loadu_si512(core::array::from_fn::<u64, 8, _>(|i| f(i, step) as u64).as_ptr().cast());
            let left = lanes(|i, s| i / s * 2 * s + i % s);
            let right = _mm512_add_epi64(left, _mm512_set1_epi64(step as i64));
            let order = lanes(|i, s| (if REV { 7 - i } else { i }) / s);
            let first = lanes(|i, s| i / s % 2 * 8 + i / (2 * s) * s + i % s);
            let second = _mm512_add_epi64(first, _mm512_set1_epi64(4));
            let init = _mm512_loadu_si512(core::array::from_fn::<u64, 8, _>(|i| value(i / step)).as_ptr().cast());
            let count = 8 / step;
            for (j, block) in data.chunks_exact_mut(16).enumerate() {
                let p = block.as_mut_ptr();
                let x = _mm512_loadu_si512(p.cast());
                let y = _mm512_loadu_si512(p.add(8).cast());
                let q = if j == 0 { init } else {
                    let at = if REV { inverse(j * count) + 1 - count } else { j * count };
                    let q = _mm512_permutexvar_epi64(order, _mm512_loadu_si512(roots[at..at + 8].as_ptr().cast()));
                    if REV { _mm512_xor_si512(q, _mm512_set1_epi64(MASK as i64)) } else { q }
                };
                let (u, v) = butterfly::<REV>(_mm512_permutex2var_epi64(x, left, y), _mm512_permutex2var_epi64(x, right, y), q);
                _mm512_storeu_si512(p.cast(), _mm512_permutex2var_epi64(u, first, v));
                _mm512_storeu_si512(p.add(8).cast(), _mm512_permutex2var_epi64(u, second, v));
            }
        }
        step = if REV { step * 2 } else { step / 2 };
    }
}

// Fold the inverse transform's 1/n into the power. P*(2-P) = 1 mod 2^52.
#[target_feature(enable = "avx512ifma")]
unsafe fn scale(w: &mut [u64]) {
    let s = 1u64 << (52 - w.len().ilog2());
    let v = _mm512_set1_epi64(s as i64);
    let q = _mm512_set1_epi64(quotient(s) as i64);
    for block in w.chunks_exact_mut(8) {
        let p = block.as_mut_ptr().cast();
        let x = mul(_mm512_loadu_si512(p), v, q);
        let x = _mm512_min_epu64(x, _mm512_sub_epi64(x, _mm512_set1_epi64(P as i64)));
        _mm512_storeu_si512(p, _mm512_madd52lo_epu64(_mm512_setzero_si512(), x, _mm512_set1_epi64((P - 2) as i64)));
    }
}

#[target_feature(enable = "avx512ifma")]
pub(super) unsafe fn convert(base: &Radix, data: &[u8], mut powers: Vec<Vec<u64>>) -> Vec<u64> {
    let mut place = powers.pop().unwrap();
    let leaf = base.leaf << powers.len();
    let mut groups: Vec<_> = data.rchunks(leaf).map(|d| base.convert(d, &powers)).collect();
    // Split each limb so that overlaps * (chunk - 1)^2 < P, even for all-maximum digits.
    let (chunk, pieces) = if base.shift == 0 { (58 * 58, 4) } else if data.len() <= 2 << 20 { (65536, 3) } else { (4096, 4) };
    let shape = |p: &[u64]| {
        let skip = p.iter().take_while(|&&b| b == 0).count();
        (skip, ((2 * p.len() - skip) * pieces).next_power_of_two())
    };
    let size = shape(&place).1 * (groups.len().next_power_of_two() / 2);
    let roots = roots(size);
    let mut tmp = vec![0; size];
    let mut factor = vec![0; size];
    while groups.len() > 1 {
        let (skip, n) = shape(&place);
        let (buf, w) = (&mut tmp[..n], &mut factor[..n]);
        let expand = |digits: &[u64], out: &mut [u64]| {
            out[digits.len() * pieces..].fill(0);
            for (mut v, c) in digits.iter().copied().zip(out.chunks_exact_mut(pieces)) {
                for d in c { *d = v % chunk; v /= chunk; }
            }
            transform::<false>(out, &roots);
        };
        expand(&place[skip..], w);
        if groups.len() > 2 { buf.copy_from_slice(w); }
        scale(w);
        let combine = |input: &mut [u64], mut lo: Vec<u64>, start: usize| {
            for (x, y) in input.chunks_exact_mut(8).zip(w.chunks_exact(8)) {
                let q = _mm512_loadu_si512(y.as_ptr().cast());
                let one = _mm512_maskz_set1_epi64(_mm512_cmpneq_epi64_mask(q, _mm512_setzero_si512()), 1);
                let v = _mm512_madd52hi_epu64(one, q, _mm512_set1_epi64(P as i64));
                let p = x.as_mut_ptr().cast();
                _mm512_storeu_si512(p, mul(_mm512_loadu_si512(p), v, q));
            }
            transform::<true>(input, &roots);
            lo.resize(place.len() * 2, 0);
            let mut carry = 0;
            for (x, c) in lo[start..].iter_mut().zip(input.chunks_exact(pieces)) {
                let mut v = 0u128;
                for &y in c.iter().rev() { v = v * chunk as u128 + (if y >= P { y - P } else { y }) as u128; }
                carry = base.carry(v + *x as u128 + carry, x);
            }
            if carry > 0 { lo.push(carry as u64); }
            while lo.last() == Some(&0) { lo.pop(); }
            lo
        };
        let next = (groups.len() > 2).then(|| combine(buf, vec![], 2 * skip));
        let mut used = 0;
        for j in (0..groups.len()).step_by(2) {
            let lo = core::mem::take(&mut groups[j]);
            groups[used] = if let Some(hi) = groups.get(j + 1) {
                expand(hi, buf);
                combine(buf, lo, skip)
            } else { lo };
            used += 1;
        }
        groups.truncate(used);
        if let Some(p) = next { place = p; }
    }
    groups.pop().unwrap()
}
