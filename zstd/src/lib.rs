//! Checked, dictionary-free Zstandard frames (RFC 8878).
#![no_std]
extern crate alloc;
use bare::{fs::pread, prelude::*, rt};
const BUFFER: usize = 128 << 10;
const MAX_FRAME: usize = 1 << 30;
const COPY: usize = 32;
mod checksum;
mod encode;
mod entropy;
pub use encode::encode;
use entropy::{Bits, Fse, Huffman, STATES};

pub const MAGIC: &[u8] = b"\x28\xb5\x2f\xfd";

fn large_pages(data: &mut Vec<u8>) {
    // Include the final partial page so mremap can grow the mapping.
    if data.capacity() >= 2 << 20 {
        unsafe { rt::call(28, data.as_mut_ptr() as usize, data.capacity(), 14, 0, 0, 0); }
    }
}

fn take<'a>(src: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (part, rest) = src.split_at_checked(n)?;
    *src = rest;
    Some(part)
}
fn byte(src: &mut &[u8]) -> Option<u8> { let (&b, rest) = src.split_first()?; *src = rest; Some(b) }
fn little(src: &mut &[u8], n: usize) -> Option<usize> {
    let mut b = [0; 8];
    b[..n].copy_from_slice(take(src, n)?);
    Some(usize::from_le_bytes(b))
}

#[derive(Clone, Copy)]
enum Input<'a> { File(i32), Bytes(&'a [u8]) }
impl Input<'_> {
    fn read<'a>(&'a self, pos: usize, n: usize, buf: &'a mut Vec<u8>) -> Option<&'a [u8]> {
        match *self {
            Self::Bytes(bytes) => bytes.get(pos..pos+n),
            Self::File(fd) => {
                if buf.len() < n { buf.resize(n, 0); }
                let buf = &mut buf[..n];
                pread(fd, pos, buf).ok()?;
                Some(buf)
            }
        }
    }
}

/// Decode one complete frame, verifying its size and checksum before returning any bytes.
pub fn from_slice(src: &[u8], limit: usize) -> Option<Vec<u8>> {
    collect(Input::Bytes(src), 0, src.len(), src, limit)
}

/// Like from_slice, reading the selected file range without changing its offset.
pub fn from_file(fd: i32, start: usize, len: usize, header: &[u8], limit: usize) -> Option<Vec<u8>> {
    collect(Input::File(fd), start, len, header, limit)
}

fn collect(input: Input, start: usize, len: usize, header: &[u8], limit: usize) -> Option<Vec<u8>> {
    let limit = limit.min(MAX_FRAME);
    let mut d = Decoder::open(start, len, header, limit, limit)?;
    while !d.last { d.more(input, Some(limit))?; }
    d.into_bytes()
}

