// BLAKE2b, RFC 7693
use super::sha::IV512;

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

// Plain registers: chains this long gain nothing from vectors on Zen 5. Constant indices let LLVM unroll the rounds.
pub(super) fn blocks(h: &mut [u64; 8], data: &[u8], mut offset: u64, end: bool) {
    for block in data.as_chunks::<128>().0 {
        if !end { offset += 128; }
        let m: [u64; 16] = core::array::from_fn(|i| u64::from_le_bytes(block.as_chunks::<8>().0[i]));
        let [mut a0, mut a1, mut a2, mut a3, mut b0, mut b1, mut b2, mut b3] = *h;
        let [mut c0, mut c1, mut c2, mut c3, mut d0, mut d1, mut d2, mut d3] = IV512;
        d0 ^= offset;
        if end { d2 = !d2; }
        macro_rules! mix {
            ($r:expr, $i:expr, $a:ident, $b:ident, $c:ident, $d:ident) => {
                $a = $a.wrapping_add($b).wrapping_add(m[const { SIGMA[$r][2 * $i] as usize }]);
                $d = ($d ^ $a).rotate_right(32);
                $c = $c.wrapping_add($d);
                $b = ($b ^ $c).rotate_right(24);
                $a = $a.wrapping_add($b).wrapping_add(m[const { SIGMA[$r][2 * $i + 1] as usize }]);
                $d = ($d ^ $a).rotate_right(16);
                $c = $c.wrapping_add($d);
                $b = ($b ^ $c).rotate_right(63);
            }
        }
        macro_rules! rounds {
            ($($r:literal)*) => { $(
                mix!($r, 0, a0, b0, c0, d0); mix!($r, 1, a1, b1, c1, d1); mix!($r, 2, a2, b2, c2, d2); mix!($r, 3, a3, b3, c3, d3);
                mix!($r, 4, a0, b1, c2, d3); mix!($r, 5, a1, b2, c3, d0); mix!($r, 6, a2, b3, c0, d1); mix!($r, 7, a3, b0, c1, d2);
            )* }
        }
        rounds!(0 1 2 3 4 5 6 7 8 9 0 1);
        for (h, v) in h.iter_mut().zip([a0 ^ c0, a1 ^ c1, a2 ^ c2, a3 ^ c3, b0 ^ d0, b1 ^ d1, b2 ^ d2, b3 ^ d3]) { *h ^= v; }
    }
}
