use core::arch::x86_64::*;

pub(super) fn bsd(mut sum: u16, bytes: &[u8]) -> u16 {
    for &b in bytes { sum = sum.rotate_right(1).wrapping_add(b as u16); }
    sum
}
pub(super) fn sysv(bytes: &[u8]) -> u32 {
    unsafe {
        let mut v = _mm_setzero_si128();
        let (parts, rest) = bytes.as_chunks::<16>();
        for p in parts { v = _mm_add_epi64(v, _mm_sad_epu8(_mm_loadu_si128(p.as_ptr().cast()), _mm_setzero_si128())); }
        let [a, b]: [u64; 2] = core::mem::transmute(v);
        rest.iter().fold((a + b) as u32, |s, &b| s + b as u32)
    }
}

#[target_feature(enable = "avx512f,avx512bw")]
pub(super) unsafe fn sysv_wide(bytes: &[u8]) -> u32 {
    let mut v = _mm512_setzero_si512();
    let (parts, rest) = bytes.as_chunks::<64>();
    for p in parts {
        v = _mm512_add_epi64(v, _mm512_sad_epu8(_mm512_loadu_si512(p.as_ptr().cast()), _mm512_setzero_si512()));
    }
    _mm512_reduce_add_epi64(v) as u32 + sysv(rest)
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
const fn factors(n: usize, reflect: bool) -> __m128i {
    let k = if reflect { [power(n + 63).reverse_bits(), power(n - 1).reverse_bits()] }
    else { [power(n), power(n + 64)] };
    unsafe { core::mem::transmute::<[u64; 2], __m128i>(k) }
}

#[target_feature(enable = "ssse3,pclmulqdq")]
unsafe fn fold(a: __m128i, b: __m128i, k: __m128i) -> __m128i {
    _mm_xor_si128(b, _mm_xor_si128(_mm_clmulepi64_si128(a, k, 0), _mm_clmulepi64_si128(a, k, 17)))
}
macro_rules! fold4 {
    ($bytes:ident, $width:expr, $init:expr, $k:ident, $load:ident, $step:ident, $xor:ident) => {{
        let (parts, rest) = $bytes.as_chunks::<{4 * $width}>();
        let (first, parts) = parts.split_first().unwrap();
        let mut a = $xor($init, $load(first, 0));
        let (mut b, mut c, mut d) = ($load(first, $width), $load(first, 2 * $width), $load(first, 3 * $width));
        for p in parts {
            a = $step(a, $load(p, 0), $k);
            b = $step(b, $load(p, $width), $k);
            c = $step(c, $load(p, 2 * $width), $k);
            d = $step(d, $load(p, 3 * $width), $k);
        }
        (a, b, c, d, rest)
    }}
}
unsafe fn init<const REFLECT: bool>(sum: u32) -> __m128i {
    if REFLECT { _mm_cvtsi32_si128(sum.reverse_bits() as i32) } else { _mm_set_epi32(sum as i32, 0, 0, 0) }
}
#[target_feature(enable = "ssse3,pclmulqdq")]
unsafe fn narrow<const REFLECT: bool>(sum: u32, bytes: &[u8]) -> u32 {
    let flip = _mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f);
    let load = |p: &[u8], i| {
        let x = _mm_loadu_si128(p.as_ptr().add(i).cast());
        if REFLECT { x } else { _mm_shuffle_epi8(x, flip) }
    };
    let k: __m128i = const { factors(512, REFLECT) };
    let (a, b, c, d, rest) = fold4!(bytes, 16, init::<REFLECT>(sum), k, load, fold, _mm_xor_si128);
    finish::<REFLECT>([a, b, c, d], rest)
}
#[target_feature(enable = "ssse3,pclmulqdq")]
unsafe fn finish<const REFLECT: bool>([a, b, c, d]: [__m128i; 4], rest: &[u8]) -> u32 {
    let k: __m128i = const { factors(128, REFLECT) };
    let mut x = fold(fold(fold(a, b, k), c, k), d, k);
    let (parts, rest) = rest.as_chunks::<16>();
    for p in parts {
        let y = _mm_loadu_si128(p.as_ptr().cast());
        let flip = _mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f);
        x = fold(x, if REFLECT { y } else { _mm_shuffle_epi8(y, flip) }, k);
    }
    let v: u128 = core::mem::transmute(x);
    let last = if REFLECT { v.to_le_bytes() } else { v.to_be_bytes() };
    tail(tail(0, &last, REFLECT), rest, REFLECT)
}
#[target_feature(enable = "ssse3,pclmulqdq,avx2,vpclmulqdq")]
unsafe fn avx2<const REFLECT: bool>(sum: u32, bytes: &[u8]) -> u32 {
    let flip = _mm256_broadcastsi128_si256(_mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f));
    let load = |p: &[u8], i| {
        let x = _mm256_loadu_si256(p.as_ptr().add(i).cast());
        if REFLECT { x } else { _mm256_shuffle_epi8(x, flip) }
    };
    let step = |a, b, k| _mm256_xor_si256(b, _mm256_xor_si256(_mm256_clmulepi64_epi128(a, k, 0), _mm256_clmulepi64_epi128(a, k, 17)));
    let k = _mm256_broadcastsi128_si256(const { factors(1024, REFLECT) });
    let init = _mm256_zextsi128_si256(init::<REFLECT>(sum));
    let (a, b, c, d, rest) = fold4!(bytes, 32, init, k, load, step, _mm256_xor_si256);
    let k = _mm256_broadcastsi128_si256(const { factors(512, REFLECT) });
    finish::<REFLECT>(core::mem::transmute::<[__m256i; 2], [__m128i; 4]>([step(a, c, k), step(b, d, k)]), rest)
}
#[target_feature(enable = "ssse3,pclmulqdq,avx512f,avx512bw,vpclmulqdq")]
unsafe fn wide<const REFLECT: bool>(sum: u32, bytes: &[u8]) -> u32 {
    let flip = _mm512_broadcast_i32x4(_mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f));
    let load = |p: &[u8], i| {
        let x = _mm512_loadu_si512(p.as_ptr().add(i).cast());
        if REFLECT { x } else { _mm512_shuffle_epi8(x, flip) }
    };
    let step = |a, b, k| _mm512_ternarylogic_epi32(b, _mm512_clmulepi64_epi128(a, k, 0), _mm512_clmulepi64_epi128(a, k, 17), 0x96);
    let k = _mm512_broadcast_i32x4(const { factors(2048, REFLECT) });
    let init = _mm512_zextsi128_si512(init::<REFLECT>(sum));
    let (a, b, c, d, rest) = fold4!(bytes, 64, init, k, load, step, _mm512_xor_si512);
    let k = _mm512_broadcast_i32x4(const { factors(512, REFLECT) });
    let x = step(step(step(a, b, k), c, k), d, k);
    finish::<REFLECT>(core::mem::transmute::<__m512i, [__m128i; 4]>(x), rest)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode { Table, Pclmul, Avx2, Avx512 }
