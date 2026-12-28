// 64 digits at a time. rt::has(2) checks both the CPU and the kernel's saved register set.
#![forbid(unsafe_code)]
use super::*;
use bare::simd::{load64, bytes32, bytes64};
use core::arch::x86_64::*;

/// Reverse each group of n bytes, spacing the groups stride bytes apart.
const fn order(n: usize, stride: usize) -> [u8; 64] {
    let mut idx = [0; 64];
    let mut i = 0;
    while i < 64 { idx[i] = (i / n * stride + n - 1 - i % n) as u8; i += 1; }
    idx
}

#[target_feature(enable = "avx512vbmi,avx512bw")]
pub(super) fn encode(s: &[u8], out: &mut [u8], code: Code) -> usize {
    let a = code.alphabet();
    let mut table = [0; 64];
    table[..a.len()].copy_from_slice(a);
    let alphabet = load64(&table);
    let mask = _mm512_set1_epi8((a.len() - 1) as i8);
    let bits = code.bits();
    let size = 8 * bits;
    let mut idx = [0u8; 64];
    // Put eight digits in each 64-bit lane, high byte first.
    for (i, b) in idx.chunks_exact_mut(8).enumerate() {
        for (j, d) in b[..bits].iter_mut().enumerate() { *d = ((i + 1) * bits - 1 - j) as u8; }
    }
    let order = load64(&idx);
    let at = if code == Lsb { 0x0706050403020100 } else { 0x0001020304050607 * bits as i64 };
    let shift = _mm512_set1_epi64(at);
    let mut i = 0;
    for block in out.as_chunks_mut::<64>().0 {
        if i + size > s.len() { break; }
        // The permutation selects only the first size bytes. Pad once at EOF.
        let data = match s[i..].first_chunk() {
            Some(b) => load64(b),
            None => { let mut b = [0; 64]; b[..size].copy_from_slice(&s[i..i+size]); load64(&b) }
        };
        let words = _mm512_permutexvar_epi8(order, data);
        let keys = _mm512_and_si512(_mm512_multishift_epi64_epi8(shift, words), mask);
        *block = bytes64(_mm512_permutexvar_epi8(keys, alphabet));
        i += size;
    }
    i
}

#[target_feature(enable = "avx512vbmi,avx512vbmi2,avx512bw,popcnt")]
pub(super) fn translate(b: &mut [u8], t: &[u8; 256]) -> (usize, usize) {
    let lo = load64(t.first_chunk().unwrap());
    let hi = load64(t[64..].first_chunk().unwrap());
    let (mut i, mut j) = (0, 0);
    while i + 64 <= b.len() {
        let x = load64(b[i..].first_chunk().unwrap());
        let d = _mm512_permutex2var_epi8(lo, x, hi);
        let d = _mm512_mask_mov_epi8(d, _mm512_movepi8_mask(x), _mm512_set1_epi8(t[128] as i8));
        let keep = _mm512_cmpneq_epi8_mask(d, _mm512_set1_epi8(SKIP as i8));
        // j never exceeds i, so the full store ends before the next load.
        let d = if keep == u64::MAX { d } else { _mm512_maskz_compress_epi8(keep, d) };
        b[j..j+64].copy_from_slice(&bytes64(d));
        i += 64;
        j += keep.count_ones() as usize;
    }
    (i, j)
}

#[target_feature(enable = "avx512vbmi,avx512bw")]
pub(super) fn decode(s: &[u8], out: &mut [u8], code: Code) -> usize {
    const TRIPLES: [u8; 64] = order(3, 4);
    const BYTES: [u8; 64] = order(8, 8);
    const FIVES: [u8; 64] = order(5, 8);
    let bits = code.bits();
    let two = _mm512_set1_epi16(256 + (1 << bits));
    let four = _mm512_set1_epi32(65536 + (1 << (bits * 2)));
    let idx = load64(if bits == 6 { &TRIPLES } else if bits == 5 { &FIVES } else { &BYTES });
    let mut i = 0;
    for block in s.as_chunks::<64>().0 {
        let d = load64(block);
        if _mm512_movepi8_mask(d) != 0 { break; } // padding or a bad digit
        let dest = &mut out[i / 8 * bits..];
        if bits == 1 {
            let d = if code == Lsb { d } else { _mm512_permutexvar_epi8(idx, d) };
            dest[..8].copy_from_slice(&_mm512_movepi8_mask(_mm512_slli_epi16::<7>(d)).to_le_bytes());
        } else {
            let pairs = _mm512_maddubs_epi16(d, two);
            if bits == 4 { dest[..32].copy_from_slice(&bytes32(_mm512_cvtepi16_epi8(pairs))); }
            else {
                let mut words = _mm512_madd_epi16(pairs, four);
                if bits == 5 { words = _mm512_or_si512(_mm512_slli_epi64::<20>(words), _mm512_srli_epi64::<32>(words)); }
                let bytes = bytes64(_mm512_permutexvar_epi8(idx, words));
                dest[..64].copy_from_slice(&bytes);
            }
        }
        i += 64;
    }
    i
}
