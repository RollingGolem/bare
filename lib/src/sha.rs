// SHA-1, SHA-2 (FIPS 180-4) and SM3.
use core::arch::x86_64::*;
use crate::simd;

pub const IV1: [u32; 8] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0, 0, 0, 0];
pub const IV384: [u64; 8] = [
    0xcbbb9d5dc1059ed8, 0x629a292a367cd507, 0x9159015a3070dd17, 0x152fecd8f70e5939,
    0x67332667ffc00b31, 0x8eb44a8768581511, 0xdb0c2e0d64f98fa7, 0x47b5481dbefa4fa4,
];
pub const IV512: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];
const K: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
    0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
    0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
    0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
    0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
    0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
    0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
    0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
    0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
    0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
    0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];

const K256: [u32; 64] = {
    let mut t = [0; 64];
    let mut i = 0;
    while i < 64 { t[i] = (K[i] >> 32) as u32; i += 1; }
    t
};

#[inline]
#[target_feature(enable = "sse4.1")]
fn words(x: __m128i) -> [u32; 4] {
    [_mm_extract_epi32::<0>(x) as u32, _mm_extract_epi32::<1>(x) as u32,
     _mm_extract_epi32::<2>(x) as u32, _mm_extract_epi32::<3>(x) as u32]
}

/// Keeping all four message vectors in registers lets the processor prepare words ahead of the rounds.
#[target_feature(enable = "sha,ssse3,sse4.1")]
fn sha256_ni(h: &mut [u32; 8], data: &[u8]) {
    let flip = _mm_set_epi64x(0x0c0d0e0f08090a0b, 0x0405060700010203);
    let mut abef = _mm_set_epi32(h[0] as i32, h[1] as i32, h[4] as i32, h[5] as i32);
    let mut cdgh = _mm_set_epi32(h[2] as i32, h[3] as i32, h[6] as i32, h[7] as i32);
    for block in data.as_chunks::<64>().0 {
        let (x, y) = (abef, cdgh);
        let mut m = [_mm_setzero_si128(); 4];
        macro_rules! rounds {
            ($($i:expr),*) => { $({
                const J: usize = $i % 4;
                if $i < 4 {
                    m[J] = _mm_shuffle_epi8(simd::load16(&block.as_chunks::<16>().0[J]), flip);
                } else {
                    let a = _mm_sha256msg1_epu32(m[J], m[(J + 1) % 4]);
                    let b = _mm_alignr_epi8(m[(J + 3) % 4], m[(J + 2) % 4], 4);
                    m[J] = _mm_sha256msg2_epu32(_mm_add_epi32(a, b), m[(J + 3) % 4]);
                }
                let [a,b,c,d] = K256.as_chunks::<4>().0[$i];
                let k = _mm_add_epi32(m[J], _mm_setr_epi32(a as i32, b as i32, c as i32, d as i32));
                cdgh = _mm_sha256rnds2_epu32(cdgh, abef, k);
                abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_shuffle_epi32(k, 0x0e));
            })* };
        }
        rounds!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
        abef = _mm_add_epi32(abef, x);
        cdgh = _mm_add_epi32(cdgh, y);
    }
    let [f, e, b, a] = words(abef);
    let [hh, g, d, c] = words(cdgh);
    *h = [a, b, c, d, e, f, g, hh];
}

#[target_feature(enable = "sha,ssse3,sse4.1")]
fn sha1_ni(h: &mut [u32; 8], data: &[u8]) {
    let flip = _mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f);
    let mut abcd = _mm_set_epi32(h[0] as i32, h[1] as i32, h[2] as i32, h[3] as i32);
    let mut e = _mm_set_epi32(h[4] as i32, 0, 0, 0);
    for block in data.as_chunks::<64>().0 {
        let (x, y) = (abcd, e);
        let mut m = [_mm_setzero_si128(); 4];
        macro_rules! rounds {
            ($($i:expr),*) => { $({
                const J: usize = $i % 4;
                if $i < 4 {
                    m[J] = _mm_shuffle_epi8(simd::load16(&block.as_chunks::<16>().0[J]), flip);
                } else {
                    let t = _mm_sha1msg1_epu32(m[J], m[(J + 1) % 4]);
                    m[J] = _mm_sha1msg2_epu32(_mm_xor_si128(t, m[(J + 2) % 4]), m[(J + 3) % 4]);
                }
                let w = if $i == 0 { _mm_add_epi32(e, m[J]) } else { _mm_sha1nexte_epu32(e, m[J]) };
                e = abcd;
                abcd = _mm_sha1rnds4_epu32(abcd, w, $i / 5);
            })* };
        }
        rounds!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19);
        abcd = _mm_add_epi32(abcd, x);
        e = _mm_sha1nexte_epu32(e, y);
    }
    h[..4].copy_from_slice(&words(_mm_shuffle_epi32(abcd, 0x1b)));
    h[4] = _mm_extract_epi32(e, 3) as u32;
}

