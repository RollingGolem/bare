// An LZ77 dictionary spanning two 32 KiB windows. Position zero ends a hash chain.
use super::{codes, Input, Emit, LEN, DIST, FIXED, ORDER};
use alloc::{vec, vec::Vec};

const W: usize = 32768;
const LOOKAHEAD: usize = 262;
const MAX_DIST: usize = W - LOOKAHEAD;
const BLOCK: usize = W - 1;
// A good match shortens the search. Large matches skip lookahead altogether.
const LEVEL: [(usize, usize, usize, usize); 9] = [
    (4, 4, 8, 4), (4, 5, 16, 8), (4, 6, 32, 32),
    (4, 4, 16, 16), (8, 16, 32, 32), (8, 16, 128, 128),
    (8, 32, 128, 256), (32, 128, 258, 1024), (32, 258, 258, 4096),
];
struct Dictionary {
    head: Vec<u16>, prev: Vec<u16>, good: usize, lazy: usize, nice: usize, tries: usize,
}
impl Dictionary {
    fn new(level: u8) -> Self {
        let (good, lazy, nice, tries) = LEVEL[level as usize - 1];
        Self { head: vec![0; W], prev: vec![0; W], good, lazy, nice, tries }
    }
    fn slide(&mut self) {
        use core::arch::x86_64::*;
        for table in [&mut self.head, &mut self.prev] {
            for part in table.as_chunks_mut::<8>().0 {
                unsafe {
                    let p = part.as_mut_ptr().cast();
                    _mm_storeu_si128(p, _mm_subs_epu16(_mm_loadu_si128(p), _mm_set1_epi16(W as i16)));
                }
            }
        }
    }
    #[inline]
    fn insert(&mut self, s: &[u8], p: usize) -> usize {
        let key = ((s[0] as usize) << 10 ^ (s[1] as usize) << 5 ^ s[2] as usize) & (W - 1);
        let last = core::mem::replace(&mut self.head[key], p as u16);
        self.prev[p & (W - 1)] = last;
        last as usize
    }
    #[inline]
    fn insert_range(&mut self, s: &[u8], mut start: usize, end: usize, distance: usize) {
        if distance == 1 && end - start >= 8 {
            // All full triples in a single-byte run share the same hash.
            self.insert(&s[end - 3..], end - 3);
            for p in start..end - 2 { self.prev[p & (W - 1)] = (p - 1) as u16; }
            start = end - 2;
        }
        for (i, bytes) in s[start..end + 2].windows(3).enumerate() { self.insert(bytes, start + i); }
    }
    #[inline(always)]
    fn search(&self, s: &[u8], p: usize, mut q: usize, prev: usize) -> (usize, usize) {
        let mut best = prev.max(2);
        let mut distance = 0;
        let limit = p.saturating_sub(MAX_DIST);
        if q == 0 || q < limit { return (1, 0); }
        let tries = if best >= self.good { self.tries / 4 } else { self.tries };
        // Both offsets fit in 16 bits. The window has another 258 bytes for lookahead.
        let pair = |i: usize| unsafe { s.as_ptr().add(i).cast::<u16>().read_unaligned() };
        let prefix = pair(p);
        let mut suffix = pair(p + best - 1);
        for _ in 0..tries {
            let next = self.prev[q & (W - 1)] as usize;
            if (pair(q + best - 1) == suffix) & (pair(q) == prefix) {
                let mut n = 2;
                while n < 258 {
                    let load = |i: usize| unsafe { s.as_ptr().add(i).cast::<u64>().read_unaligned() };
                    let diff = load(p + n) ^ load(q + n);
                    if diff != 0 { n += diff.trailing_zeros() as usize / 8; break; }
                    n += 8;
                }
                if n > best {
                    best = n;
                    distance = p - q;
                    if n >= self.nice { break; }
                    suffix = pair(p + best - 1);
                }
            }
            q = next;
            if q <= limit { break; }
        }
        if distance == 0 { (1, 0) } else { (best, distance) }
    }
}

