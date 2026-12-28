use core::arch::x86_64::*;

pub(super) fn bsd(mut sum: u16, bytes: &[u8]) -> u16 {
    for &b in bytes { sum = sum.rotate_right(1).wrapping_add(b as u16); }
    sum
}
pub(crate) fn byte_sum(bytes: &[u8]) -> u32 {
    if bare::rt::has(2) { unsafe { wide(bytes) } } else { sysv(bytes) }
}
fn sysv(bytes: &[u8]) -> u32 {
    unsafe {
        let mut v = _mm_setzero_si128();
        let (parts, rest) = bytes.as_chunks::<16>();
        for p in parts { v = _mm_add_epi64(v, _mm_sad_epu8(_mm_loadu_si128(p.as_ptr().cast()), _mm_setzero_si128())); }
        let [a, b]: [u64; 2] = core::mem::transmute(v);
        rest.iter().fold((a + b) as u32, |s, &b| s.wrapping_add(b as u32))
    }
}

#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn wide(bytes: &[u8]) -> u32 {
    let mut v = _mm512_setzero_si512();
    let (parts, rest) = bytes.as_chunks::<64>();
    for p in parts {
        v = _mm512_add_epi64(v, _mm512_sad_epu8(_mm512_loadu_si512(p.as_ptr().cast()), _mm512_setzero_si512()));
    }
    (_mm512_reduce_add_epi64(v) as u32).wrapping_add(sysv(rest))
}
