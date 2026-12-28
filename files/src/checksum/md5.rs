// RFC 1321
const T: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

pub(super) fn blocks(state: &mut [u32; 8], data: &[u8]) {
    let [mut a, mut b, mut c, mut d, ..] = *state;
    for block in data.as_chunks::<64>().0 {
        let (w, x, y, z) = (a, b, c, d);
        macro_rules! round {
            ($($i:expr),*) => { $({
                const I: usize = $i;
                const WORD: usize = match I / 16 { 0 => I, 1 => (5 * I + 1) % 16, 2 => (3 * I + 5) % 16, _ => 7 * I % 16 };
                let (f, rot) = match I / 16 {
                    0 => (d ^ (b & (c ^ d)), [7, 12, 17, 22]),
                    1 => (d & b, [5, 9, 14, 20]),
                    2 => (parity(c ^ d, b), [4, 11, 16, 23]),
                    _ => (c ^ (b | !d), [6, 10, 15, 21]),
                };
                let mut sum: u32;
                unsafe {
                    core::arch::asm!("mov {s:e}, [{p} + {i}]", "lea {s:e}, [{a:r} + {s:r} + {k}]",
                        s = out(reg) sum, a = in(reg) a, p = in(reg) block.as_ptr(), i = const WORD * 4, k = const T[I] as i32,
                        options(nostack, readonly, pure, preserves_flags));
                }
                if I / 16 == 1 { sum = sum.wrapping_add(!d & c); }
                let sum = sum.wrapping_add(f);
                (a, b, c, d) = (d, b.wrapping_add(sum.rotate_left(rot[I % 4])), b, c);
            })* };
        }
        round!( 0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12, 13, 14, 15);
        round!(16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31);
        round!(32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47);
        round!(48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63);
        a = a.wrapping_add(w);
        b = b.wrapping_add(x);
        c = c.wrapping_add(y);
        d = d.wrapping_add(z);
    }
    state[..4].copy_from_slice(&[a, b, c, d]);
}

#[inline(always)]
fn parity(mut x: u32, b: u32) -> u32 {
    unsafe { core::arch::asm!("xor {x:e}, {b:e}", x = inout(reg) x, b = in(reg) b, options(nostack, nomem, pure)); }
    x
}

pub(super) const INIT: [u32; 8] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0, 0, 0, 0];

pub(super) fn finish(state: &mut [u32; 8], tail: &mut [u8], len: u64) -> [u8; 16] {
    let n = len as usize & 63;
    let end = if n < 56 { 64 } else { 128 };
    tail[n] = 128;
    tail[n + 1..end - 8].fill(0);
    tail[end - 8..end].copy_from_slice(&len.wrapping_mul(8).to_le_bytes());
    blocks(state, &tail[..end]);
    let mut bytes = [0; 16];
    for (p, v) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(state) { *p = v.to_le_bytes(); }
    bytes
}
