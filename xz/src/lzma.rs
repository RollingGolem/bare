//! LZMA symbols within one LZMA2 chunk. Only the range coder restarts on every chunk.
use bare::prelude::*;
use core::hint::select_unpredictable as pick;

struct Range<'a> { bytes: &'a [u8], width: u32, code: u32 }

impl<'a> Range<'a> {
    fn new(src: &'a [u8]) -> Option<Self> {
        let (&[0, a, b, c, d], bytes) = src.split_first_chunk()? else { return None };
        let code = u32::from_be_bytes([a, b, c, d]);
        (code != u32::MAX).then_some(Self { bytes, width: u32::MAX, code })
    }

    #[inline(always)]
    fn normalize(&mut self) -> Option<()> {
        if self.width < 1 << 24 {
            let (&byte, rest) = self.bytes.split_first()?;
            self.bytes = rest;
            self.width <<= 8;
            self.code = self.code << 8 | u32::from(byte);
        }
        Some(())
    }

    #[inline(always)]
    fn bit(&mut self, p: &mut u16) -> Option<usize> {
        self.normalize()?;
        let split = (self.width >> 11) * u32::from(*p);
        let bit = self.code >= split;
        let other = self.width - split;
        self.code -= pick(bit, split, 0);
        self.width = pick(bit, other, split);
        // Bias by 31 to round a negative update towards zero.
        let target = pick(bit, 31, 2048);
        *p = (*p as i32 + ((target - *p as i32) >> 5)) as u16;
        Some(bit as usize)
    }

    #[inline(always)]
    fn tree<const N: usize>(&mut self, probs: &mut [u16; N]) -> Option<usize> {
        let mut node = 1;
        for _ in 0..N.ilog2() { node = 2 * node + self.bit(&mut probs[node])?; }
        Some(node - N)
    }

    #[inline(always)]
    fn reversed(&mut self, probs: &mut [u16], bits: usize) -> Option<usize> {
        let mut node = 1;
        let mut n = 0;
        for i in 0..bits {
            let b = self.bit(&mut probs[node])?;
            n |= b << i;
            node = 2 * node + b;
        }
        Some(n)
    }

    #[inline(always)]
    fn direct(&mut self, bits: usize) -> Option<usize> {
        let mut n = 0;
        for _ in 0..bits {
            self.normalize()?;
            self.width >>= 1;
            let bit = self.code >= self.width;
            self.code -= pick(bit, self.width, 0);
            if self.code == self.width { return None; }
            n = 2 * n + bit as usize;
        }
        Some(n)
    }
}

const HALF: u16 = 1024;

#[derive(Clone, Copy)]
struct Length {
    choice: [u16; 2], low: [[u16; 8]; 16], mid: [[u16; 8]; 16], high: [u16; 256],
}
impl Length {
    const NEW: Self = Self { choice: [HALF; 2], low: [[HALF; 8]; 16], mid: [[HALF; 8]; 16], high: [HALF; 256] };
    #[inline(always)]
    fn read(&mut self, r: &mut Range, pos: usize) -> Option<usize> {
        if r.bit(&mut self.choice[0])? == 0 { Some(2 + r.tree(&mut self.low[pos])?) }
        else if r.bit(&mut self.choice[1])? == 0 { Some(10 + r.tree(&mut self.mid[pos])?) }
        else { Some(18 + r.tree(&mut self.high)?) }
    }
}

struct Distance { slot: [[u16; 64]; 4], near: [u16; 128], align: [u16; 16] }
impl Distance {
    const NEW: Self = Self { slot: [[HALF; 64]; 4], near: [HALF; 128], align: [HALF; 16] };
    #[inline(always)]
    fn read(&mut self, r: &mut Range, len: usize) -> Option<usize> {
        let slot = r.tree(&mut self.slot[(len - 2).min(3)])?;
        if slot < 4 { return Some(slot + 1); }
        let bits = slot / 2 - 1;
        let base = (2 | slot & 1) << bits;
        let extra = if slot < 14 { r.reversed(&mut self.near[base..], bits)? }
            else { r.direct(bits - 4)? << 4 | r.reversed(&mut self.align, 4)? };
        Some(base + extra + 1)
    }
}

#[derive(Clone, Copy)]
struct Decision { matched: [u16; 16], long: [u16; 16], rep: [u16; 4] }
impl Decision {
    const NEW: Self = Self { matched: [HALF; 16], long: [HALF; 16], rep: [HALF; 4] };
}

