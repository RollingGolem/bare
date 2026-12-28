// DEFLATE for zlib, gzip and ZIP. Compiled for speed.
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;
use alloc::{boxed::Box, vec, vec::Vec};
mod deflate;
pub use deflate::Encoder;

const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
const FIXED: [u8; 288] = {
    let mut lens = [8; 288];
    let mut i = 144;
    while i < 256 { lens[i] = 9; i += 1; }
    while i < 280 { lens[i] = 7; i += 1; }
    lens
};

const fn codes<const N: usize>(lens: &[u8; N]) -> [u16; N] {
    let mut next = [0u16; 16];
    let mut i = 0;
    while i < N { next[lens[i] as usize] += 1; i += 1; }
    let mut code = 0;
    i = 1;
    while i < 16 {
        let start = code;
        code = (code + next[i]) << 1;
        next[i] = start;
        i += 1;
    }
    let mut out = [0; N];
    i = 0;
    while i < N {
        let l = lens[i] as usize;
        if l != 0 {
            out[i] = next[l].reverse_bits() >> (16 - l);
            next[l] += 1;
        }
        i += 1;
    }
    out
}
const fn fixed<const N: usize, const M: usize>(lens: &[u8; N], dist: bool) -> [u32; M] {
    let codes = codes(lens);
    let mut table = [0u32; M];
    let mut i = 0;
    while i < N {
        let e = if dist { distance(i) } else { letter(i) };
        if e != 0 {
            let mut k = codes[i] as usize;
            while k < M { table[k] = e | lens[i] as u32; k += 1 << lens[i]; }
        }
        i += 1;
    }
    table
}
static FIXED_LIT: [u32; 512] = fixed(&FIXED, false);
static FIXED_DIST: [u32; 32] = fixed(&[5; 32], true);

