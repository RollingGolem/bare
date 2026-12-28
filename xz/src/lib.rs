//! XZ streams with a single LZMA2 filter. File offsets are never advanced.
#![no_std]

use bare::{fs, prelude::*};
use check::{crc32, Check};
use lzma::Model;

mod check;
mod command;
mod lzma;
pub use command::main;

pub const MAGIC: &[u8] = b"\xfd7zXZ\0";
const BUFFER: usize = 128 << 10;
const MAX_BLOCKS: usize = 65536;
const MAX_SIZE: usize = 1 << 30;
const MAX_INPUT: usize = 2 << 30;
const RETAIN: usize = 64 << 20;

#[derive(Clone, Copy)]
enum Input<'a> { File(i32), Bytes(&'a [u8]) }

struct Reader<'a> {
    input: Input<'a>, start: usize, end: usize, base: usize, buf: Vec<u8>,
}
impl<'a> Reader<'a> {
    fn new(input: Input<'a>, start: usize, end: usize) -> Self {
        Self { input, start, end, base: 0, buf: Vec::new() }
    }

    fn get(&mut self, pos: usize, n: usize, backwards: bool) -> Option<&[u8]> {
        if pos < self.start || n > self.end.checked_sub(pos)? { return None; }
        let fd = match self.input {
            Input::Bytes(bytes) => return bytes.get(pos..pos + n),
            Input::File(fd) => fd,
        };
        if pos < self.base || pos + n > self.base + self.buf.len() {
            let len = BUFFER.max(n).min(self.end - self.start);
            let base = if backwards { (pos + n).saturating_sub(len).max(self.start) }
                else { pos.min(self.end - len) };
            self.buf.try_reserve_exact(len.saturating_sub(self.buf.len())).ok()?;
            self.buf.resize(len, 0);
            if fs::pread(fd, base, &mut self.buf).is_err() {
                self.buf.clear();
                return None;
            }
            self.base = base;
        }
        let i = pos - self.base;
        Some(&self.buf[i..i + n])
    }

    // Stream Padding is a multiple of four, even between concatenated Streams.
    fn unpad(&mut self, mut end: usize) -> Option<usize> {
        let limit = end.saturating_sub((1 << 20) + 4).max(self.start);
        while end > limit {
            let at = end.saturating_sub(4096).max(limit);
            if let Some(i) = self.get(at, end - at, true)?.iter().rposition(|&b| b != 0) {
                let tail = at + i + 1;
                return ((end - tail) % 4 == 0).then_some(tail);
            }
            end = at;
        }
        None
    }

    // Work backwards, bounding the whole request before allocating any dictionary.
    fn index(&mut self, limit: usize) -> Option<(Vec<Block>, usize)> {
        let mut blocks = Vec::new();
        let mut total = 0;
        let mut end = self.end;
        for _ in 0..4096 {
            end = self.unpad(end)?;
            let footer = end.checked_sub(12)?;
            let f = self.get(footer, 12, true)?;
            let id = f[9];
            if &f[10..] != b"YZ" || f[8] != 0 || f[..4] != crc32(&f[4..10]).to_le_bytes() { return None; }
            Check::new(id)?;
            let len = (u32::from_le_bytes(f[4..8].try_into().ok()?) as usize + 1) * 4;
            if len > 18 * MAX_BLOCKS + 16 { return None; }
            let index = footer.checked_sub(len)?;
            let available = index.checked_sub(self.start + 12)?;
            let mut records = checked(self.get(index, len, true)?)?.strip_prefix(&[0])?;
            let n = vli(&mut records)?;
            let first = blocks.len();
            if n > MAX_BLOCKS - first || n > records.len() / 2 { return None; }
            blocks.try_reserve(n).ok()?;
            let mut packed = 0;
            for _ in 0..n {
                let unpadded = vli(&mut records)?;
                let size = vli(&mut records)?;
                if unpadded < 5 || unpadded > available.checked_sub(packed)? || size > limit - total { return None; }
                blocks.push(Block { at: packed, unpadded, size, id });
                packed += unpadded.next_multiple_of(4);
                total += size;
            }
            if records.len() > 3 || !zero(records) { return None; }
            let start = index.checked_sub(packed)?;
            end = start.checked_sub(12)?;
            let header = self.get(end, 12, true)?.strip_prefix(MAGIC)?;
            if checked(header)? != [0, id] { return None; }
            for b in &mut blocks[first..] { b.at += start; }
            blocks[first..].reverse();
            if end == self.start {
                blocks.reverse();
                return Some((blocks, total));
            }
        }
        None
    }
}