fn initial(block: &[u8; 64], w: &mut [u32]) {
    for (word, &bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) { *word = u32::from_be_bytes(bytes); }
}
#[expect(unsafe_code, reason = "dispatch after checking SHA, SSSE3 and SSE4.1")]
pub fn sha1(state: &mut [u32; 8], data: &[u8]) {
    if crate::rt::cpu().sha() { unsafe { sha1_ni(state, data) } return; }
    for block in data.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        initial(block, &mut w);
        for i in 16..80 { w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1); }
        let [mut a, mut b, mut c, mut d, mut e, ..] = *state;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => (b & c | !b & d, 0x5a827999),
                20..40 => (b ^ c ^ d, 0x6ed9eba1),
                40..60 => (b & c | (b ^ c) & d, 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
            (a, b, c, d, e) = (t, a, b.rotate_left(30), c, d);
        }
        for (x, y) in state.iter_mut().zip([a, b, c, d, e]) { *x = x.wrapping_add(y); }
    }
}

macro_rules! sha2 {
    ($vis:vis $name:ident, $word:ty, $k:ident, $p:expr,$q:expr,$r:expr, $s:expr,$t:expr,$u:expr, $a:expr,$b:expr,$c:expr, $d:expr,$e:expr,$f:expr) => {
        $vis fn $name(state: &mut [$word; 8], data: &[u8]) {
            const SIZE: usize = core::mem::size_of::<$word>();
            for block in data.as_chunks::<{ SIZE * 16 }>().0 {
                let mut w = [0 as $word; $k.len()];
                for (word, &bytes) in w.iter_mut().zip(block.as_chunks::<SIZE>().0) { *word = <$word>::from_be_bytes(bytes); }
                for i in 16..w.len() {
                    let (x, y) = (w[i - 15], w[i - 2]);
                    let s0 = x.rotate_right($p) ^ x.rotate_right($q) ^ (x >> $r);
                    let s1 = y.rotate_right($s) ^ y.rotate_right($t) ^ (y >> $u);
                    w[i] = w[i - 16].wrapping_add(w[i - 7]).wrapping_add(s0).wrapping_add(s1);
                }
                let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
                for i in 0..w.len() {
                    let s0 = a.rotate_right($a) ^ a.rotate_right($b) ^ a.rotate_right($c);
                    let s1 = e.rotate_right($d) ^ e.rotate_right($e) ^ e.rotate_right($f);
                    let t1 = h.wrapping_add(w[i]).wrapping_add($k[i]).wrapping_add(s1).wrapping_add(e & f ^ !e & g);
                    let t2 = s0.wrapping_add(b ^ ((a ^ b) & (b ^ c)));
                    (a, b, c, d, e, f, g, h) = (t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g);
                }
                for (x, y) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) { *x = x.wrapping_add(y); }
            }
        }
    }
}
#[expect(unsafe_code, reason = "dispatch after checking SHA, SSSE3 and SSE4.1")]
pub fn sha256(state: &mut [u32; 8], data: &[u8]) {
    if crate::rt::cpu().sha() { unsafe { sha256_ni(state, data) } } else { sha256_soft(state, data); }
}
sha2!(sha256_soft, u32, K256, 7,18,3, 17,19,10, 2,13,22, 6,11,25);
sha2!(pub sha512, u64, K, 1,8,7, 19,61,6, 28,34,39, 14,18,41);

pub fn sm3(state: &mut [u32; 8], data: &[u8]) {
    for block in data.as_chunks::<64>().0 {
        let mut w = [0u32; 68];
        initial(block, &mut w);
        for i in 16..68 {
            let x = w[i - 16] ^ w[i - 9] ^ w[i - 3].rotate_left(15);
            w[i] = x ^ x.rotate_left(15) ^ x.rotate_left(23) ^ w[i - 13].rotate_left(7) ^ w[i - 6];
        }
        sm3_rounds(state, |i| w[i]);
    }
}

