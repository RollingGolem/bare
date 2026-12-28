use core::arch::x86_64::*;

pub(super) fn bsd(mut sum: u16, bytes: &[u8]) -> u16 {
    for &b in bytes { sum = sum.rotate_right(1).wrapping_add(b as u16); }
    sum
}
pub(super) fn sysv(bytes: &[u8]) -> u32 {
    unsafe {
        let mut v = _mm_setzero_si128();
        let mut parts = bytes.chunks_exact(16);
        for p in &mut parts { v = _mm_add_epi64(v, _mm_sad_epu8(_mm_loadu_si128(p.as_ptr().cast()), _mm_setzero_si128())); }
        let [a, b]: [u64; 2] = core::mem::transmute(v);
        parts.remainder().iter().fold((a + b) as u32, |s, &b| s + b as u32)
    }
}

const fn bit(x: u32) -> u32 { (x << 1) ^ if x >> 31 == 0 { 0 } else { 0x04c11db7 } }
const TABLE: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut x = (i as u32) << 24;
        let mut j = 0;
        while j < 8 { x = bit(x); j += 1; }
        t[i] = x;
        i += 1;
    }
    t
};
pub(super) fn tail(mut sum: u32, bytes: &[u8], reflect: bool) -> u32 {
    for &b in bytes {
        let x = if reflect { b.reverse_bits() } else { b };
        sum = (sum << 8) ^ TABLE[((sum >> 24) as u8 ^ x) as usize];
    }
    sum
}

// x^n modulo the Ethernet polynomial. Fold each half a whole stride ahead.
const fn power(n: usize) -> u64 {
    let (mut x, mut i) = (1, 0);
    while i < n { x = bit(x); i += 1; }
    x as u64
}
const fn factors(n: usize, reflect: bool) -> [u64; 2] {
    if reflect { [power(n + 63).reverse_bits(), power(n - 1).reverse_bits()] }
    else { [power(n), power(n + 64)] }
}

#[target_feature(enable = "ssse3,pclmulqdq")]
unsafe fn fold(a: __m128i, b: __m128i, k: __m128i) -> __m128i {
    _mm_xor_si128(b, _mm_xor_si128(_mm_clmulepi64_si128(a, k, 0), _mm_clmulepi64_si128(a, k, 17)))
}
#[target_feature(enable = "ssse3,pclmulqdq")]
unsafe fn narrow<const REFLECT: bool>(sum: u32, bytes: &[u8]) -> u32 {
    let flip = _mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f);
    let load = |p: &[u8], i| {
        let x = _mm_loadu_si128(p.as_ptr().add(i).cast());
        if REFLECT { x } else { _mm_shuffle_epi8(x, flip) }
    };
    let k: __m128i = core::mem::transmute(const { factors(512, REFLECT) });
    let mut parts = bytes.chunks_exact(64);
    let first = parts.next().unwrap();
    let init = if REFLECT { _mm_cvtsi32_si128(sum.reverse_bits() as i32) } else { _mm_set_epi32(sum as i32, 0, 0, 0) };
    let mut a = _mm_xor_si128(init, load(first, 0));
    let (mut b, mut c, mut d) = (load(first, 16), load(first, 32), load(first, 48));
    for p in &mut parts {
        a = fold(a, load(p, 0), k);
        b = fold(b, load(p, 16), k);
        c = fold(c, load(p, 32), k);
        d = fold(d, load(p, 48), k);
    }
    finish::<REFLECT>([a, b, c, d], parts.remainder())
}
#[target_feature(enable = "ssse3,pclmulqdq")]
unsafe fn finish<const REFLECT: bool>([a, b, c, d]: [__m128i; 4], rest: &[u8]) -> u32 {
    let k: __m128i = core::mem::transmute(const { factors(128, REFLECT) });
    let mut x = fold(fold(fold(a, b, k), c, k), d, k);
    let mut parts = rest.chunks_exact(16);
    for p in &mut parts {
        let y = _mm_loadu_si128(p.as_ptr().cast());
        let flip = _mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f);
        x = fold(x, if REFLECT { y } else { _mm_shuffle_epi8(y, flip) }, k);
    }
    let v: u128 = core::mem::transmute(x);
    let last = if REFLECT { v.to_le_bytes() } else { v.to_be_bytes() };
    tail(tail(0, &last, REFLECT), parts.remainder(), REFLECT)
}
#[target_feature(enable = "ssse3,pclmulqdq,avx512f,avx512bw,vpclmulqdq")]
unsafe fn wide(sum: u32, bytes: &[u8]) -> u32 {
    let flip = _mm512_broadcast_i32x4(_mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f));
    let load = |p: &[u8], i| _mm512_shuffle_epi8(_mm512_loadu_si512(p.as_ptr().add(i).cast()), flip);
    let step = |a, b, k| _mm512_ternarylogic_epi32(b, _mm512_clmulepi64_epi128(a, k, 0), _mm512_clmulepi64_epi128(a, k, 17), 0x96);
    let k = _mm512_broadcast_i32x4(core::mem::transmute(const { factors(2048, false) }));
    let mut parts = bytes.chunks_exact(256);
    let first = parts.next().unwrap();
    let mut a = _mm512_xor_si512(_mm512_zextsi128_si512(_mm_set_epi32(sum as i32, 0, 0, 0)), load(first, 0));
    let (mut b, mut c, mut d) = (load(first, 64), load(first, 128), load(first, 192));
    for p in &mut parts {
        a = step(a, load(p, 0), k);
        b = step(b, load(p, 64), k);
        c = step(c, load(p, 128), k);
        d = step(d, load(p, 192), k);
    }
    let k = _mm512_broadcast_i32x4(core::mem::transmute(const { factors(512, false) }));
    let x = step(step(step(a, b, k), c, k), d, k);
    finish::<false>(core::mem::transmute(x), parts.remainder())
}
pub(super) fn update(sum: u32, data: &[u8], reflect: bool, pclmul: bool, avx512: bool) -> u32 {
    if !pclmul || data.len() < 64 { return tail(sum, data, reflect); }
    unsafe {
        if reflect { narrow::<true>(sum, data) }
        else if avx512 && data.len() >= 256 { wide(sum, data) }
        else { narrow::<false>(sum, data) }
    }
}
