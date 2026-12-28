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
    let [a,b,c,d,e,f,g,h] = a.as_chunks::<8>().0.first_chunk::<8>().unwrap().map(i64::from_le_bytes);
    _mm512_set_epi64(h,g,f,e,d,c,b,a)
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