#[inline(always)]
fn sm3_rounds(state: &mut [u32; 8], word: impl Fn(usize) -> u32) {
    const T: [u32; 64] = {
        let mut t = [0; 64];
        let mut i = 0;
        while i < 64 { t[i] = (if i < 16 { 0x79cc4519u32 } else { 0x7a879d8a }).rotate_left(i as u32); i += 1; }
        t
    };
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    macro_rules! four {
        ($i:expr, $early:expr, $($j:expr),*) => { $({
            let i = $i + $j;
            let (ff, gg) = if $early { (a ^ b ^ c, e ^ f ^ g) } else { (b ^ (a ^ b) & (b ^ c), e & f | !e & g) };
            let r = a.rotate_left(12);
            let ss = r.wrapping_add(e.wrapping_add(T[i])).rotate_left(7);
            let x = ff.wrapping_add(d).wrapping_add(word(i) ^ word(i + 4)).wrapping_add(ss ^ r);
            let y = gg.wrapping_add(h).wrapping_add(word(i)).wrapping_add(ss);
            (a, b, c, d) = (x, a, b.rotate_left(9), c);
            (e, f, g, h) = (y ^ y.rotate_left(9) ^ y.rotate_left(17), e, f.rotate_left(19), g);
        })* };
    }
    for i in (0..16).step_by(4) { four!(i, true, 0, 1, 2, 3); }
    for i in (16..64).step_by(4) { four!(i, false, 0, 1, 2, 3); }
    *state = [state[0] ^ a, state[1] ^ b, state[2] ^ c, state[3] ^ d, state[4] ^ e, state[5] ^ f, state[6] ^ g, state[7] ^ h];
}

#[target_feature(enable = "bmi1,bmi2,avx512f,avx512bw")]
pub fn sm3_wide(state: &mut [u32; 8], data: &[u8]) {
    let (groups, rest) = data.as_chunks::<1024>();
    let flip = _mm512_broadcast_i32x4(_mm_set_epi64x(0x0c0d0e0f08090a0b, 0x0405060700010203));
    let mut w = [[0u8; 64]; 68];
    for group in groups {
        for (i, slot) in w[..16].iter_mut().enumerate() {
            let rows = group.as_chunks::<64>().0;
            let col = |j: usize| i32::from_le_bytes(rows[j].as_chunks::<4>().0[i]);
            let v = _mm512_setr_epi32(col(0), col(1), col(2), col(3), col(4), col(5), col(6), col(7),
                                      col(8), col(9), col(10), col(11), col(12), col(13), col(14), col(15));
            *slot = simd::bytes64(_mm512_shuffle_epi8(v, flip));
        }
        for i in 16..68 {
            let load = |n: usize| simd::load64(&w[i - n]);
            let t = _mm512_ternarylogic_epi32(load(16), load(9), _mm512_rol_epi32(load(3), 15), 0x96);
            let x = _mm512_ternarylogic_epi32(t, _mm512_rol_epi32(t, 15), _mm512_rol_epi32(t, 23), 0x96);
            w[i] = simd::bytes64(_mm512_ternarylogic_epi32(x, _mm512_rol_epi32(load(13), 7), load(6), 0x96));
        }
        for lane in 0..16 { sm3_rounds(state, |i| u32::from_le_bytes(w[i].as_chunks::<4>().0[lane])); }
    }
    sm3(state, rest);
}

// Transpose eight 128-byte blocks into the first sixteen schedule vectors.
#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw")]
fn seed(group: &[u8; 1024], w: &mut [[u64; 8]; 80]) {
    let flip = _mm512_broadcast_i32x4(_mm_set_epi64x(0x08090a0b0c0d0e0f, 0x0001020304050607));
    for half in 0..2 {
        let load = |row: usize| _mm512_shuffle_epi8(simd::load64(&group.as_chunks::<64>().0[2 * row + half]), flip);
        let pair = |i| {
            let (a, b) = (load(i), load(i + 1));
            (_mm512_unpacklo_epi64(a, b), _mm512_unpackhi_epi64(a, b))
        };
        let ((a, b), (c, d), (e, f), (g, h)) = (pair(0), pair(2), pair(4), pair(6));
        macro_rules! columns {
            ($col:expr, $x:expr, $y:expr, $z:expr, $t:expr, $sh:expr) => {{
                let p = _mm512_shuffle_i64x2($x, $y, $sh);
                let q = _mm512_shuffle_i64x2($z, $t, $sh);
                w[half * 8 + $col] = simd::words64(_mm512_shuffle_i64x2(p, q, 0x88));
                w[half * 8 + $col + 4] = simd::words64(_mm512_shuffle_i64x2(p, q, 0xdd));
            }}
        }
        columns!(0, a, c, e, g, 0x88);
        columns!(1, b, d, f, h, 0x88);
        columns!(2, a, c, e, g, 0xdd);
        columns!(3, b, d, f, h, 0xdd);
    }
}