/// Codes of up to `bits` bits are looked up at once. Longer ones are counted out.
const FAST: u32 = 11;
const LITERAL: u32 = 1 << 15;
/// An entry has the code's length in its low byte, how many more bits there are in the next, and what it stands for
/// above: a byte, or what the length or distance starts at. 0 if there's more to it than that.
struct Codes { bits: u32, fast: Vec<u32>, count: [u16; 16], sym: [u16; 288] }
impl Codes {
    /// Keep the tables small for short inputs.
    fn two(size: usize) -> Box<(Codes, Codes)> {
        let bits = match size { 0..1000 => 7, 1000..8000 => 9, _ => FAST };
        let one = || Codes { bits, fast: vec![0; 1 << bits], count: [0; 16], sym: [0; 288] };
        Box::new((one(), one()))
    }
    fn set(&mut self, lens: &[u8], what: fn(usize) -> u32) -> Option<bool> {
        self.count = [0; 16];
        for l in lens { self.count[*l as usize & 15] += 1; }
        self.count[0] = 0;
        let (mut from, mut code) = ([0u16; 16], [0u32; 16]);
        for l in 1..16 { from[l] = from[l - 1] + self.count[l - 1]; code[l] = (code[l - 1] + self.count[l - 1] as u32) << 1; }
        // Only a single one-bit code or an unused distance alphabet can be incomplete.
        let used = code[15] + self.count[15] as u32;
        if used != 32768 && used != 0 && !(used == 16384 && self.count[1] == 1) { return None; }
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
        Some(used == 32768)
    }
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
fn code_length(s: usize) -> u32 { (s as u32) << 16 | LITERAL }
const fn letter(s: usize) -> u32 { if s < 256 { (s as u32) << 16 | LITERAL } else if s == 256 || s > 285 { 0 } else { (LEN[s - 257].0 as u32) << 16 | (LEN[s - 257].1 as u32) << 8 } }
const fn distance(s: usize) -> u32 {
    if s >= DIST.len() { return 0; }
    (DIST[s].0 as u32) << 16 | (DIST[s].1 as u32) << 8
}
/// Match copies may run up to 15 bytes into the output's spare space.
#[inline(always)]
fn again(o: &mut [u8], mut n: usize, mut d: usize, len: usize) {
    let end = n + len;
    if d >= 16 {
        // Load one period before the loop to avoid reloading split stores.
        if d < 32 && len > 32 {
            let head = *o[n - d..].first_chunk::<16>().unwrap();
            let tail = *o[n - 16..].first_chunk::<16>().unwrap();
            while n + 16 < end {
                o[n..n + 16].copy_from_slice(&head);
                n += d;
                o[n - 16..n].copy_from_slice(&tail);
            }
            if n < end { o[n..n + 16].copy_from_slice(&head); }
            return;
        }
        while n < end {
            o.copy_within(n - d..n - d + 16, n);
            n += 16;
        }
        return;
    }
    if d < 8 {
        if d == 1 { let b = o[n - 1]; o[n..end].fill(b); return; }
        for i in n..n + 8 { o[i] = o[i - d]; }
        n += 8;
        d = [0, 8, 8, 9, 8, 10, 12, 14][d];
    }
    let head = *o[n - d..].first_chunk::<8>().unwrap();
    let tail = *o[n - 8..].first_chunk::<8>().unwrap();
    while n < end {
        o[n..n + 8].copy_from_slice(&head);
        n += d;
        o[n - 8..n].copy_from_slice(&tail);
    }
}
const LEN: [(u16, u8); 29] = [(3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 1), (13, 1), (15, 1), (17, 1), (19, 2), (23, 2), (27, 2), (31, 2), (35, 3), (43, 3), (51, 3), (59, 3), (67, 4), (83, 4), (99, 4), (115, 4), (131, 5), (163, 5), (195, 5), (227, 5), (258, 0)];
const DIST: [(u16, u8); 30] = [(1, 0), (2, 0), (3, 0), (4, 0), (5, 1), (7, 1), (9, 2), (13, 2), (17, 3), (25, 3), (33, 4), (49, 4), (65, 5), (97, 5), (129, 6), (193, 6), (257, 7), (385, 7), (513, 8), (769, 8), (1025, 9), (1537, 9), (2049, 10), (3073, 10), (4097, 11), (6145, 11), (8193, 12), (12289, 12), (16385, 13), (24577, 13)];
/// Unpacks zlib data of a known size, and checks it.
pub fn inflate(src: &[u8], size: usize) -> Option<Vec<u8>> { run(src, size, true).filter(|o| o.0.len() == size && o.1).map(|o| o.0) }
/// At most the first `size` bytes. The second is whether that was all; then it's checked too.
pub fn some(src: &[u8], size: usize) -> Option<(Vec<u8>, bool)> { run(src, size, false) }
/// Adler-32, 32 bytes at a time.
/// Continue a zlib checksum. The initial sum is 1.
pub fn adler32(sum: u32, d: &[u8]) -> u32 {
    let (mut a, mut b) = (sum & 65535, sum >> 16);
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
    if src.len() < 2 || src[0] & 0x8f != 8 || (src[0] as u32 * 256 + src[1] as u32) % 31 != 0 || src[1] & 32 != 0 { return None; }
    let mut src = &src[2..];
    let (out, last) = unpack(&mut src, size, whole, size, None)?;
    if last && src.get(..4)? != adler32(1, &out).to_be_bytes() { return None; }
    Some((out, last))
}

/// Advance by `used`, returning at least `want` contiguous bytes unless at EOF.
pub trait Input {
    fn chunk(&mut self, used: usize, want: usize) -> Option<&[u8]>;
    fn truncated(&mut self) {}
}
impl Input for &[u8] {
    fn chunk(&mut self, used: usize, _: usize) -> Option<&[u8]> {
        *self = self.get(used..)?;
        Some(*self)
    }
}
type Emit<'a> = dyn FnMut(&[u8]) -> Option<()> + 'a;
/// One raw DEFLATE stream, leaving the first byte of any trailer unread.
pub fn raw(src: &mut dyn Input, hint: usize, emit: &mut Emit) -> Option<()> {
    unpack(src, 128 << 10, true, hint, Some(emit))?;
    Some(())
}

fn unpack(input: &mut dyn Input, size: usize, whole: bool, hint: usize, mut emit: Option<&mut Emit>) -> Option<(Vec<u8>, bool)> {
    let mut src = input.chunk(0, 8)?;
    let mut out = vec![0; size.checked_add(16)?];
    let o = &mut out[..];
    let (mut n, mut i, mut bits, mut have) = (0usize, 0usize, 0u64, 0u32);
    let (mut keep, mut eof) = (0, src.len() < 8);
    let mut tables: Option<Box<(Codes, Codes)>> = None;
    macro_rules! flush { () => {
        if let Some(send) = &mut emit {
            // Retain the last 32 KiB for back references across output chunks.
            send(&o[keep..n])?;
            keep = 32768;
            o.copy_within(n - keep..n, 0);
            n = keep;
        }
    } }
    macro_rules! fill { () => {{
        if i + 8 > src.len() && !eof {
            let unread = (have / 8) as usize;
            src = input.chunk(i - unread, unread + 8)?;
            i = unread;
            eof = src.len() < i + 8;
        }
        if i + 8 <= src.len() {
            bits |= u64::from_le_bytes(*src[i..].first_chunk().unwrap()) << have;
            i += ((63 - have) >> 3) as usize;
            have |= 56;
        } else {
            while have < 56 && i < src.len() { bits |= (src[i] as u64) << have; i += 1; have += 8; }
        }
    }} }
    macro_rules! short { () => {{
        if let Some(send) = emit { send(&o[keep..n])?; }
        input.truncated();
        return None;
    }} }
    macro_rules! take { ($n:expr) => {{
        let k = $n as u32;
        if k > have { short!(); }
        let v = bits & ((1u64 << k) - 1);
        bits >>= k;
        have -= k;
        v as usize
    }} }
    let mut last = 0;
    while last == 0 && (n < size || whole) {
        fill!();
        last = take!(1);
        match take!(2) {
            0 => {
                i -= ((have & !7) / 8) as usize;
                (bits, have) = (0, 0);
                if i + 4 > src.len() { short!(); }
                let l = u16::from_le_bytes([src[i], src[i + 1]]) as usize;
                if l as u16 != !u16::from_le_bytes([src[i + 2], src[i + 3]]) { return None; }
                if i + 4 + l > src.len() { src = input.chunk(i, 4 + l)?; i = 0; }
                if l > size - n { flush!(); }
                if i + 4 + l > src.len() {
                    if let Some(send) = emit {
                        send(&o[keep..n])?;
                        send(src.get(i + 4..)?)?;
                    }
                    input.truncated();
                    return None;
                }
                let part = &src[i + 4..i + 4 + l];
                let k = l.min(size - n);
                o[n..n + k].copy_from_slice(&part[..k]);
                if whole && k < l { return None; }
                n += k;
                i += 4 + l;
                if k < l { last = 0; break; }
            }
            t @ (1 | 2) => {
                let (lt, dt) = if t == 1 {
                    (&FIXED_LIT[..], &FIXED_DIST[..])
                } else {
                    let c = tables.get_or_insert_with(|| Codes::two(hint));
                    let mut lens = [0u8; 320];
                    let (nl, nd, nc) = (take!(5) + 257, take!(5) + 1, take!(4) + 4);
                    if nl > 286 || nd > 30 { return None; }
                    let mut cl = [0u8; 19];
                    for k in 0..nc { if have < 3 { fill!(); } cl[ORDER[k]] = take!(3) as u8; }
                    let bits_per_code = c.0.bits;
                    c.0.bits = 7;
                    if !c.0.set(&cl, code_length)? { return None; }
                    let mut k = 0;
                    while k < nl + nd {
                        fill!();
                        let e = c.0.fast[bits as usize & 127];
                        let (s, l) = if e != 0 { (e as usize >> 16, e & 63) } else { c.0.get(bits) };
                        take!(l);
                        let (v, r) = match s { 0..=15 => (s as u8, 1), 16 => (if k == 0 { return None } else { lens[k - 1] }, 3 + take!(2)), 17 => (0, 3 + take!(3)), 18 => (0, 11 + take!(7)), _ => return None };
                        if k + r > nl + nd { return None; }
                        lens[k..k + r].fill(v);
                        k += r;
                    }
                    if lens[256] == 0 { return None; }
                    c.0.bits = bits_per_code;
                    c.0.set(&lens[..nl], letter)?;
                    c.1.set(&lens[nl..nl + nd], distance)?;
                    let c = tables.as_ref()?;
                    (&c.0.fast[..], &c.1.fast[..])
                };
                let (lm, dm) = (lt.len().checked_sub(1)?, dt.len().checked_sub(1)?);
                loop {
                    // While there's room on both sides, nothing needs checking but distances.
                    while i + 8 <= src.len() && n + 280 <= size {
                        bits |= u64::from_le_bytes(*src[i..].first_chunk().unwrap()) << have;
                        i += ((63 - have) >> 3) as usize;
                        have |= 56;
                        let mut e = lt[bits as usize & lm];
                        macro_rules! byte { () => { o[n] = (e >> 16) as u8; n += 1; bits >>= e & 63; have -= e & 63; } }
                        if e & LITERAL != 0 {
                            byte!();
                            e = lt[bits as usize & lm];
                            if e & LITERAL != 0 { byte!(); e = lt[bits as usize & lm]; if e & LITERAL != 0 { byte!(); e = lt[bits as usize & lm]; if e & LITERAL != 0 { byte!(); continue; } } }
                        }
                        if e == 0 { break; }
                        if have < 48 {
                            if i + 8 > src.len() { break; }
                            bits |= u64::from_le_bytes(*src[i..].first_chunk().unwrap()) << have;
                            i += ((63 - have) >> 3) as usize;
                            have |= 56;
                        }
                        let (l, x) = (e & 63, e >> 8 & 31);
                        let after = bits >> l;
                        let f = dt[(after >> x) as usize & dm];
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
                    if n + 280 > size { flush!(); }
                    // A length and a distance take up to 48.
                    if have < 48 { fill!(); }
                    let mut e = lt[bits as usize & lm];
                    if e == 0 {
                        if t == 1 {
                            if bits & 127 != 0 { return None; }
                            take!(7);
                            break;
                        }
                        let (s, l) = tables.as_ref()?.0.get(bits);
                        if s == 256 { take!(l); break; }
                        e = letter(s) | l;
                        if e == l { return None; }
                    }
                    take!(e & 63);
                    if e & LITERAL != 0 { if n >= size { if whole { return None; } last = 0; break; } o[n] = (e >> 16) as u8; n += 1; continue; }
                    let len = (e >> 16) as usize + take!(e >> 8 & 31);
                    let mut e = dt[bits as usize & dm];
                    if e == 0 {
                        if t == 1 { return None; }
                        let (s, l) = tables.as_ref()?.1.get(bits);
                        e = distance(s) | l;
                        if e == l { return None; }
                    }
                    take!(e & 63);
                    let d = (e >> 16) as usize + take!(e >> 8 & 31);
                    if d > n { return None; }
                    if len > size - n && whole { return None; }
                    let cut = len > size - n;
                    let len = len.min(size - n);
                    again(o, n, d, len);
                    n += len;
                    if cut { last = 0; break; }
                }
            }
            _ => return None,
        }
        if n >= size && last == 0 && !whole { break; }
    }
    out.truncate(n);
    input.chunk(i - (have / 8) as usize, 0)?;
    if let Some(send) = emit { send(&out[keep..])?; }
    Some((out, last == 1))
}