pub struct Decoder {
    first: usize, end: usize, window: usize, size: Option<usize>, check: bool,
    pos: usize, block: Vec<u8>, last: bool, state: Tables, hash: [u64; 4],
    base: usize, data: Vec<u8>,
}
impl Decoder {
    pub fn new(start: usize, len: usize, header: &[u8], retain: usize) -> Option<Box<Self>> {
        Self::open(start, len, header, retain, MAX_FRAME)
    }
    fn open(start: usize, len: usize, mut header: &[u8], retain: usize, limit: usize) -> Option<Box<Self>> {
        let end = start.checked_add(len)?;
        let available = header.len();
        if take(&mut header, 4)? != MAGIC { return None; }
        let flags = byte(&mut header)?;
        if flags & 0x1b != 0 { return None; } // reserved bits or dictionary
        let single = flags & 32 != 0;
        let desc = if single { 0 } else { byte(&mut header)? };
        let width = [single as usize, 2, 4, 8][(flags >> 6) as usize];
        let size = if width == 0 { None } else {
            let n = little(&mut header, width)? + if width == 2 { 256 } else { 0 };
            if n > limit { return None; }
            Some(n)
        };
        let window = if single { size? } else { (8 + (desc & 7) as usize) << (7 + (desc >> 3)) };
        if window > 8 << 20 { return None; }
        let first = start.checked_add(available - header.len()).filter(|&n| n <= end)?;
        let rolling = (window + window.min(2 << 20) + 2 * BUFFER).min(size.unwrap_or(limit));
        let capacity = size.filter(|&s| s <= retain).unwrap_or(rolling);
        let mut data = Vec::new();
        if data.try_reserve_exact(capacity + COPY).is_err() { data.try_reserve_exact(rolling + COPY).ok()?; }
        large_pages(&mut data);
        Some(Box::new(Self {
            first, end, window, size, check: flags & 4 != 0, pos: first, last: false,
            state: Tables::new(), hash: checksum::SEED, block: Vec::new(), base: 0,
            data,
        }))
    }
    /// Whether the entire decoded frame fits without moving history.
    pub fn retained(&self) -> bool { self.size.is_some_and(|s| s + COPY <= self.data.capacity()) }
    pub fn into_bytes(self: Box<Self>) -> Option<Vec<u8>> {
        (self.last && self.base == 0).then_some(self.data)
    }
    /// Emit consecutive blocks with their decompressed offsets. Only success verifies the checksum.
    pub fn decode(&mut self, fd: i32, mut emit: impl FnMut(usize, &[u8]) -> Option<()>) -> Option<usize> {
        if self.pos != self.first {
            self.pos = self.first;
            self.last = false;
            self.base = 0;
            self.data.clear();
            self.state = Tables::new();
            self.hash = checksum::SEED;
        }
        while !self.last {
            let (offset, bytes) = self.more(Input::File(fd), None)?;
            emit(offset, bytes)?;
        }
        Some(self.base + self.data.len())
    }
    fn more(&mut self, input: Input, collect: Option<usize>) -> Option<(usize, &[u8])> {
        if self.last || self.end - self.pos < 3 { return None; }
        let head = input.read(self.pos, 3, &mut self.block)?;
        let h = u32::from_le_bytes([head[0],head[1],head[2],0]) as usize;
        self.pos += 3;
        let (k, size) = ((h >> 1) & 3, h >> 3);
        let max = BUFFER.min(self.window);
        let packed = if k == 1 { 1 } else { size };
        if k == 3 || size > max || packed > self.end - self.pos { return None; }
        let block = input.read(self.pos, packed, &mut self.block)?;
        self.pos += packed;
        let total = self.base + self.data.len();
        let limit = self.size.or(collect).unwrap_or(MAX_FRAME);
        let space = (limit - total).min(max);
        let keep = self.window.max(BUFFER);
        if collect.is_some() {
            self.data.try_reserve(space + COPY).ok()?;
        } else if self.data.len() + space + COPY > self.data.capacity() && self.data.len() > keep {
            let discard = self.data.len() - keep;
            self.data.copy_within(discard.., 0);
            self.data.truncate(keep);
            self.base += discard;
        }
        let start = self.data.len();
        match k {
            0 if size <= space => self.data.extend_from_slice(block),
            1 if size <= space => self.data.resize(start + size, block[0]),
            2 => self.state.decode(block, &mut self.data, start + space, self.window)?,
            _ => return None,
        }
        if self.check { checksum::update(&mut self.hash, &self.data[start - total % 32..]); }
        if h & 1 != 0 {
            let n = self.base + self.data.len();
            if self.size.is_some_and(|s| n != s) || self.end - self.pos != 4 * self.check as usize { return None; }
            if self.check {
                let tail = &self.data[self.data.len() - n % 32..];
                let head = input.read(self.pos, 4, &mut self.block)?.try_into().ok()?;
                if u32::from_le_bytes(head) != checksum::finish(self.hash, n, tail) { return None; }
            }
            self.last = true;
        }
        Some((total, &self.data[start..]))
    }
}

const LL: &[i16] = &[4,3,2,2,2,2,2,2,2,2,2,2,2,1,1,1,2,2,2,2,2,2,2,2,2,3,2,1,1,1,1,1,-1,-1,-1,-1];
const ML: &[i16] = &[1,4,3,2,2,2,2,2,2,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,
    1,1,1,1,1,1,1,1,1,1,1,1,1,1,-1,-1,-1,-1,-1,-1,-1];
const OF: &[i16] = &[1,1,1,1,1,1,2,2,2,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,-1,-1,-1,-1,-1];

struct Tables { ll: Fse, ml: Fse, off: Fse, huff: Huffman, recent: [usize; 3] }
impl Tables {
    fn new() -> Self {
        Self { ll: Fse::default(), ml: Fse::default(), off: Fse::default(), huff: Huffman::default(), recent: [1, 4, 8] }
    }
    fn decode<'a>(&'a mut self, mut src: &'a [u8], out: &mut Vec<u8>, limit: usize, window: usize) -> Option<()> {
        let literals = self.huff.literals(&mut src, limit - out.len())?;
        let count = match byte(&mut src)? {
            0 => {
                if !src.is_empty() { return None; }
                out.extend_from_slice(literals);
                return Some(());
            }
            n @ 1..=127 => n as usize,
            255 => little(&mut src, 2)? + 0x7f00,
            n => ((n as usize - 128) << 8) + byte(&mut src)? as usize,
        };
        let mode = byte(&mut src)?;
        if mode & 3 != 0 || count == 0 || count > (limit - out.len()) / 3 { return None; }
        self.ll.set(&mut src, mode >> 6, LL, &LITERAL, 9)?;
        self.off.set(&mut src, mode >> 4 & 3, OF, &OFFSET, 8)?;
        self.ml.set(&mut src, mode >> 2 & 3, ML, &MATCH, 9)?;
        let seq = Sequences { tables: [&self.ll, &self.ml, &self.off], src, literals, count, limit, window };
        if rt::has(1) && rt::cpu().seven_b & (1 << 8) != 0 {
            unsafe { seq.avx2(&mut self.recent, out) }
        } else { seq.expand(&mut self.recent, out) }
    }
}

