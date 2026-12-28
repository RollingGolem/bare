//! Block integrity checks, on the original bytes.
use bare::{crc::Mode, rt};
use core::arch::x86_64::*;

#[allow(dead_code)]
#[path = "../../files/src/checksum/sha.rs"]
mod sha;

pub fn crc32(data: &[u8]) -> u32 { Mode::new(false, true).crc32b(0, data) }

pub enum Check { None, Crc32(u32), Crc64(u64), Sha256([u32; 8]) }
impl Check {
    pub fn new(id: u8) -> Option<Self> {
        Some(match id {
            0 => Self::None, 1 => Self::Crc32(0), 4 => Self::Crc64(0),
            10 => Self::Sha256(sha::IV512.map(|v| (v >> 32) as u32)),
            _ => return None,
        })
    }
    pub fn len(&self) -> usize {
        match self { Self::None => 0, Self::Crc32(_) => 4, Self::Crc64(_) => 8, Self::Sha256(_) => 32 }
    }
    pub fn update(&mut self, window: &[u8], start: usize, sent: usize) {
        let chunk = &window[start..];
        match self {
            Self::None => (),
            Self::Crc32(x) => *x = Mode::new(false, true).crc32b(*x, chunk),
            Self::Crc64(x) => *x = crc64(*x, chunk),
            // The dictionary retains the end of the last incomplete SHA block.
            Self::Sha256(h) => hash(h, &window[start - sent % 64..]),
        }
    }
    pub fn verify(self, window: &[u8], size: usize, expected: &[u8]) -> bool {
        match self {
            Self::None => expected.is_empty(),
            Self::Crc32(x) => x.to_le_bytes() == expected,
            Self::Crc64(x) => x.to_le_bytes() == expected,
            Self::Sha256(mut h) => {
                let mut last = [0; 128];
                let n = size % 64;
                let pad = if n < 56 { 64 } else { 128 };
                last[..n].copy_from_slice(&window[window.len() - n..]);
                last[n] = 128;
                last[pad - 8..pad].copy_from_slice(&(size * 8).to_be_bytes());
                hash(&mut h, &last[..pad]);
                h.map(u32::to_be_bytes).as_flattened() == expected
            }
        }
    }
}

fn hash(h: &mut [u32; 8], bytes: &[u8]) {
    if rt::cpu().sha() { unsafe { sha::sha256_ni(h, bytes) } }
    else { sha::sha256(h, bytes); }
}

const POLY: u64 = 0xc96c5795d7870f42;
const fn step(x: u64) -> u64 { (x >> 1) ^ if x & 1 == 0 { 0 } else { POLY } }
const TABLE: [u64; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < t.len() {
        let mut x = i as u64;
        let mut j = 0;
        while j < 8 { x = step(x); j += 1; }
        t[i] = x;
        i += 1;
    }
    t
};
fn tail(mut x: u64, bytes: &[u8]) -> u64 {
    for &b in bytes { x = (x >> 8) ^ TABLE[(x as u8 ^ b) as usize]; }
    x
}

fn crc64(sum: u64, bytes: &[u8]) -> u64 {
    if bytes.len() >= 64 && rt::cpu().one & 2 != 0 { !unsafe { fold(!sum, bytes) } }
    else { !tail(!sum, bytes) }
}

// Powers of x modulo the reflected polynomial, with one bit for the product's leading zero.
const fn power(mut n: usize) -> u64 {
    let mut x = 1 << 63;
    while n != 0 { x = step(x); n -= 1; }
    x
}

#[target_feature(enable = "pclmulqdq")]
unsafe fn fold(sum: u64, bytes: &[u8]) -> u64 {
    let wide = _mm_set_epi64x(const { power(511) as i64 }, const { power(575) as i64 });
    let narrow = _mm_set_epi64x(const { power(127) as i64 }, const { power(191) as i64 });
    let mul = |x, y, k| _mm_xor_si128(y, _mm_xor_si128(
        _mm_clmulepi64_si128(x, k, 0), _mm_clmulepi64_si128(x, k, 17)));
    let (chunks, rest) = bytes.as_chunks::<64>();
    let (first, chunks) = chunks.split_first().unwrap();
    let vectors = |b: &[u8; 64]| core::mem::transmute::<[u8; 64], [__m128i; 4]>(*b);
    let [mut a, mut b, mut c, mut d] = vectors(first);
    a = _mm_xor_si128(a, _mm_cvtsi64_si128(sum as i64));
    for block in chunks {
        let [e, f, g, h] = vectors(block);
        a = mul(a, e, wide);
        b = mul(b, f, wide);
        c = mul(c, g, wide);
        d = mul(d, h, wide);
    }
    let x = mul(mul(mul(a, b, narrow), c, narrow), d, narrow);
    tail(tail(0, &core::mem::transmute::<__m128i, [u8; 16]>(x)), rest)
}