fn zero(bytes: &[u8]) -> bool { bytes.iter().all(|&b| b == 0) }
fn checked(bytes: &[u8]) -> Option<&[u8]> {
    let (body, sum) = bytes.split_last_chunk::<4>()?;
    (crc32(body).to_le_bytes() == *sum).then_some(body)
}
fn vli(bytes: &mut &[u8]) -> Option<usize> {
    let mut n = 0;
    for shift in (0..63).step_by(7) {
        let (&b, rest) = bytes.split_first()?;
        *bytes = rest;
        n |= ((b & 127) as usize) << shift;
        if b < 128 { return (shift == 0 || b != 0).then_some(n); }
    }
    None
}

struct Chunks<'a, 'b> { src: &'a mut Reader<'b>, pos: usize, end: usize }
impl Chunks<'_, '_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if n > self.end - self.pos { return None; }
        self.pos += n;
        self.src.get(self.pos - n, n, false)
    }
    fn byte(&mut self) -> Option<u8> { Some(self.take(1)?[0]) }
    fn size(&mut self) -> Option<usize> { Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?) as usize + 1) }
}

fn reserve(data: &mut Vec<u8>, n: usize) -> Option<()> {
    if data.capacity() < n {
        data.try_reserve_exact(n).ok()?;
        if n >= 2 << 20 {
            unsafe { bare::rt::call(28, data.as_mut_ptr() as usize, data.capacity(), 14, 0, 0, 0); } // MADV_HUGEPAGE
        }
    }
    Some(())
}

struct Block { at: usize, unpadded: usize, size: usize, id: u8 }
impl Block {
    fn header(&self, r: &mut Reader, end: usize) -> Option<(usize, usize)> {
        let len = (r.get(self.at, 1, false)?[0] as usize + 1) * 4;
        if len < 8 || self.at + len >= end { return None; }
        let header = checked(r.get(self.at, len, false)?)?;
        let flags = header[1];
        let mut fields = &header[2..];
        if flags & 0x3f != 0 || flags & 64 != 0 && vli(&mut fields)? != end - self.at - len
            || flags & 128 != 0 && vli(&mut fields)? != self.size { return None; }
        let (&props, padding) = fields.strip_prefix(&[0x21, 1])?.split_first()?;
        if props > 28 || !zero(padding) { return None; } // 64 MiB, the largest xz preset
        let dict = (2 | (props as usize & 1)) << (11 + props / 2);
        Some((self.at + len, dict))
    }