struct Sequences<'a> {
    tables: [&'a Fse; 3], src: &'a [u8], literals: &'a [u8], count: usize, limit: usize, window: usize,
}
impl Sequences<'_> {
    #[target_feature(enable = "bmi2,avx2")]
    unsafe fn avx2(self, recent: &mut [usize; 3], out: &mut Vec<u8>) -> Option<()> {
        self.expand(recent, out)
    }
    #[inline(always)]
    fn expand(self, recent: &mut [usize; 3], out: &mut Vec<u8>) -> Option<()> {
        let Self { tables: [ll, ml, off], src, mut literals, count, limit, window } = self;
        let mut bits = Bits::new(src)?;
        let mut ls = bits.take(ll.log)?;
        let mut os = bits.take(off.log)?;
        let mut ms = bits.take(ml.log)?;
        let (ll, ml, off) = (ll.steps()?, ml.steps()?, off.steps()?);
        let mut at = out.len();
        // Initialized padding lets short matches use one vector, even when the copies overlap.
        out.resize(limit + COPY, 0);
        let mut offsets = *recent;
        // Each FSE transition stays within its table of at most 512 states.
        for i in 0..count {
            let l = ll[ls & (STATES - 1)];
            let o = off[os & (STATES - 1)];
            let m = ml[ms & (STATES - 1)];
            let ([x, y, z], [u, v, w]) = bits.sequence(o, m, l, i + 1 < count)?;
            let code = o.value as usize + x;
            let len = m.value as usize + y;
            let lit = l.value as usize + z;
            ls = l.base as usize + u;
            ms = m.base as usize + v;
            os = o.base as usize + w;
            let [a, b, c] = offsets;
            offsets = if code > 3 { [code - 3, a, b] } else {
                match code + (lit == 0) as usize {
                    1 => [a, b, c], 2 => [b, a, c], 3 => [c, a, b], _ => [a - 1, a, b],
                }
            };
            let offset = offsets[0];
            if (offset.wrapping_sub(1) >= window) | (lit + len > limit - at) | (lit > literals.len()) { return None; }
            if (lit <= 8) & (literals.len() >= 8) {
                unsafe { core::ptr::copy_nonoverlapping(literals.as_ptr(), out.as_mut_ptr().add(at), 8); }
            } else if lit != 0 {
                if (lit <= 16) & (literals.len() >= 16) {
                    unsafe { core::ptr::copy_nonoverlapping(literals.as_ptr(), out.as_mut_ptr().add(at), 16); }
                } else { out[at..at + lit].copy_from_slice(&literals[..lit]); }
            }
            literals = &literals[lit..];
            at += lit;
            let from = at.checked_sub(offset)?;
            if (len <= COPY) & (offset >= len) {
                unsafe {
                    let p = out.as_mut_ptr();
                    core::ptr::copy(p.add(from), p.add(at), COPY);
                }
            } else if len <= offset { out.copy_within(from..from + len, at); }
            else if offset == 1 { let b = out[from]; out[at..at + len].fill(b); }
            else {
                let mut to = at;
                while to < at + len {
                    let n = (at + len - to).min(to - from);
                    out.copy_within(from..from + n, to);
                    to += n;
                }
            }
            at += len;
        }
        *recent = offsets;
        if bits.left != 0 || literals.len() > limit - at { return None; }
        out.truncate(at);
        out.extend_from_slice(literals);
        Some(())
    }
}
const OFFSET: [(u32, u8); 32] = {
    let mut table = [(0, 0); 32];
    let mut i = 0;
    while i < 32 { table[i] = (1 << i, i as u8); i += 1; }
    table
};
const LITERAL: [(u32, u8); 36] = lengths(false);
const MATCH: [(u32, u8); 53] = lengths(true);
const fn lengths<const N: usize>(matched: bool) -> [(u32, u8); N] {
    let mut table = [(0, 0); N];
    let (direct, bias) = if matched { (32, 3) } else { (16, 0) };
    let mut code = 0;
    while code < N {
        table[code] = if code < direct { ((code + bias) as u32, 0) }
        else if code < if matched { 43 } else { 25 } {
            let i = code - direct;
            let extra = [1,1,1,1,2,2,3,3,4,4,5][i];
            let start = [0,2,4,6,8,12,16,24,32,48,64][i];
            ((direct + bias + start) as u32, extra)
        } else {
            let n = code - if matched { 36 } else { 19 };
            ((1 << n) + bias as u32, n as u8)
        };
        code += 1;
    }
    table
}
