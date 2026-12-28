// Keccak-f[1600], FIPS 202.
const RC: [u64; 24] = {
    let mut t = [0; 24];
    let (mut i, mut r) = (0, 1u8);
    while i < 24 {
        let mut j = 0;
        while j < 7 {
            t[i] |= (r as u64 & 1) << ((1 << j) - 1);
            r = (r << 1) ^ if r & 128 == 0 { 0 } else { 0x71 };
            j += 1;
        }
        i += 1;
    }
    t
};
const ROT: [u32; 25] = [0, 1, 62, 28, 27, 36, 44, 6, 55, 20, 3, 10, 43, 25, 39, 41, 45, 15, 21, 8, 18, 2, 61, 56, 14];

pub(super) fn blocks(a: &mut [u64; 25], data: &[u8], size: usize) {
    for block in data.chunks_exact(size) {
        for (x, word) in a.iter_mut().zip(block.chunks_exact(8)) { *x ^= u64::from_le_bytes(word.try_into().unwrap()); }
        for &rc in &RC {
            let parity = |x: usize| a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20];
            let c = [parity(0), parity(1), parity(2), parity(3), parity(4)];
            let lane = |x: usize, y: usize| {
                let col = (x + 3 * y) % 5;
                let i = col + 5 * x;
                (a[i] ^ c[(col + 4) % 5] ^ c[(col + 1) % 5].rotate_left(1)).rotate_left(ROT[i])
            };
            let mut next = [0; 25];
            macro_rules! row {
                ($y:expr) => {{
                    let (p, q, r, s, t) = (lane(0, $y), lane(1, $y), lane(2, $y), lane(3, $y), lane(4, $y));
                    next[$y * 5..$y * 5 + 5].copy_from_slice(&[p ^ !q & r, q ^ !r & s, r ^ !s & t, s ^ !t & p, t ^ !p & q]);
                }}
            }
            row!(0); row!(1); row!(2); row!(3); row!(4);
            next[0] ^= rc;
            *a = next;
        }
    }
}

// One lane per register. This leaves the permutation in the register allocation.
#[target_feature(enable = "avx512f,avx512vl")]
pub(super) unsafe fn wide(state: &mut [u64; 25], data: &[u8], size: usize) {
    use core::arch::x86_64::*;
    let mut a = [_mm_setzero_si128(); 25];
    for i in 0..25 { a[i] = _mm_cvtsi64_si128(state[i] as i64); }
    for block in data.chunks_exact(size) {
        for (x, word) in a.iter_mut().zip(block.chunks_exact(8)) { *x = _mm_xor_si128(*x, _mm_loadl_epi64(word.as_ptr().cast())); }
        for &rc in &RC {
            macro_rules! parity {
                ($x:expr) => {
                    _mm_ternarylogic_epi64(_mm_ternarylogic_epi64(a[$x], a[$x + 5], a[$x + 10], 0x96), a[$x + 15], a[$x + 20], 0x96)
                }
            }
            let c = [parity!(0), parity!(1), parity!(2), parity!(3), parity!(4)];
            macro_rules! lane {
                ($x:expr, $y:expr) => {{
                    const X: usize = ($x + 3 * $y) % 5;
                    const I: usize = X + 5 * $x;
                    let d = _mm_xor_si128(c[(X + 4) % 5], _mm_rol_epi64(c[(X + 1) % 5], 1));
                    _mm_rol_epi64(_mm_xor_si128(a[I], d), ROT[I] as i32)
                }}
            }
            let mut next = [_mm_setzero_si128(); 25];
            macro_rules! row {
                ($y:expr) => {{
                    let (p, q, r, s, t) = (lane!(0, $y), lane!(1, $y), lane!(2, $y), lane!(3, $y), lane!(4, $y));
                    next[$y * 5] = _mm_ternarylogic_epi64(p, q, r, 0xd2);
                    next[$y * 5 + 1] = _mm_ternarylogic_epi64(q, r, s, 0xd2);
                    next[$y * 5 + 2] = _mm_ternarylogic_epi64(r, s, t, 0xd2);
                    next[$y * 5 + 3] = _mm_ternarylogic_epi64(s, t, p, 0xd2);
                    next[$y * 5 + 4] = _mm_ternarylogic_epi64(t, p, q, 0xd2);
                }}
            }
            row!(0); row!(1); row!(2); row!(3); row!(4);
            next[0] = _mm_xor_si128(next[0], _mm_cvtsi64_si128(rc as i64));
            a = next;
        }
    }
    for i in 0..25 { state[i] = _mm_cvtsi128_si64(a[i]) as u64; }
}