// Lowest frequency first. On ties, merge the shallower trees first.
fn sift(heap: &mut [u16], key: &[u32], mut i: usize) {
    let item = heap[i];
    while i * 2 < heap.len() {
        let mut j = i * 2;
        if j + 1 < heap.len() && key[heap[j + 1] as usize] <= key[heap[j] as usize] { j += 1; }
        if key[item as usize] <= key[heap[j] as usize] { break; }
        heap[i] = heap[j];
        i = j;
    }
    heap[i] = item;
}
fn lengths(freq: &[u16], lens: &mut [u8], limit: usize) -> usize {
    let (mut heap, mut key, mut parent, mut order) = ([0u16; 287], [0u32; 572], [0u16; 572], [0u16; 572]);
    let (mut n, mut high) = (0, 0);
    for (i, &f) in freq.iter().enumerate() {
        if f != 0 { key[i] = (f as u32) << 8; n += 1; heap[n] = i as u16; high = i; }
    }
    if n == 0 { key[0] = 256; n = 1; }
    while n < 2 {
        let i = if high < 2 { high += 1; high } else { 0 };
        key[i] = 256;
        n += 1;
        heap[n] = i as u16;
    }
    for i in (1..=n / 2).rev() { sift(&mut heap[..=n], &key, i); }
    let mut used = 0;
    while n > 1 {
        let a = heap[1] as usize;
        heap[1] = heap[n];
        n -= 1;
        sift(&mut heap[..=n], &key, 1);
        let b = heap[1] as usize;
        let k = freq.len() + used / 2;
        key[k] = (key[a] & !255) + (key[b] & !255) + (key[a] & 255).max(key[b] & 255) + 1;
        parent[a] = k as u16; parent[b] = k as u16;
        order[used] = a as u16; order[used + 1] = b as u16;
        used += 2;
        heap[1] = k as u16;
        sift(&mut heap[..=n], &key, 1);
    }
    let (mut count, mut overflow) = ([0usize; 16], 0i32);
    let mut depth = [0u8; 572];
    for &i in order[..used].iter().rev() {
        let k = i as usize;
        let mut d = depth[parent[k] as usize] as usize + 1;
        if d > limit { overflow += 1; d = limit; }
        depth[k] = d as u8;
        if k < freq.len() { lens[k] = d as u8; count[d] += 1; }
    }
    if overflow > 0 {
        // Split a shorter code and retire an overlong leaf until the tree fits.
        while overflow > 0 {
            let mut k = limit - 1;
            while count[k] == 0 { k -= 1; }
            count[k] -= 1;
            count[k + 1] += 2;
            count[limit] -= 1;
            overflow -= 2;
        }
        let mut k = limit;
        for &i in &order[..used] {
            if i as usize >= freq.len() { continue; }
            while count[k] == 0 { k -= 1; }
            lens[i as usize] = k as u8;
            count[k] -= 1;
        }
    }
    high + 1
}
#[derive(Default)]
struct Bits { buf: Vec<u8>, bits: u64, used: u32 }
impl Bits {
    #[inline(always)]
    fn push(&mut self, value: u32, n: u8) {
        self.bits |= (value as u64) << self.used;
        self.used += n as u32;
        if self.used >= 32 {
            self.buf.extend_from_slice(&(self.bits as u32).to_le_bytes());
            self.bits >>= 32;
            self.used -= 32;
        }
    }
    fn align(&mut self) {
        self.buf.extend_from_slice(&self.bits.to_le_bytes()[..self.used.div_ceil(8) as usize]);
        self.bits = 0;
        self.used = 0;
    }
}

struct Header {
    freq: [u16; 19], seq: Vec<(u8, u8, u8)>, extra: usize,
}
impl Header {
    fn add(&mut self, sym: u8, value: usize, n: u8) {
        self.seq.push((sym, value as u8, n));
        self.freq[sym as usize] += 1;
        self.extra += n as usize;
    }
    fn runs(&mut self, mut s: &[u8]) {
        while !s.is_empty() {
            let l = s[0];
            let mut n = s.iter().take_while(|&&x| x == l).count();
            s = &s[n..];
            if l != 0 { self.add(l, 0, 0); n -= 1; }
            while n >= 3 {
                if l != 0 { let k = n.min(6); self.add(16, k - 3, 2); n -= k; }
                else if n >= 11 { let k = n.min(138); self.add(18, k - 11, 7); n -= k; }
                else { self.add(17, n - 3, 3); n = 0; }
            }
            for _ in 0..n { self.add(l, 0, 0); }
        }
    }
}

