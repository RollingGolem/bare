// Zstandard stores the low 32 bits of XXH64 with seed zero.
const P1: u64 = 0x9e3779b185ebca87;
const P2: u64 = 0xc2b2ae3d27d4eb4f;
const P3: u64 = 0x165667b19e3779f9;
const P4: u64 = 0x85ebca77c2b2ae63;
const P5: u64 = 0x27d4eb2f165667c5;

pub const SEED: [u64; 4] = [P1.wrapping_add(P2), P2, 0, P1.wrapping_neg()];
#[inline(always)]
fn round(a: u64, b: u64) -> u64 { a.wrapping_add(b.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1) }
pub fn update(state: &mut [u64; 4], bytes: &[u8]) {
    let [mut a, mut b, mut c, mut d] = *state;
    for stripe in bytes.as_chunks::<32>().0 {
        a = round(a, u64::from_le_bytes(stripe[..8].try_into().unwrap()));
        b = round(b, u64::from_le_bytes(stripe[8..16].try_into().unwrap()));
        c = round(c, u64::from_le_bytes(stripe[16..24].try_into().unwrap()));
        d = round(d, u64::from_le_bytes(stripe[24..].try_into().unwrap()));
    }
    *state = [a, b, c, d];
}
pub fn finish(s: [u64; 4], total: usize, tail: &[u8]) -> u32 {
    let mut h = P5;
    if total >= 32 {
        h = s[0].rotate_left(1).wrapping_add(s[1].rotate_left(7))
            .wrapping_add(s[2].rotate_left(12)).wrapping_add(s[3].rotate_left(18));
        for a in s { h = (h ^ round(0, a)).wrapping_mul(P1).wrapping_add(P4); }
    }
    h = h.wrapping_add(total as u64);
    let (words, mut rest) = tail.as_chunks::<8>();
    for &w in words {
        h ^= round(0, u64::from_le_bytes(w));
        h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
    }
    if rest.len() >= 4 {
        h ^= (u32::from_le_bytes(rest[..4].try_into().unwrap()) as u64).wrapping_mul(P1);
        h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        rest = &rest[4..];
    }
    for &v in rest { h = (h ^ (v as u64).wrapping_mul(P5)).rotate_left(11).wrapping_mul(P1); }
    h = (h ^ (h >> 33)).wrapping_mul(P2);
    h = (h ^ (h >> 29)).wrapping_mul(P3);
    (h ^ (h >> 32)) as u32
}