    fn decode(&self, r: &mut Reader, model: &mut Model, data: &mut Vec<u8>, retain: bool,
        base: usize, emit: &mut dyn FnMut(usize, &[u8]) -> Option<()>) -> Option<()> {
        let mut check = Check::new(self.id)?;
        let end = self.at + self.unpadded.checked_sub(check.len())?;
        let (pos, dict) = self.header(r, end)?;
        let mut chunks = Chunks { src: r, pos, end };
        if !retain {
            data.clear();
            let room = dict + dict.clamp(2 << 20, 8 << 20);
            reserve(data, self.size.min(room))?;
        }
        let (mut sent, mut history, mut props, mut reset) = (0, 0, None, true);
        // Limit work on streams made of tiny chunks or repeated model resets.
        let mut budget = 16 + self.size / 1024;
        let mut resets = 4 + self.size / 32768;
        loop {
            let control = chunks.byte()?;
            if control == 0 { break; }
            budget = budget.checked_sub(1)?;
            if control == 1 || control >= 0xe0 {
                history = 0;
                props = None;
            } else if sent == 0 { return None; }
            let mut n = chunks.size()?;
            let packed = match control {
                1 | 2 => { reset = true; n }
                0x80.. => {
                    n += ((control & 31) as usize) << 16;
                    let len = chunks.size()?;
                    if control >= 0xc0 { props = Some(chunks.byte()?); }
                    if control >= 0xa0 {
                        resets = resets.checked_sub(1)?;
                        model.reset(props?)?;
                        reset = false;
                    }
                    if reset { return None; }
                    len
                }
                _ => return None,
            };
            if n > self.size - sent { return None; }
            let bytes = chunks.take(packed)?;
            if data.len() + n > data.capacity() {
                if retain { return None; }
                let discard = data.len().checked_sub(dict)?;
                data.copy_within(discard.., 0);
                data.truncate(dict);
            }
            let at = data.len();
            if control < 0x80 { data.extend_from_slice(bytes); }
            else {
                data.resize(at + n, 0);
                model.chunk(bytes, data, at, history, dict)?;
            }
            check.update(data, at, sent);
            emit(base + sent, &data[at..])?;
            sent += n;
            history += n;
        }
        if sent != self.size || chunks.pos != end { return None; }
        let pad = self.unpadded.wrapping_neg() & 3;
        let (padding, sum) = r.get(end, pad + check.len(), false)?.split_at(pad);
        (zero(padding) && check.verify(data, sent, sum)).then_some(())
    }
}

pub struct Decoder<'a> {
    src: Reader<'a>, blocks: Vec<Block>, size: usize, data: Vec<u8>, retain: bool, verified: bool,
}

impl Decoder<'static> {
    /// Inspect the selected file range without changing the offset. Keep the descriptor open and stable.
    pub fn open(fd: i32, start: usize, len: usize, retain: usize) -> Option<Self> {
        Self::new(Input::File(fd), start, len, MAX_SIZE, retain)
    }
}

impl<'a> Decoder<'a> {
    fn new(input: Input<'a>, start: usize, len: usize, limit: usize, retain: usize) -> Option<Self> {
        let end = start.checked_add(len)?;
        if end > i64::MAX as usize || !(32..=MAX_INPUT).contains(&len) || len % 4 != 0 { return None; }
        let mut src = Reader::new(input, start, end);
        let (blocks, size) = src.index(limit.min(MAX_SIZE))?;
        let retain = size <= retain.min(RETAIN);
        Some(Self { src, blocks, size, data: Vec::new(), retain, verified: false })
    }
    pub fn retained(&self) -> bool { self.retain }
    pub fn into_bytes(self) -> Option<Vec<u8>> { (self.verified && self.retain).then_some(self.data) }

    /// Replay from the beginning. Chunks are provisional until the entire range has passed verification.
    pub fn decode(&mut self, mut emit: impl FnMut(usize, &[u8]) -> Option<()>) -> Option<usize> {
        self.data.clear();
        self.verified = false;
        if self.retain { reserve(&mut self.data, self.size)?; }
        let mut model = Model::new();
        let mut base = 0;
        for block in &self.blocks {
            block.decode(&mut self.src, &mut model, &mut self.data, self.retain, base, &mut emit)?;
            base += block.size;
        }
        self.verified = true;
        Some(self.size)
    }
}

fn collect(input: Input, start: usize, len: usize, limit: usize) -> Option<Vec<u8>> {
    let mut d = Decoder::new(input, start, len, limit.min(RETAIN), RETAIN)?;
    d.decode(|_, _| Some(()))?;
    d.into_bytes()
}

/// Return complete verified output, bounded by limit and 64 MiB.
pub fn from_slice(src: &[u8], limit: usize) -> Option<Vec<u8>> {
    collect(Input::Bytes(src), 0, src.len(), limit)
}
/// Like from_slice, reading only the specified file range without changing its offset.
pub fn from_file(fd: i32, start: usize, len: usize, limit: usize) -> Option<Vec<u8>> {
    collect(Input::File(fd), start, len, limit)
}
