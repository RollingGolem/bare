// Unpacks zlib data. A crate of its own because it's compiled for speed, not for size.
#![no_std]
extern crate alloc;
use alloc::{boxed::Box, vec::Vec};

/// Codes of up to `bits` bits are looked up at once. Longer ones are counted out.
const FAST: u32 = 11;
const LITERAL: u32 = 1 << 15;
/// An entry has the code's length in its low byte, how many more bits there are in the next, and what it stands for
/// above: a byte, or what the length or distance starts at. 0 if there's more to it than that.
struct Codes { bits: u32, fast: [u32; 1 << FAST], count: [u16; 16], sym: [u16; 288] }
impl Codes {
    /// Filling a big table doesn't pay for a small text, and neither does clearing one: `set` fills what is used.
    fn two(size: usize) -> Box<(Codes, Codes)> {
        let bits = match size { 0..1000 => 7, 1000..8000 => 9, _ => FAST };
        unsafe {
            let mut c = Box::<(Codes, Codes)>::new_uninit();
            let p = c.as_mut_ptr();
            for t in [&raw mut (*p).0, &raw mut (*p).1] { (&raw mut (*t).bits).write(bits); (&raw mut (*t).count).write([0; 16]); (&raw mut (*t).sym).write([0; 288]); (&raw mut (*t).fast).write_bytes(0, 0); }
            c.assume_init()
        }
    }
    fn set(&mut self, lens: &[u8], what: fn(usize) -> u32) {
        self.count = [0; 16];
        for l in lens { self.count[*l as usize & 15] += 1; }
        self.count[0] = 0;
        let (mut from, mut code) = ([0u16; 16], [0u32; 16]);
        for l in 1..16 { from[l] = from[l - 1] + self.count[l - 1]; code[l] = (code[l - 1] + self.count[l - 1] as u32) << 1; }
        let room = 1 << self.bits;
        self.fast[..room].fill(0);
        for (s, l) in lens.iter().enumerate() {
            let l = *l as usize & 15;
            if l == 0 { continue; }
            self.sym[from[l] as usize] = s as u16;
            from[l] += 1;
            if l as u32 <= self.bits {
                let mut i = (code[l].reverse_bits() >> (32 - l)) as usize;
                let e = match what(s) { 0 => 0, e => e | l as u32 };
                while i < room { self.fast[i] = e; i += 1 << l; }
            }
            code[l] += 1;
        }
    }
    #[inline(always)]
    fn entry(&self, bits: u64) -> u32 { unsafe { *self.fast.get_unchecked(bits as usize & ((1 << self.bits) - 1)) } }
    /// Any code: its symbol and length.
    fn get(&self, bits: u64) -> (usize, u32) {
        let (mut code, mut first, mut at) = (0i32, 0i32, 0i32);
        for l in 1..16 {
            code |= (bits >> (l - 1) & 1) as i32;
            let n = self.count[l] as i32;
            if code - n < first { return (self.sym[(at + code - first) as usize] as usize, l as u32); }
            at += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        (999, 1)
    }
}
fn letter(s: usize) -> u32 { if s < 256 { (s as u32) << 16 | LITERAL } else if s == 256 || s > 285 { 0 } else { (LEN[s - 257].0 as u32) << 16 | (LEN[s - 257].1 as u32) << 8 } }
fn distance(s: usize) -> u32 { DIST.get(s).map_or(0, |d| (d.0 as u32) << 16 | (d.1 as u32) << 8) }
/// Copies what came d bytes before. There has to be room for eight more bytes.
#[inline(always)]
unsafe fn again(o: *mut u8, n: usize, d: usize, len: usize) {
    let (mut to, mut p, end) = (o.add(n), o.add(n - d), o.add(n + len));
    if d >= 8 { while to < end { (to as *mut [u8; 8]).write_unaligned((p as *const [u8; 8]).read_unaligned()); to = to.add(8); p = p.add(8); } } else { while to < end { *to = *p; to = to.add(1); p = p.add(1); } }
}
const LEN: [(u16, u8); 29] = [(3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 1), (13, 1), (15, 1), (17, 1), (19, 2), (23, 2), (27, 2), (31, 2), (35, 3), (43, 3), (51, 3), (59, 3), (67, 4), (83, 4), (99, 4), (115, 4), (131, 5), (163, 5), (195, 5), (227, 5), (258, 0)];
const DIST: [(u16, u8); 30] = [(1, 0), (2, 0), (3, 0), (4, 0), (5, 1), (7, 1), (9, 2), (13, 2), (17, 3), (25, 3), (33, 4), (49, 4), (65, 5), (97, 5), (129, 6), (193, 6), (257, 7), (385, 7), (513, 8), (769, 8), (1025, 9), (1537, 9), (2049, 10), (3073, 10), (4097, 11), (6145, 11), (8193, 12), (12289, 12), (16385, 13), (24577, 13)];
/// Unpacks zlib data of a known size, and checks it.
pub fn inflate(src: &[u8], size: usize) -> Option<Vec<u8>> { run(src, size, true).filter(|o| o.0.len() == size && o.1).map(|o| o.0) }
/// At most the first `size` bytes. The second is whether that was all; then it's checked too.
pub fn some(src: &[u8], size: usize) -> Option<(Vec<u8>, bool)> { run(src, size, false) }
/// Adler-32, 32 bytes at a time.
fn sum(d: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for part in d.chunks(5536) {
        let mut c = part.chunks_exact(32);
        for x in &mut c {
            let (mut s, mut t) = (0u32, 0u32);
            for i in 0..32 { s += x[i] as u32; t += x[i] as u32 * (32 - i as u32); }
            b += a * 32 + t;
            a += s;
        }
        for x in c.remainder() { a += *x as u32; b += a; }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}
fn run(src: &[u8], size: usize, whole: bool) -> Option<(Vec<u8>, bool)> {
    if src.len() < 2 || src[0] & 15 != 8 || (src[0] as u32 * 256 + src[1] as u32) % 31 != 0 || src[1] & 32 != 0 { return None; }
    const SLACK: usize = 16;
    let mut out: Vec<u8> = Vec::with_capacity(size + SLACK);
    let o = out.as_mut_ptr();
    let (mut n, mut i, mut bits, mut have) = (0usize, 2usize, 0u64, 0u32);
    let mut tables: Option<Box<(Codes, Codes)>> = None;
    macro_rules! fill { () => { if i + 8 <= src.len() { bits |= u64::from_le_bytes(unsafe { *(src.as_ptr().add(i) as *const [u8; 8]) }) << have; let k = (63 - have) >> 3; i += k as usize; have += k * 8; } else { while have <= 56 { bits |= (*src.get(i).unwrap_or(&0) as u64) << have; i += 1; have += 8; if i > src.len() + 16 { return None; } } } } }
    macro_rules! take { ($n:expr) => { { let k = $n as u32; let v = bits & ((1u64 << k) - 1); bits >>= k; have -= k; v as usize } } }
    let mut last = 0;
    while last == 0 && (n < size || whole) {
        fill!();
        last = take!(1);
        match take!(2) {
            0 => {
                i -= ((have & !7) / 8) as usize;
                (bits, have) = (0, 0);
                let l = u16::from_le_bytes([*src.get(i)?, *src.get(i + 1)?]) as usize;
                let part = src.get(i + 4..i + 4 + l)?;
                let k = l.min(size - n);
                unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), o.add(n), k) };
                if whole && k < l { return None; }
                n += k;
                i += 4 + l;
                if k < l { last = 0; break; }
            }
            t @ (1 | 2) => {
                let c = tables.get_or_insert_with(|| Codes::two(size));
                let mut lens = [0u8; 320];
                if t == 1 { lens[..144].fill(8); lens[144..256].fill(9); lens[256..280].fill(7); lens[280..288].fill(8); c.0.set(&lens[..288], letter); lens[..30].fill(5); c.1.set(&lens[..30], distance); } else {
                    let (nl, nd, nc) = (take!(5) + 257, take!(5) + 1, take!(4) + 4);
                    let mut cl = [0u8; 19];
                    for k in 0..nc { if have < 3 { fill!(); } cl[[16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15][k]] = take!(3) as u8; }
                    c.0.set(&cl, |s| (s as u32) << 16 | LITERAL);
                    let mut k = 0;
                    while k < nl + nd {
                        fill!();
                        let e = c.0.entry(bits);
                        let (s, l) = if e != 0 { (e as usize >> 16, e & 63) } else { c.0.get(bits) };
                        take!(l);
                        let (v, r) = match s { 0..=15 => (s as u8, 1), 16 => (if k == 0 { return None } else { lens[k - 1] }, 3 + take!(2)), 17 => (0, 3 + take!(3)), 18 => (0, 11 + take!(7)), _ => return None };
                        if k + r > nl + nd { return None; }
                        lens[k..k + r].fill(v);
                        k += r;
                    }
                    c.0.set(&lens[..nl], letter);
                    let d = lens;
                    c.1.set(&d[nl..nl + nd], distance);
                }
                let (lit, dist) = (&c.0, &c.1);
                let (lt, lm, dt, dm) = (lit.fast.as_ptr(), (1usize << lit.bits) - 1, dist.fast.as_ptr(), (1usize << dist.bits) - 1);
                loop {
                    // While there's room on both sides, nothing needs checking but distances.
                    while i + 8 <= src.len() && n + 280 <= size {
                        unsafe {
                            bits |= (src.as_ptr().add(i) as *const u64).read_unaligned() << have;
                            i += ((63 - have) >> 3) as usize;
                            have |= 56;
                            let mut e = *lt.add(bits as usize & lm);
                            macro_rules! byte { () => { *o.add(n) = (e >> 16) as u8; n += 1; bits >>= e & 63; have -= e & 63; } }
                            if e & LITERAL != 0 {
                                byte!();
                                e = *lt.add(bits as usize & lm);
                                if e & LITERAL != 0 { byte!(); e = *lt.add(bits as usize & lm); if e & LITERAL != 0 { byte!(); e = *lt.add(bits as usize & lm); if e & LITERAL != 0 { byte!(); continue; } } }
                            }
                            if e == 0 { break; }
                            if have < 48 { bits |= (src.as_ptr().add(i.min(src.len() - 8)) as *const u64).read_unaligned() << have & if i + 8 <= src.len() { u64::MAX } else { 0 }; if i + 8 > src.len() { break; } i += ((63 - have) >> 3) as usize; have |= 56; }
                            let (l, x) = (e & 63, e >> 8 & 31);
                            let after = bits >> l;
                            let f = *dt.add((after >> x) as usize & dm);
                            if f == 0 { break; }
                            let len = (e >> 16) as usize + (after & ((1 << x) - 1)) as usize;
                            let rest = after >> x >> (f & 63);
                            let y = f >> 8 & 31;
                            let d = (f >> 16) as usize + (rest & ((1 << y) - 1)) as usize;
                            bits = rest >> y;
                            have -= l + x + (f & 63) + y;
                            if d > n { return None; }
                            again(o, n, d, len);
                            n += len;
                        }
                    }
                    // A length and a distance take up to 48.
                    if have < 48 { fill!(); }
                    let mut e = lit.entry(bits);
                    if e == 0 { let (s, l) = lit.get(bits); if s == 256 { take!(l); break; } e = letter(s) | l; if e == l { return None; } }
                    take!(e & 63);
                    if e & LITERAL != 0 { if n >= size { if whole { return None; } last = 0; break; } unsafe { *o.add(n) = (e >> 16) as u8 }; n += 1; continue; }
                    let len = (e >> 16) as usize + take!(e >> 8 & 31);
                    let mut e = dist.entry(bits);
                    if e == 0 { let (s, l) = dist.get(bits); e = distance(s) | l; if e == l { return None; } }
                    take!(e & 63);
                    let d = (e >> 16) as usize + take!(e >> 8 & 31);
                    if d > n { return None; }
                    if len > size - n && whole { return None; }
                    let cut = len > size - n;
                    let len = len.min(size - n);
                    unsafe { again(o, n, d, len) };
                    n += len;
                    if cut { last = 0; break; }
                }
            }
            _ => return None,
        }
        if n >= size && last == 0 && !whole { break; }
    }
    unsafe { out.set_len(n) };
    // At the end, after the last whole byte, is the sum.
    if last == 1 { let at = i - (have / 8) as usize; if src.get(at..at + 4)? != sum(&out).to_be_bytes() { return None; } }
    Some((out, last == 1))
}

