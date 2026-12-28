// RFC 8878 §3.1.1. One frame, 128 KiB blocks sharing a 2 MiB history.
use super::*;
use alloc::vec;
use bare::fs::Io;

mod fse;
mod huffman;

const WINDOW: usize = 2 << 20;

struct Writer<'a> { dst: &'a mut Vec<u8>, word: usize, used: u8 }
impl<'a> Writer<'a> {
    fn new(dst: &'a mut Vec<u8>) -> Self { Self { dst, word: 0, used: 0 } }
    #[inline(always)]
    fn add(&mut self, value: usize, n: u8) {
        debug_assert!(self.used + n < 64 && value >> n == 0);
        self.word |= value << self.used;
        self.used += n;
    }
    #[inline(always)]
    fn flush(&mut self) {
        let bytes = self.used as usize >> 3;
        self.dst.reserve(8);
        let at = self.dst.len();
        // The next word overwrites the partial byte.
        unsafe {
            self.dst.as_mut_ptr().add(at).cast::<usize>().write_unaligned(self.word);
            self.dst.set_len(at + bytes);
        }
        self.word >>= bytes * 8;
        self.used &= 7;
    }
    fn align(self) { self.dst.extend_from_slice(&self.word.to_le_bytes()[..self.used.div_ceil(8) as usize]); }
    fn end(mut self) { self.add(1, 1); self.align(); }
}

const fn inverse<const N: usize>(map: &[(u32, u8)]) -> [(u8, u8, u16); N] {
    let mut codes = [(0, 0, 0); N];
    let (mut n, mut i) = (0, 0);
    while n < N {
        if n >= map[i + 1].0 as usize { i += 1; }
        codes[n] = (i as u8, map[i].1, n.saturating_sub(map[i].0 as usize) as u16);
        n += 1;
    }
    codes
}
fn large(n: usize, base: u8) -> (u8, u8, u16) {
    let b = n.ilog2() as u8;
    (base + b, b, (n ^ (1 << b)) as u16)
}
struct Sequence { ll: u8, ml: u8, of: u8, extra: usize, width: u8 }
struct Block {
    ll: [u32; 36], ml: [u32; 53], of: [u32; 22],
    seq: Vec<Sequence>, literals: Vec<u8>,
}
impl Block {
    fn new(size: usize) -> Self {
        Self { ll: [0; 36], ml: [0; 53], of: [0; 22],
            seq: Vec::with_capacity(size / 4), literals: Vec::with_capacity(size) }
    }
    #[inline(always)]
    fn push(&mut self, lit: &[u8], n: usize, len: usize, offset: usize) {
        const L: [(u8, u8, u16); 64] = inverse(&LITERAL);
        const M: [(u8, u8, u16); 131] = inverse(&MATCH);
        let (ll, x, l) = if n < L.len() { L[n] } else { large(n, 19) };
        let (ml, y, m) = if len < M.len() { M[len] } else { large(len - 3, 36) };
        let of = offset.ilog2() as u8;
        self.ll[ll as usize] += 1;
        self.ml[ml as usize] += 1;
        self.of[of as usize] += 1;
        let extra = l as usize | ((m as usize | ((offset ^ (1 << of)) << y)) << x);
        self.seq.push(Sequence { ll, ml, of, extra, width: of + x + y });
        if n <= 8 {
            let at = self.literals.len();
            // The match probe has eight bytes available, as does the literal buffer.
            debug_assert!(lit.len() >= 8 && at + 8 <= self.literals.capacity());
            unsafe {
                core::ptr::copy_nonoverlapping(lit.as_ptr(), self.literals.as_mut_ptr().add(at), 8);
                self.literals.set_len(at + n);
            }
        } else { self.literals.extend_from_slice(&lit[..n]); }
    }
}

// Ten fingerprint bits rule out mismatches without loading the candidate.
const POS: u32 = (2 * WINDOW - 1) as u32;
struct Dictionary {
    short: Vec<u32>, long: Vec<u32>, shift: u32, half: u32, recent: [usize; 2], block: Block,
}
impl Dictionary {
    fn new(size: usize) -> Self {
        let log = (size / 3).clamp(256, 1 << 17).next_power_of_two().ilog2();
        Self { short: vec![0; 1 << (log - 2)], long: vec![0; 1 << log],
            shift: 64 - log, half: 0, recent: [1, 4], block: Block::new(size.min(BUFFER)) }
    }
    #[inline(always)]
    fn insert(&mut self, word: u64, pos: usize) -> (u32, u32) {
        let short = (word as u32).wrapping_mul(0x9e3779b1);
        let long = word.wrapping_mul(0x9e3779b97f4a7c15);
        let replace = |slot: &mut u32, hash: u32| {
            let tag = hash & !POS | self.half;
            core::mem::replace(slot, pos as u32 ^ tag) ^ tag
        };
        // Both shifts are chosen from the power-of-two table sizes.
        unsafe {
            let a = self.short.get_unchecked_mut((short >> (self.shift - 30)) as usize);
            let b = self.long.get_unchecked_mut((long >> self.shift) as usize);
            (replace(a, short << 16), replace(b, long as u32))
        }
    }
    fn parse(&mut self, data: &[u8], start: usize) -> [usize; 2] {
        self.block.seq.clear();
        self.block.literals.clear();
        self.block.ll.fill(0);
        self.block.ml.fill(0);
        self.block.of.fill(0);
        let mut recent = self.recent;
        let end = data.len();
        // Two adjacent probes have nine bytes available.
        let word = |i: usize| {
            debug_assert!(i + 8 <= end);
            unsafe { data.as_ptr().add(i).cast::<u64>().read_unaligned() }
        };
        let mut anchor = start;
        let mut p = start.max(1);
        if start == 0 && end >= 8 { self.insert(word(0), 0); }
        while p + 9 <= end {
            let here = word(p);
            let (s0, l0) = self.insert(here, p);
            let (s1, l1) = self.insert(word(p + 1), p + 1);
            let mut q = if recent[0] <= p + 1 && word(p + 1 - recent[0]) as u32 == (here >> 8) as u32 {
                p += 1;
                p - recent[0]
            } else if l0 <= POS { l0 as usize }
            else if l1 <= POS { p += 1; l1 as usize }
            else if s0 <= POS { s0 as usize }
            else if s1 <= POS { p += 1; s1 as usize }
            else {
                p += 2 + ((p - anchor) >> 5);
                continue;
            };
            q = q.min(p); // A slot from a discarded half may point ahead.
            let distance = p - q;
            let mut diff = word(p) ^ word(q);
            if (distance.wrapping_sub(1) >= WINDOW) | (diff as u32 != 0) { p += 2; continue; }
            let mut stop = p;
            loop {
                if diff != 0 { stop += diff.trailing_zeros() as usize / 8; break; }
                stop += 8;
                if stop + 8 > end {
                    while stop < end && data[stop] == data[stop - distance] { stop += 1; }
                    break;
                }
                diff = word(stop) ^ word(stop - distance);
            }
            while p > anchor && q > 0 && data[p - 1] == data[q - 1] { p -= 1; q -= 1; }
            let off = if distance == recent[0] && p > anchor { 1 }
                else if distance == recent[1] {
                    recent.swap(0, 1);
                    1 + (p > anchor) as usize
                } else {
                    recent = [distance, recent[0]];
                    distance + 3
                };
            self.block.push(&data[anchor..], p - anchor, stop - p, off);
            if stop + 8 <= end {
                for pos in [p + 2, p + 3, stop - 1] { self.insert(word(pos), pos); }
            }
            p = stop;
            anchor = stop;
        }
        if anchor != start { self.block.literals.extend_from_slice(&data[anchor..]); }
        recent
    }
    fn pack(&mut self, data: &[u8], start: usize, last: bool, out: &mut Vec<u8>) -> bool {
        let src = &data[start..];
        let n = src.len();
        let at = out.len();
        let mut direct = false;
        out.extend_from_slice(&[0; 3]);
        let head = if n > 1 && src[1..] == src[..n - 1] {
            out.push(src[0]);
            n << 3 | 2
        } else {
            let recent = self.parse(data, start);
            let only = self.block.seq.is_empty();
            if huffman::literals(out, if only { src } else { &self.block.literals }, only) {
                fse::sequences(out, &self.block);
            }
            let size = out.len() - at - 3;
            if size != 0 && size < n {
                self.recent = recent;
                size << 3 | 4
            } else {
                out.truncate(at + 3);
                // Keep the frame header and checksum together with their blocks.
                direct = at == 0 && !last;
                if !direct { out.extend_from_slice(src); }
                n << 3
            }
        };
        out[at..at + 3].copy_from_slice(&(head | last as usize).to_le_bytes()[..3]);
        direct
    }
}

fn header(out: &mut Vec<u8>, size: Option<usize>, check: bool) {
    out.extend_from_slice(MAGIC);
    let single = size.is_some_and(|n| n <= WINDOW);
    let n = size.unwrap_or(0);
    let flag = match n { 0..=255 => 0, 256..=65791 => 1, 65792..=0xffffffff => 2, _ => 3 };
    out.push((flag << 6) | (single as u8) << 5 | (check as u8) << 2);
    if !single { out.push(((WINDOW.ilog2() - 10) << 3) as u8); }
    if size.is_some() {
        let value = if flag == 1 { n - 256 } else { n };
        out.extend_from_slice(&value.to_le_bytes()[..1 << flag]);
    }
}

/// Write one frame. A stream omits the content size and ends on a zero-length read.
pub fn encode(size: Option<usize>, check: bool, mut read: impl FnMut(usize, &mut [u8]) -> Io<usize>,
              mut write: impl FnMut(&[u8]) -> Io<()>) -> Io<()> {
    let limit = size.unwrap_or(usize::MAX);
    let mut dict = Dictionary::new(limit);
    let mut data = vec![0; limit.min(2 * WINDOW)];
    if size.is_some() { large_pages(&mut data); }
    let mut out = Vec::with_capacity(limit.min(BUFFER) + 32);
    let mut hash = checksum::SEED;
    let (mut at, mut total) = (0, 0);
    loop {
        let want = BUFFER.min(limit - total);
        if at + want > data.len() {
            data.copy_within(WINDOW..at, 0);
            // The position's high bit swaps halves without rewriting either table.
            dict.half ^= WINDOW as u32;
            at = WINDOW;
        }
        let mut n = 0;
        while n < want {
            let k = read(total + n, &mut data[at + n..at + want])?;
            if k > want - n { return Err(5); }
            if k == 0 {
                if size.is_some() { return Err(5); }
                break;
            }
            n += k;
        }
        if total == 0 { header(&mut out, if n == 0 { Some(0) } else { size }, check); }
        total += n;
        let last = total == limit || n < want;
        let src = &data[at..at + n];
        if check { checksum::update(&mut hash, src); }
        let direct = dict.pack(&data[..at + n], at, last, &mut out);
        if last && check {
            let sum = checksum::finish(hash, total, &src[n - n % 32..]);
            out.extend_from_slice(&sum.to_le_bytes());
        }
        write(&out)?;
        if direct { write(src)?; }
        if last { return Ok(()); }
        out.clear();
        at += n;
    }
}