struct Block {
    tokens: Vec<u32>, lit: [u16; 286], dist: [u16; 30], extra: usize, matches: usize, distance_bits: usize,
}
fn cost(freq: &[u16], lens: &[u8]) -> usize {
    freq.iter().zip(lens).map(|(&n, &l)| n as usize * l as usize).sum()
}

impl Block {
    fn new() -> Self {
        Self { tokens: Vec::with_capacity(BLOCK), lit: [0; 286], dist: [0; 30], extra: 0, matches: 0, distance_bits: 0 }
    }
    fn literal(&mut self, b: u8) {
        self.tokens.push(b as u32);
        self.lit[b as usize] += 1;
    }
    fn copy(&mut self, n: usize, d: usize) {
        let l = match n {
            258 => 28,
            3..=10 => n - 3,
            _ => { let b = (n - 3).ilog2() as usize - 2; (b + 1) * 4 + ((n - 3) >> b & 3) }
        };
        let k = if d <= 4 { d - 1 }
            else { let b = (d - 1).ilog2() as usize - 1; (b + 1) * 2 + ((d - 1) >> b & 1) };
        let (base, x) = LEN[l];
        let (offset, y) = DIST[k];
        self.lit[257 + l] += 1;
        self.dist[k] += 1;
        self.extra += (x + y) as usize;
        self.distance_bits += 5 + y as usize;
        self.matches += 1;
        self.tokens.push(((257 + l) | (n - base as usize) << 9 | k << 14 | (d - offset as usize) << 19) as u32);
    }
    fn full(&self, bytes: usize, level: u8) -> bool {
        let n = self.tokens.len();
        n == BLOCK || level > 2 && n & 4095 == 0 && self.matches < n / 2 && n + self.distance_bits / 8 < bytes / 2
    }
    fn finish(&mut self, out: &mut Bits, raw: Option<&[u8]>, last: bool) {
        self.lit[256] = 1;
        let (mut lit, mut dist, mut meta) = ([0u8; 288], [0u8; 32], [0u8; 19]);
        let nl = lengths(&self.lit, &mut lit, 15);
        let nd = lengths(&self.dist, &mut dist, 15);
        let mut h = Header { freq: [0; 19], seq: Vec::new(), extra: 0 };
        h.runs(&lit[..nl]); h.runs(&dist[..nd]);
        lengths(&h.freq, &mut meta, 7);
        let nc = ORDER.iter().rposition(|&i| meta[i] != 0).map_or(4, |i| (i + 1).max(4));
        let table = 14 + nc * 3 + h.extra + cost(&h.freq, &meta);
        let dynamic = (3 + table + self.extra + cost(&self.lit, &lit) + cost(&self.dist, &dist)).div_ceil(8);
        let fixed = (3 + self.extra + cost(&self.lit, &FIXED) + self.matches * 5).div_ceil(8);
        out.push(last as u32, 1);
        if let Some(raw) = raw.filter(|s| s.len() <= 65535 && s.len() + 4 <= fixed.min(dynamic)) {
            out.push(0, 2); out.align();
            let len = raw.len() as u16;
            out.buf.extend_from_slice(&len.to_le_bytes());
            out.buf.extend_from_slice(&(!len).to_le_bytes());
            out.buf.extend_from_slice(raw);
        } else {
            if fixed <= dynamic {
                out.push(1, 2); lit = FIXED; dist.fill(5);
            } else {
                out.push(2, 2);
                out.push((nl - 257) as u32, 5); out.push((nd - 1) as u32, 5); out.push((nc - 4) as u32, 4);
                for &i in &ORDER[..nc] { out.push(meta[i] as u32, 3); }
                let code = codes(&meta);
                for (sym, v, n) in h.seq {
                    out.push(code[sym as usize] as u32, meta[sym as usize]);
                    out.push(v as u32, n);
                }
            }
            let lc = codes(&lit);
            let dc = codes(&dist);
            for &t in &self.tokens {
                let l = t as usize & 511;
                out.push(lc[l] as u32, lit[l]);
                if l >= 257 {
                    out.push(t >> 9 & 31, LEN[l - 257].1);
                    let d = (t >> 14 & 31) as usize;
                    out.push(dc[d] as u32, dist[d]);
                    out.push(t >> 19, DIST[d].1);
                }
            }
            out.push(lc[256] as u32, lit[256]);
        }
        self.tokens.clear(); self.lit.fill(0); self.dist.fill(0);
        self.matches = 0; self.extra = 0; self.distance_bits = 0;
    }
}

