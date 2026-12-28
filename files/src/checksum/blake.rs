// BLAKE2b, RFC 7693
use super::sha::IV512;
use core::arch::x86_64::*;

const SIGMA: [[u8; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

pub(super) fn blocks(h: &mut [u64; 8], data: &[u8], mut offset: u64, end: bool) {
    for block in data.as_chunks::<128>().0 {
        if !end { offset += 128; }
        let m = block.as_chunks::<8>().0;
        let mut v = [0; 16];
        v[..8].copy_from_slice(h);
        v[8..].copy_from_slice(&IV512);
        v[12] ^= offset;
        if end { v[14] = !v[14]; }
        for i in 0..12 {
            let s = &SIGMA[i % 10];
            for j in 0..8 {
                let (x, y) = (j % 4, j / 4);
                let (a, b, c, d) = (x, 4 + (x + y) % 4, 8 + (x + 2 * y) % 4, 12 + (x + 3 * y) % 4);
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(u64::from_le_bytes(m[s[2 * j] as usize]));
                v[d] = (v[d] ^ v[a]).rotate_right(32);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(24);
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(u64::from_le_bytes(m[s[2 * j + 1] as usize]));
                v[d] = (v[d] ^ v[a]).rotate_right(16);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(63);
            }
        }
        for j in 0..8 { h[j] ^= v[j] ^ v[j + 8]; }
    }
}

// Four columns at once. Two permutations of the message serve each round.
#[target_feature(enable = "avx2,avx512f,avx512vl")]
pub(super) fn simd(h: &mut [u64; 8], data: &[u8], mut offset: u64, end: bool) {
    const ORDER: [[u8; 16]; 10] = {
        let mut table = [[0; 16]; 10];
        let mut i = 0;
        while i < table.len() {
            let mut j = 0;
            while j < 16 { table[i][j] = SIGMA[i][(if j % 8 < 4 { j % 8 } else { 4 + (j + 3) % 4 }) * 2 + j / 8]; j += 1; }
            i += 1;
        }
        table
    };
    let vector = |&[a,b,c,d]: &[u64; 4]| _mm256_setr_epi64x(a as i64, b as i64, c as i64, d as i64);
    let mut low = vector(h.first_chunk().unwrap());
    let mut high = vector(h.last_chunk().unwrap());
    let iv0 = vector(IV512.first_chunk().unwrap());
    let iv1 = vector(IV512.last_chunk().unwrap());
    for block in data.as_chunks::<128>().0 {
        if !end { offset += 128; }
        let (mut a, mut b, mut c) = (low, high, iv0);
        let mut d = _mm256_xor_si256(iv1, _mm256_set_epi64x(0, -(end as i64), 0, offset as i64));
        let m0 = bare::simd::load64(block.first_chunk().unwrap());
        let m1 = bare::simd::load64(block.last_chunk().unwrap());
        macro_rules! mix {
            ($x:expr, $y:expr) => {{
                a = _mm256_add_epi64(a, _mm256_add_epi64(b, $x));
                d = _mm256_shuffle_epi32(_mm256_xor_si256(d, a), 0xb1);
                c = _mm256_add_epi64(c, d);
                b = _mm256_ror_epi64(_mm256_xor_si256(b, c), 24);
                a = _mm256_add_epi64(a, _mm256_add_epi64(b, $y));
                d = _mm256_ror_epi64(_mm256_xor_si256(d, a), 16);
                c = _mm256_add_epi64(c, d);
                b = _mm256_ror_epi64(_mm256_xor_si256(b, c), 63);
            }}
        }
        // Constant indices let LLVM schedule each permutation ahead of its round.
        let mut round = |index: usize| {
            let row = &ORDER[index];
            let msg = |i: usize| {
                let indices = _mm_cvtsi64_si128(i64::from_le_bytes(*row[i..].first_chunk().unwrap()));
                _mm512_permutex2var_epi64(m0, _mm512_cvtepu8_epi64(indices), m1)
            };
            let (x, y) = (msg(0), msg(8));
            mix!(_mm512_castsi512_si256(x), _mm512_castsi512_si256(y));
            a = _mm256_permute4x64_epi64(a, 0x93);
            c = _mm256_permute4x64_epi64(c, 0x39);
            d = _mm256_permute4x64_epi64(d, 0x4e);
            mix!(_mm512_extracti64x4_epi64(x, 1), _mm512_extracti64x4_epi64(y, 1));
            a = _mm256_permute4x64_epi64(a, 0x39);
            c = _mm256_permute4x64_epi64(c, 0x93);
            d = _mm256_permute4x64_epi64(d, 0x4e);
        };
        round(0); round(1); round(2); round(3); round(4); round(5);
        round(6); round(7); round(8); round(9); round(0); round(1);
        low = _mm256_ternarylogic_epi64(low, a, c, 0x96);
        high = _mm256_ternarylogic_epi64(high, b, d, 0x96);
    }
    for (dst, v) in h.as_chunks_mut::<4>().0.iter_mut().zip([low, high]) {
        *dst = [_mm256_extract_epi64::<0>(v) as u64, _mm256_extract_epi64::<1>(v) as u64,
                _mm256_extract_epi64::<2>(v) as u64, _mm256_extract_epi64::<3>(v) as u64];
    }
}
