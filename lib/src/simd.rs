//! Fixed-size vector transfers. The caller proves CPU support, the array proves the extent.
#![forbid(unsafe_code)]
use core::arch::x86_64::*;

#[inline]
#[target_feature(enable = "sse2")]
pub fn load16(a: &[u8; 16]) -> __m128i {
    let n = u128::from_le_bytes(*a);
    _mm_set_epi64x((n >> 64) as i64, n as i64)
}
#[inline]
#[target_feature(enable = "sse2")]
pub fn bytes16(x: __m128i) -> [u8; 16] {
    let lo = _mm_cvtsi128_si64(x) as u64;
    let hi = _mm_cvtsi128_si64(_mm_srli_si128::<8>(x)) as u64;
    ((hi as u128) << 64 | lo as u128).to_le_bytes()
}
#[inline]
#[target_feature(enable = "sse2")]
pub fn shorts(&[a,b,c,d,e,f,g,h]: &[i16; 8]) -> __m128i {
    _mm_setr_epi16(a,b,c,d,e,f,g,h)
}
#[inline]
#[target_feature(enable = "avx2")]
pub fn load32(a: &[u8; 32]) -> __m256i {
    let [a,b,c,d] = a.as_chunks::<8>().0.first_chunk::<4>().unwrap().map(i64::from_le_bytes);
    _mm256_set_epi64x(d,c,b,a)
}
#[inline]
#[target_feature(enable = "avx2")]
pub fn bytes32(x: __m256i) -> [u8; 32] {
    let mut out = [0; 32];
    let parts = out.as_chunks_mut::<16>().0;
    parts[0] = bytes16(_mm256_castsi256_si128(x));
    parts[1] = bytes16(_mm256_extracti128_si256::<1>(x));
    out
}
#[inline]
#[target_feature(enable = "avx512f")]
pub fn load64(a: &[u8; 64]) -> __m512i {
    lanes64(&a.as_chunks::<8>().0.first_chunk::<8>().unwrap().map(u64::from_le_bytes))
}
#[inline]
#[target_feature(enable = "avx512f")]
pub fn lanes64(&[a,b,c,d,e,f,g,h]: &[u64; 8]) -> __m512i {
    _mm512_set_epi64(h as i64,g as i64,f as i64,e as i64,d as i64,c as i64,b as i64,a as i64)
}
#[inline]
#[target_feature(enable = "avx512f")]
pub fn words64(x: __m512i) -> [u64; 8] {
    let lo = _mm512_castsi512_si256(x);
    let hi = _mm512_extracti64x4_epi64::<1>(x);
    [_mm256_extract_epi64::<0>(lo) as u64, _mm256_extract_epi64::<1>(lo) as u64,
     _mm256_extract_epi64::<2>(lo) as u64, _mm256_extract_epi64::<3>(lo) as u64,
     _mm256_extract_epi64::<0>(hi) as u64, _mm256_extract_epi64::<1>(hi) as u64,
     _mm256_extract_epi64::<2>(hi) as u64, _mm256_extract_epi64::<3>(hi) as u64]
}
#[inline]
#[target_feature(enable = "avx512f")]
pub fn quarters(x: __m512i) -> [__m128i; 4] {
    [_mm512_castsi512_si128(x), _mm512_extracti32x4_epi32::<1>(x),
     _mm512_extracti32x4_epi32::<2>(x), _mm512_extracti32x4_epi32::<3>(x)]
}
#[inline]
#[target_feature(enable = "avx512f")]
pub fn bytes64(x: __m512i) -> [u8; 64] {
    let mut out = [0; 64];
    let parts = out.as_chunks_mut::<32>().0;
    parts[0] = bytes32(_mm512_castsi512_si256(x));
    parts[1] = bytes32(_mm512_extracti64x4_epi64::<1>(x));
    out
}

/// A lookup in a full byte alphabet using two 128-entry shuffles.
pub struct ByteMap([__m512i; 4]);
impl ByteMap {
    #[inline]
    #[target_feature(enable = "avx512f")]
    pub fn new(map: &[u8; 256]) -> Self {
        let [a,b,c,d] = map.as_chunks::<64>().0.first_chunk::<4>().unwrap();
        Self([load64(a), load64(b), load64(c), load64(d)])
    }
    #[inline]
    #[target_feature(enable = "avx512vbmi,avx512bw")]
    pub fn apply(&self, x: __m512i) -> __m512i {
        let [a,b,c,d] = self.0;
        _mm512_mask_blend_epi8(_mm512_movepi8_mask(x), _mm512_permutex2var_epi8(a, x, b), _mm512_permutex2var_epi8(c, x, d))
    }
}
