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
#[inline]
unsafe fn mul(x: V, v: V, q: V) -> V {
    let a = _mm512_madd52hi_epu64(_mm512_setzero_si512(), x, q);
    let b = _mm512_madd52lo_epu64(_mm512_setzero_si512(), x, v);
    _mm512_and_si512(_mm512_madd52lo_epu64(b, a, _mm512_set1_epi64(-(P as i64))), _mm512_set1_epi64(MASK as i64))
}

#[target_feature(enable = "avx512ifma")]
#[inline]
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
                let (x, y) = group.as_chunks_mut::<8>().0.split_at_mut(step / 8);
                for (a, b) in x.iter_mut().zip(y) {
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
pub(super) unsafe fn convert(base: &Radix, input: Vec<u8>, zeros: usize, mut powers: Vec<Vec<u64>>) -> Vec<u64> {
    let mut place = powers.pop().unwrap();
    let leaf = base.leaf << powers.len();
    let data = &input[zeros..];
    let mut width = place.len();
    let len = data.len();
    // Each pair of slots becomes one wider slot. The last group can be short.
    let mut src = vec![0u64; width * len.div_ceil(leaf)];
    let mut jobs: Vec<_> = src.chunks_mut(width).zip(data.rchunks(leaf)).collect();
    let per_thread = jobs.len().div_ceil(4).max(2);
    bare::thread::each(&mut jobs, per_thread, &|(dest, d)| {
        let block = base.convert(d, &powers);
        dest[..block.len()].copy_from_slice(&block);
    });
    drop(jobs);
    drop(input);
    drop(powers);
    bare::heap::trim();
    let mut dst = vec![0; src.len()];
    // A tile has at most limit/2 overlapping products. Their sum must stay below P.
    let shift = if len < 1 << 20 { 2 } else { 3 };
    let limit = ((1usize << len.ilog2()) >> shift).clamp(1 << 16, 1 << 28);
    let pieces = if base.shift != 0 && limit <= 1 << 20 { 3 } else { 4 };
    let shape = |p: &[u64]| {
        let skip = p.iter().take_while(|&&b| b == 0).count();
        (skip, ((2 * p.len() - skip) * pieces).next_power_of_two())
    };
    let size = (shape(&place).1 * (len.div_ceil(leaf).next_power_of_two() / 2)).min(limit);
    let roots = roots(size);
    let mut tmp = vec![0; size];
    let mut factor = vec![0; size];
    while width < src.len() {
        let (skip, full) = shape(&place);
        let n = full.min(size);
        let stride = if full <= size { place.len() } else { n / (pieces * 2) };
        let (buf, w) = (&mut tmp[..n], &mut factor[..n]);
        let expand = |digits: &[u64], out: &mut [u64]| {
            match (base.shift, pieces) {
                (0, _) => expand::<3364, 4>(digits, out),
                (_, 3) => expand::<65536, 3>(digits, out),
                _ => expand::<4096, 4>(digits, out),
            }
            transform::<false>(out, &roots);
        };
        let mut next = (src.len() > 2 * width).then(|| vec![0; 2 * place.len()]);
        for (pair, dest) in src.chunks(2 * width).zip(dst.chunks_mut(2 * width)) {
            let k = pair.len().min(width);
            dest[..k].copy_from_slice(&pair[..k]);
            dest[k..].fill(0);
        }
        // Transform each part of the power once for all pairs, including its own square.
        for (i, part) in place[skip..].chunks(stride).enumerate() {
            expand(part, w);
            if next.is_some() { buf.copy_from_slice(w); }
            scale(w);
            let add = |input: &mut [u64], lo: &mut [u64], limbs: usize, double: bool| {
                for (x, y) in input.chunks_exact_mut(8).zip(w.chunks_exact(8)) {
                    let q = _mm512_loadu_si512(y.as_ptr().cast());
                    let one = _mm512_maskz_set1_epi64(_mm512_cmpneq_epi64_mask(q, _mm512_setzero_si512()), 1);
                    let v = _mm512_madd52hi_epu64(one, q, _mm512_set1_epi64(P as i64));
                    let p = x.as_mut_ptr().cast();
                    _mm512_storeu_si512(p, mul(_mm512_loadu_si512(p), v, q));
                }
                transform::<true>(input, &roots);
                match (base.shift, pieces) {
                    (0, _) => add::<3364, 4>(input, lo, limbs, double),
                    (_, 3) => add::<65536, 3>(input, lo, limbs, double),
                    _ => add::<4096, 4>(input, lo, limbs, double),
                }
            };
            if let Some(out) = next.as_mut() {
                for (j, other) in place[skip..].chunks(stride).enumerate().skip(i) {
                    if i != j { expand(other, buf); }
                    add(buf, &mut out[2 * skip + (i + j) * stride..], part.len() + other.len(), i != j);
                }
            }
            for (pair, dest) in src.chunks(2 * width).zip(dst.chunks_mut(2 * width)) {
                if pair.len() <= width { break; }
                let high = &pair[width..];
                let used = high.iter().rposition(|&x| x != 0).map_or(0, |i| i + 1);
                for (j, other) in high[..used].chunks(stride).enumerate() {
                    expand(other, buf);
                    add(buf, &mut dest[skip + (i + j) * stride..], part.len() + other.len(), false);
                }
            }
        }
        core::mem::swap(&mut src, &mut dst);
        width *= 2;
        if let Some(mut p) = next {
            while p.last() == Some(&0) { p.pop(); }
            place = p;
        }
        if width * 8 >= src.len() { bare::heap::trim(); }
    }
    while src.last() == Some(&0) { src.pop(); }
    src
}

fn expand<const UNIT: u64, const PARTS: usize>(digits: &[u64], out: &mut [u64]) {
    let (filled, tail) = out.split_at_mut(digits.len() * PARTS);
    tail.fill(0);
    for (&v, c) in digits.iter().zip(filled.as_chunks_mut::<PARTS>().0) {
        let mut v = v;
        for d in c { *d = v % UNIT; v /= UNIT; }
    }
}

fn add<const UNIT: u64, const PARTS: usize>(input: &[u64], lo: &mut [u64], limbs: usize, double: bool) {
    let radix = const { (UNIT as u128).pow(PARTS as u32) };
    let (digits, tail) = lo.split_at_mut(limbs);
    let mut carry = 0;
    for (x, c) in digits.iter_mut().zip(input.as_chunks::<PARTS>().0) {
        let mut v = 0u128;
        for &y in c.iter().rev() { v = v * UNIT as u128 + (if y >= P { y - P } else { y }) as u128; }
        let sum = (v << (double as u8)) + *x as u128 + carry;
        *x = (sum % radix) as u64;
        carry = sum / radix;
    }
    for x in tail {
        if carry == 0 { break; }
        carry += *x as u128;
        *x = (carry % radix) as u64;
        carry /= radix;
    }
    debug_assert_eq!(carry, 0);
}
