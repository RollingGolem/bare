// Each state is kept one table size above its index. Dropping low bits
// gives the rank within the symbol, the inverse of the decoder's Step.
use super::*;

#[derive(Clone, Copy, Default)]
struct Entry { bias: i16, delta: i16 }

struct Table {
    log: u8, entries: [Entry; 64], first: [u16; 64], next: [u16; STATES],
}
impl Table {
    fn new(log: u8, prob: &[i16]) -> Self {
        let size = 1usize << log;
        let mut table = Self { log, entries: [Entry::default(); 64], first: [0; 64], next: [0; STATES] };
        let mut symbol = [0u8; STATES];
        entropy::spread(log, prob, |i, s| symbol[i] = s as u8);
        let mut rank = [0; 64];
        let mut start = 0;
        for (s, &p) in prob.iter().enumerate() {
            let f = p.abs();
            if f == 0 { continue; }
            let b = log - f.ilog2() as u8;
            table.entries[s] = Entry { bias: start as i16 - f, delta: ((b as i16) << 11) - (f << b) };
            table.first[s] = start as u16;
            rank[s] = start;
            start += f as usize;
        }
        for (i, &s) in symbol[..size].iter().enumerate() {
            let at = &mut rank[s as usize];
            table.next[*at] = (size + i) as u16;
            *at += 1;
        }
        table
    }
    fn first(&self, s: u8) -> usize { self.next[self.first[s as usize] as usize] as usize }
    #[inline(always)]
    fn step(&self, state: &mut usize, s: u8) -> (usize, u8) {
        let e = self.entries[s as usize & 63];
        let x = *state;
        // b bits at and above f << b, one fewer below that threshold.
        let n = ((x as i32 + e.delta as i32) >> 11) as u8;
        let i = (x >> n).wrapping_add_signed(e.bias as isize);
        *state = self.next[i & (STATES - 1)] as usize;
        (x & ((1 << n) - 1), n)
    }
    fn finish(&self, bits: &mut Writer, state: usize) { bits.add(state - (1 << self.log), self.log); }
}

fn dynamic(out: &mut Vec<u8>, freq: &[u32], total: usize, log: u8) -> Table {
    let mut prob = [0i16; 53];
    let prob = &mut prob[..freq.len()];
    let mut left = 1i16 << log;
    for (p, &f) in prob.iter_mut().zip(freq) {
        if f == 0 { continue; }
        *p = (((f << log) + total as u32 / 2) / total as u32).max(1) as i16;
        left -= *p;
    }
    while left != 0 {
        let p = prob.iter_mut().max().unwrap();
        let change = left.max(1 - *p);
        *p += change;
        left -= change;
    }
    let mut bits = Writer::new(out);
    bits.add(log as usize - 5, 4);
    let mut rem = 1usize << log;
    let mut i = 0;
    while rem > 0 {
        let n = prob[i] as usize;
        let width = (rem + 1).ilog2() as u8;
        let cutoff = (2 << width) - rem - 2;
        let value = n + 1;
        bits.add(if value >= 1 << width { value + cutoff } else { value }, width + (value >= cutoff) as u8);
        rem -= n;
        i += 1;
        if n == 0 {
            let mut skip = 0;
            while prob[i] == 0 { i += 1; skip += 1; }
            while skip >= 3 { bits.add(3, 2); skip -= 3; }
            bits.add(skip, 2);
        }
        bits.flush();
    }
    bits.align();
    Table::new(log, prob)
}

pub(super) fn weights(out: &mut Vec<u8>, w: &[u8]) -> bool {
    let start = out.len();
    out.push(0);
    let mut freq = [0u32; 12];
    for &v in w { freq[v as usize] += 1; }
    if freq.iter().filter(|&&f| f != 0).count() >= 2 {
        let t = dynamic(out, &freq, w.len(), 5);
        let mut bits = Writer::new(out);
        let mut states = [0; 2];
        for (i, &s) in w.iter().enumerate().rev() {
            let x = &mut states[i & 1];
            if *x == 0 { *x = t.first(s); }
            else {
                let (value, width) = t.step(x, s);
                bits.add(value, width);
                bits.flush();
            }
        }
        t.finish(&mut bits, states[1]);
        t.finish(&mut bits, states[0]);
        bits.end();
        let size = out.len() - start - 1;
        if size < 128 && (w.len() > 128 || size < w.len().div_ceil(2)) {
            out[start] = size as u8;
            return true;
        }
    }
    if w.len() > 128 { return false; }
    out.truncate(start);
    out.push(127 + w.len() as u8);
    for p in w.chunks(2) { out.push(p[0] << 4 | p.get(1).copied().unwrap_or(0)); }
    true
}

fn choose(out: &mut Vec<u8>, freq: &[u32], count: usize, standard: &[i16], max: u8) -> (Table, u8) {
    if count >= 3 {
        if let Some(s) = freq.iter().position(|&n| n as usize == count) {
            out.push(s as u8);
            let mut prob = [0; 53];
            prob[s] = 1;
            return (Table::new(0, &prob), 1);
        }
    }
    if count < 64 { return (Table::new(if max == 8 { 5 } else { 6 }, standard), 0); }
    (dynamic(out, freq, count, (count.ilog2() as u8 - 1).clamp(6, max)), 2)
}

pub(super) fn sequences(out: &mut Vec<u8>, block: &Block) {
    let n = block.seq.len();
    if n < 128 { out.push(n as u8); }
    else if n < 0x7f00 { out.extend_from_slice(&(0x8000 | n as u16).to_be_bytes()); }
    else { out.push(255); out.extend_from_slice(&((n - 0x7f00) as u16).to_le_bytes()); }
    let Some((last, rest)) = block.seq.split_last() else { return };
    let at = out.len();
    out.push(0);
    let (l, a) = choose(out, &block.ll, n, LL, 9);
    let (o, b) = choose(out, &block.of, n, OF, 8);
    let (m, c) = choose(out, &block.ml, n, ML, 9);
    out[at] = a << 6 | b << 4 | c << 2;
    let mut bits = Writer::new(out);
    let (mut ls, mut os, mut ms) = (l.first(last.ll), o.first(last.of), m.first(last.ml));
    bits.add(last.extra, last.width);
    bits.flush();
    for s in rest.iter().rev() {
        let (x, i) = o.step(&mut os, s.of);
        let (y, j) = m.step(&mut ms, s.ml);
        let (z, k) = l.step(&mut ls, s.ll);
        bits.add(x | ((y | (z << j)) << i), i + j + k);
        if bits.used + s.width >= 64 { bits.flush(); }
        bits.add(s.extra, s.width);
        bits.flush();
    }
    m.finish(&mut bits, ms);
    o.finish(&mut bits, os);
    l.finish(&mut bits, ls);
    bits.end();
}