/// Raw DEFLATE with gzip's search effort, block boundaries and Huffman tie breaking.
#[derive(Default)]
pub struct Encoder { window: Vec<u8>, member: bool }
impl Encoder {
    /// Info-ZIP stops at the first match reaching the end of the member.
    pub fn for_zip() -> Self { Self { window: Vec::new(), member: true } }

    pub fn deflate(&mut self, input: &mut dyn Input, level: u8, emit: &mut Emit) -> Option<()> {
        self.window.resize(2 * W + 258, 0);
        encode(&mut self.window, input, level, emit, self.member)
    }
}

#[inline(never)]
fn encode(window: &mut [u8], input: &mut dyn Input, level: u8, emit: &mut Emit, member: bool) -> Option<()> {
    if !(1..=9).contains(&level) { return None; }
    let mut dict = Dictionary::new(level);
    let mut b = Block::new();
    let mut out = Bits::default();
    let (mut p, mut start) = (0usize, 0isize);
    let mut pending = (0, 0);
    // gzip breaks ties using the preceding window, even across files, after two zeros at EOF.
    let data = input.chunk(0, 2 * W)?;
    let mut used = data.len().min(2 * W);
    window[..used].copy_from_slice(&data[..used]);
    let mut have = used;
    let mut eof = false;
    window[have..have + 2].fill(0);
    while p < have {
        if !eof && have - p < LOOKAHEAD {
            if p >= W + MAX_DIST {
                window.copy_within(W..2 * W, 0);
                let data = input.chunk(used, W)?;
                used = data.len().min(W);
                window[W..W + used].copy_from_slice(&data[..used]);
                have = have - W + used;
                window[have..have + 2].fill(0);
                p -= W;
                start -= W as isize;
                dict.slide();
            }
            eof = have - p < LOOKAHEAD;
        }
        let s = &window[..];
        let before = p as isize - start;
        let mut best = (1, 0);
        if p + 2 < have && p <= W + MAX_DIST {
            let q = dict.insert(&s[p..], p);
            if pending.0 < dict.lazy {
                if member { dict.nice = dict.nice.min(have - p); }
                best = dict.search(s, p, q, pending.0);
                best.0 = best.0.min(have - p);
                if level > 3 && best.0 == 3 && best.1 > 4096 { best = (1, 0); }
            }
        }
        if level <= 3 {
            if best.0 > 1 {
                b.copy(best.0, best.1);
                if best.0 <= dict.lazy {
                    dict.insert_range(s, p + 1, p + best.0, best.1);
                }
            } else { b.literal(s[p]); }
            p += best.0;
        } else if pending.0 >= 3 && best.0 <= pending.0 {
            b.copy(pending.0, pending.1);
            let end = p + pending.0 - 1;
            dict.insert_range(s, p + 1, end, pending.1);
            p = end;
            pending = (0, 0);
        } else {
            let emit = pending.0 != 0;
            pending = best;
            p += 1;
            if !emit { continue; }
            b.literal(s[p - 2]);
        }
        let end = p - (pending.0 != 0) as usize;
        if b.full(before as usize, level) {
            b.finish(&mut out, s.get(start as usize..end), false);
            emit(&out.buf)?;
            out.buf.clear();
            start = end as isize;
        }
    }
    if pending.0 != 0 { b.literal(window[p - 1]); }
    b.finish(&mut out, window.get(start as usize..p), true);
    input.chunk(used, 0)?;
    out.align();
    emit(&out.buf)
}