// One vector of the next group's schedule per eight scalar rounds of this one.
#[target_feature(enable = "bmi1,bmi2,avx512f,avx512bw")]
pub fn sha512_wide(state: &mut [u64; 8], data: &[u8]) {
    let (groups, rest) = data.as_chunks::<1024>();
    let (mut packed, mut next) = (&mut [[0u64; 8]; 80], &mut [[0u64; 8]; 80]);
    let advance = |w: &mut [[u64; 8]; 80], i: usize| {
        if i < 64 {
            let (x, y) = (simd::lanes64(&w[i + 1]), simd::lanes64(&w[i + 14]));
            let s0 = _mm512_ternarylogic_epi64(_mm512_ror_epi64(x, 1), _mm512_ror_epi64(x, 8), _mm512_srli_epi64(x, 7), 0x96);
            let s1 = _mm512_ternarylogic_epi64(_mm512_ror_epi64(y, 19), _mm512_ror_epi64(y, 61), _mm512_srli_epi64(y, 6), 0x96);
            let prior = _mm512_add_epi64(simd::lanes64(&w[i]), simd::lanes64(&w[i + 9]));
            w[i + 16] = simd::words64(_mm512_add_epi64(prior, _mm512_add_epi64(s0, s1)));
        }
        w[i] = simd::words64(_mm512_add_epi64(simd::lanes64(&w[i]), _mm512_set1_epi64(K[i] as i64)));
    };
    let mut digest = *state;
    let mut groups = groups.iter();
    let Some(first) = groups.next() else { return sha512(state, rest) };
    seed(first, packed);
    for i in 0..80 { advance(packed, i); }
    loop {
        let group = groups.next();
        if let Some(group) = group { seed(group, next); }
        for lane in 0..8 {
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = digest;
            // Reuse a ^ b as b ^ c for the next majority function.
            let mut bc = b ^ c;
            for (i, words) in packed.as_chunks::<8>().0.iter().enumerate() {
                advance(next, lane * 10 + i);
                macro_rules! rounds {
                    ($($i:expr),*) => { $({
                        let ab: u64;
                        #[expect(unsafe_code, reason = "register-only BMI2 schedule avoids spills in the eight-round loop")]
                        unsafe { core::arch::asm!(
                            "mov {x}, {f}", "xor {x}, {g}", "and {x}, {e}",
                            "xor {x}, {g}", "add {h}, {x}",
                            "rorx {x}, {e}, 14", "rorx {y}, {e}, 18", "xor {x}, {y}", "rorx {y}, {e}, 41", "xor {x}, {y}",
                            "add {h}, {x}",
                            "rorx {x}, {a}, 28", "rorx {y}, {a}, 34", "xor {x}, {y}", "rorx {y}, {a}, 39", "xor {x}, {y}",
                            "mov {y}, {a}", "xor {y}, {b}", "and {bc}, {y}", "xor {bc}, {b}",
                            "add {bc}, {x}", "add {d}, {h}", "add {h}, {bc}",
                            a = in(reg) a, b = in(reg) b, d = inout(reg) d,
                            e = in(reg) e, f = in(reg) f, g = in(reg) g, h = inout(reg) h.wrapping_add(words[$i][lane]) => h,
                            bc = inout(reg) bc => _, x = out(reg) _, y = out(reg) ab,
                            options(nostack, nomem, pure)); }
                        (a, b, c, d, e, f, g, h, bc) = (h, a, b, c, d, e, f, g, ab);
                    })* };
                }
                rounds!(0, 1, 2, 3, 4, 5, 6, 7);
            }
            digest = [a.wrapping_add(digest[0]), b.wrapping_add(digest[1]), c.wrapping_add(digest[2]), d.wrapping_add(digest[3]),
                      e.wrapping_add(digest[4]), f.wrapping_add(digest[5]), g.wrapping_add(digest[6]), h.wrapping_add(digest[7])];
        }
        if group.is_none() { break; }
        core::mem::swap(&mut packed, &mut next);
    }
    *state = digest;
    sha512(state, rest);
}