pub struct Model {
    state: usize, recent: [usize; 4], decisions: [Decision; 12],
    lengths: [Length; 2], distance: Distance, literals: Vec<[u16; 768]>,
    lc: usize, literal_mask: usize, pos_mask: usize,
}

impl Model {
    pub fn new() -> Self {
        Self { state: 0, recent: [1; 4], decisions: [Decision::NEW; 12], lengths: [Length::NEW; 2],
            distance: Distance::NEW, literals: Vec::new(), lc: 0, literal_mask: 0, pos_mask: 0 }
    }

    pub fn reset(&mut self, props: u8) -> Option<()> {
        let v = props as usize;
        let (lc, lp, pb) = (v % 9, v / 9 % 5, v / 45);
        if lc + lp > 4 || pb > 4 { return None; }
        let mut tables = core::mem::take(&mut self.literals);
        tables.clear();
        tables.try_reserve_exact(1 << (lc + lp)).ok()?;
        tables.resize(1 << (lc + lp), [HALF; 768]);
        *self = Self { lc, literal_mask: (1 << lp) - 1, pos_mask: (1 << pb) - 1,
            literals: tables, ..Self::new() };
        Some(())
    }

    #[inline(always)]
    fn literal(&mut self, r: &mut Range, pos: usize, prev: u8, prediction: Option<u8>) -> Option<u8> {
        let ctx = ((pos & self.literal_mask) << self.lc) | ((prev as usize) >> (8 - self.lc));
        let table = &mut self.literals[ctx];
        let mut node = 1;
        if let Some(expected) = prediction {
            for i in (0..8).rev() {
                let hint = ((expected >> i) & 1) as usize;
                let bit = r.bit(&mut table[256 * (hint + 1) + node])?;
                node = 2 * node + bit;
                if bit != hint { break; }
            }
        }
        while node < 256 { node = 2 * node + r.bit(&mut table[node])?; }
        Some(node as u8)
    }

    #[inline(never)]
    pub fn chunk(&mut self, src: &[u8], out: &mut [u8], mut at: usize, mut pos: usize, dict: usize) -> Option<()> {
        let mut r = Range::new(src)?;
        let mut state = self.state;
        let mut recent = self.recent;
        while at < out.len() {
            let d = &mut self.decisions[state];
            let p = pos & (self.pos_mask & 15);
            if r.bit(&mut d.matched[p])? == 0 {
                let prev = if pos == 0 { 0 } else { out[at.checked_sub(1)?] };
                let hint = if state < 7 { None } else { Some(out[at.checked_sub(recent[0])?]) };
                out[at] = self.literal(&mut r, pos, prev, hint)?;
                state = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 4, 5][state];
                at += 1;
                pos += 1;
                continue;
            }
            let len;
            if r.bit(&mut d.rep[0])? == 0 {
                len = self.lengths[0].read(&mut r, p)?;
                let distance = self.distance.read(&mut r, len)?;
                recent = [distance, recent[0], recent[1], recent[2]];
                state = if state < 7 { 7 } else { 10 };
            } else {
                if r.bit(&mut d.rep[1])? != 0 {
                    let i = if r.bit(&mut d.rep[2])? == 0 { 1 } else { 2 + r.bit(&mut d.rep[3])? };
                    recent[..=i].rotate_right(1);
                } else if r.bit(&mut d.long[p])? == 0 {
                    if pos == 0 { return None; }
                    out[at] = out[at.checked_sub(recent[0])?];
                    state = if state < 7 { 9 } else { 11 };
                    at += 1;
                    pos += 1;
                    continue;
                }
                len = self.lengths[1].read(&mut r, p)?;
                state = if state < 7 { 8 } else { 11 };
            }
            let offset = recent[0];
            if offset > dict.min(pos) || len > out.len() - at { return None; }
            let from = at.checked_sub(offset)?;
            if len <= offset { out.copy_within(from..from + len, at); }
            else if offset == 1 { let byte = out[from]; out[at..at + len].fill(byte); }
            else {
                let mut to = at;
                while to < at + len {
                    let n = (to - from).min(at + len - to);
                    out.copy_within(from..from + n, to);
                    to += n;
                }
            }
            at += len;
            pos += len;
        }
        self.state = state;
        self.recent = recent;
        r.normalize()?;
        (r.bytes.is_empty() && r.code == 0).then_some(())
    }
}