use Mode::*;
impl Mode {
    pub fn new(mut pclmul: bool, vector: bool, debug: bool, reflect: bool) -> Self {
        if !pclmul { return Table; }
        let mut avx512 = vector && bare::rt::has(2);
        let mut avx2 = vector && bare::rt::has(1);
        if debug {
            // GNU's CRC32B probe only tests PCLMUL. Respect explicit CPU masks in diagnostics.
            if reflect { avx512 = false; avx2 = false; }
            let options = bare::rt::getenv(b"GLIBC_TUNABLES").unwrap_or_default();
            for list in options.split(|&b| b == b':').filter_map(|s| s.strip_prefix(b"glibc.cpu.hwcaps=")) {
                for feature in list.split(|&b| b == b',') {
                    match feature {
                        b"-AVX512F" | b"-AVX512BW" => avx512 = false,
                        b"-AVX2" => avx2 = false,
                        b"-VPCLMULQDQ" => { avx512 = false; avx2 = false; }
                        b"-PCLMULQDQ" => pclmul = false,
                        _ => {}
                    }
                }
            }
        }
        if avx512 { Avx512 } else if avx2 { Avx2 } else if pclmul { Pclmul } else { Table }
    }
    pub fn debug(self, reflect: bool) {
        for (mode, name) in [(Avx512, &b"avx512"[..]), (Avx2, b"avx2"), (Pclmul, b"pclmul")] {
            if reflect && mode != Pclmul { continue; }
            if mode == self { super::say(&[b"using ", name, b" hardware support"]); break; }
            super::say(&[name, b" support not detected"]);
        }
    }
    pub fn update<const REFLECT: bool>(self, sum: u32, data: &[u8]) -> u32 {
        unsafe {
            match self {
                Avx512 if data.len() >= 256 => wide::<REFLECT>(sum, data),
                Avx2 if data.len() >= 128 => avx2::<REFLECT>(sum, data),
                _ if self != Table && data.len() >= 64 => narrow::<REFLECT>(sum, data),
                _ => tail(sum, data, REFLECT),
            }
        }
    }
}
