use super::*;
use bare::fs;
use crate::sort::rotations;

pub(super) fn compress(mut input: Input, level: u8) -> Result<()> {
    let mut encoder = Encoder::new(1, level).map_err(Io)?;
    let mut data = vec![0; BUFFER];
    loop {
        let n = input.read(&mut data)?;
        if n == 0 { return encoder.finish().map_err(Io); }
        encoder.write(&data[..n]).map_err(Io)?;
    }
}

/// A single bzip2 member. The caller owns the output descriptor.
pub struct Encoder {
    block: Vec<u8>, rows: Vec<u32>, limit: usize, mode: Mode,
    last: u8, count: u8, crc: u32, out: Writer,
}
impl Encoder {
    pub fn new(fd: i32, level: u8) -> fs::Io<Self> {
        if !(1..=9).contains(&level) { return Err(22); }
        let size = level as usize * 100000;
        let mut out = Writer { fd, bytes: Vec::with_capacity(BUFFER + 16384), word: 0, bits: 0, combined: 0 };
        out.bytes.extend(MAGIC);
        out.bytes.push(b'0' + level);
        let mut block = Vec::new();
        let mut rows = Vec::new();
        block.try_reserve_exact(size).map_err(|_| 12)?;
        rows.try_reserve_exact(size + 1).map_err(|_| 12)?;
        Ok(Self {
            block, rows, limit: size - 19, mode: Mode::new(false, false),
            last: 0, count: 0, crc: !0, out,
        })
    }
    pub fn write(&mut self, data: &[u8]) -> fs::Io<()> {
        let mut begin = 0;
        let (mut last, mut count) = (self.last, self.count);
        for (i, &b) in data.iter().enumerate() {
            if b != last || count == 255 {
                run(&mut self.block, last, count);
                if self.block.len() >= self.limit {
                    self.crc = self.mode.update::<false>(self.crc, &data[begin..i]);
                    self.out.block(&self.block, &mut self.rows, !self.crc)?;
                    self.crc = !0;
                    begin = i;
                    self.block.clear();
                }
                last = b;
                count = 0;
            }
            count += 1;
        }
        (self.last, self.count) = (last, count);
        self.crc = self.mode.update::<false>(self.crc, &data[begin..]);
        Ok(())
    }
    pub fn finish(mut self) -> fs::Io<()> {
        run(&mut self.block, self.last, self.count);
        if !self.block.is_empty() { self.out.block(&self.block, &mut self.rows, !self.crc)?; }
        let out = &mut self.out;
        out.marker(END, out.combined);
        let tail = ((out.word << (32 - out.bits)) as u32).to_be_bytes();
        out.bytes.extend_from_slice(&tail[..out.bits.div_ceil(8) as usize]);
        out.flush()
    }
}

fn run(block: &mut Vec<u8>, b: u8, count: u8) {
    if count == 1 { block.push(b); return; }
    block.resize(block.len() + count.min(4) as usize, b);
    if count >= 4 { block.push(count - 4); }
}

struct Writer { fd: i32, bytes: Vec<u8>, word: u64, bits: u32, combined: u32 }
impl Writer {
    fn put(&mut self, n: u32, value: u32) {
        self.word = (self.word << n) | value as u64;
        self.bits += n;
        if self.bits >= 32 {
            self.bits -= 32;
            self.bytes.extend_from_slice(&((self.word >> self.bits) as u32).to_be_bytes());
        }
    }
    fn flush(&mut self) -> fs::Io<()> {
        sys::write_all(self.fd, &self.bytes)?;
        self.bytes.clear();
        Ok(())
    }
    fn marker(&mut self, tag: &[u8], crc: u32) {
        for &b in tag { self.put(8, b as u32); }
        self.put(32, crc);
    }
    fn block(&mut self, data: &[u8], rows: &mut Vec<u32>, crc: u32) -> fs::Io<()> {
        self.combined = self.combined.rotate_left(1) ^ crc;
        self.marker(BLOCK, crc);
        rows.resize(data.len() + 1, 0);
        let start = rotations(data, &mut rows[..data.len()]);
        self.put(25, start as u32);
        let mut masks = [0u16; 16];
        for &b in data { masks[b as usize >> 4] |= 0x8000 >> (b & 15); }
        for &mask in &masks { self.put(1, (mask != 0) as u32); }
        for &mask in &masks { if mask != 0 { self.put(16, mask as u32); } }
        let (mut alphabet, used) = alphabet(masks);
        let alphabet = &mut alphabet[..used];
        let len = if rt::has(2) {
            #[expect(unsafe_code, reason = "AVX-512BW checked before dispatch")]
            unsafe { ranks_wide(data, rows, alphabet) }
        } else {
            ranks(data, rows, alphabet[0], used, |b| {
                let j = rt::memchr(alphabet, b).unwrap();
                move_front(alphabet, j);
                j as u32
            })
        };
        self.symbols(&rows[..len], used + 2)
    }

    fn symbols(&mut self, data: &[u32], n: usize) -> fs::Io<()> {
        let groups = match data.len() { 0..200 => 2, 200..600 => 3, 600..1200 => 4, 1200..2400 => 5, _ => 6 };
        let mut freq = [0usize; SYMBOLS];
        for &s in data { freq[s as usize] += 1; }
        let mut lens = [[15u8; SYMBOLS]; 6];
        let (mut start, mut left) = (0, data.len());
        for t in (0..groups).rev() {
            let (mut end, mut sum) = (start, 0);
            while end < n && sum < left / (t + 1) { sum += freq[end]; end += 1; }
            if t != 0 && end > start + 1 && (groups - t) % 2 == 0 { end -= 1; sum -= freq[end]; }
            lens[t][start..end].fill(0);
            start = end;
            left -= sum;
        }
        let mut selectors = Vec::with_capacity(data.len().div_ceil(GROUP));
        for _ in 0..4 {
            // Each of the six 10-bit lanes holds at most 50 * 17 bits of cost.
            let mut cost = [0u64; SYMBOLS];
            for table in &lens[..groups] {
                for j in 0..n { cost[j] = (cost[j] << 10) | table[j] as u64; }
            }
            selectors.clear();
            let mut counts = [[0u32; SYMBOLS]; 6];
            for chunk in data.chunks(GROUP) {
                let mut sum = chunk.iter().map(|&s| cost[s as usize]).sum::<u64>();
                let (mut chosen, mut best) = (0, u64::MAX);
                for t in (0..groups).rev() {
                    if sum & 1023 <= best { best = sum & 1023; chosen = t; }
                    sum >>= 10;
                }
                selectors.push(chosen as u8);
                for &s in chunk { counts[chosen][s as usize] += 1; }
            }
            for t in 0..groups { lengths(&mut counts[t][..n], &mut lens[t][..n]); }
        }
        self.put(3, groups as u32);
        self.put(15, selectors.len() as u32);
        let mut order = [0, 1, 2, 3, 4, 5];
        for &t in &selectors {
            let rank = order.iter().position(|&x| x == t).unwrap();
            move_front(&mut order, rank);
            self.put(rank as u32 + 1, (2 << rank) - 2);
        }
        let mut codes = [[0; SYMBOLS]; 6];
        for t in 0..groups {
            let mut curr = lens[t][0];
            self.put(5, curr as u32);
            let mut next = [0u32; 18];
            for &k in &lens[t][..n] {
                while curr < k { self.put(2, 2); curr += 1; }
                while curr > k { self.put(2, 3); curr -= 1; }
                self.put(1, 0);
                next[k as usize] += 1;
            }
            let mut first = 0;
            for x in &mut next[1..] { let count = *x; *x = first; first = (first + count) * 2; }
            for j in 0..n {
                let k = lens[t][j] as usize;
                codes[t][j] = (next[k] << 5) | k as u32;
                next[k] += 1;
            }
        }
        for (chunk, t) in data.chunks(GROUP).zip(selectors) {
            if self.bytes.len() >= BUFFER { self.flush()?; }
            let table = &codes[t as usize];
            for &s in chunk {
                let code = table[s as usize];
                self.put(code & 31, code >> 5);
            }
        }
        Ok(())
    }
}

// Heap keys order subtrees by frequency and then height.
fn lengths(freq: &mut [u32], lengths: &mut [u8]) {
    let mut heap = [0u64; SYMBOLS + 1];
    let mut children = [(0, 0); SYMBOLS];
    let mut depth = [0u8; 2 * SYMBOLS];
    let n = freq.len();
    loop {
        let mut size = 0;
        for id in 0..2*n - 1 {
            let weight = if id < n { freq[id].max(1) << 8 } else {
                let mut pop = || {
                    let node = heap[1];
                    let tail = heap[size];
                    size -= 1;
                    let mut i = 1;
                    while i * 2 <= size {
                        let mut j = i * 2;
                        if j < size && heap[j+1] >> 16 < heap[j] >> 16 { j += 1; }
                        if tail >> 16 < heap[j] >> 16 { break; }
                        heap[i] = heap[j];
                        i = j;
                    }
                    heap[i] = tail;
                    node
                };
                let (a, b) = (pop(), pop());
                children[id - n] = (a as u16, b as u16);
                let (a, b) = ((a >> 16) as u32, (b >> 16) as u32);
                (a & !255) + (b & !255) + (a & 255).max(b & 255) + 1
            };
            size += 1;
            let mut i = size;
            while i > 1 && (weight as u64) < heap[i / 2] >> 16 { heap[i] = heap[i / 2]; i /= 2; }
            heap[i] = ((weight as u64) << 16) | id as u64;
        }
        for i in (0..n-1).rev() {
            let (a, b) = children[i];
            depth[a as usize] = depth[n+i] + 1;
            depth[b as usize] = depth[n+i] + 1;
        }
        if depth[..n].iter().all(|&x| x <= 17) { lengths.copy_from_slice(&depth[..n]); return; }
        for x in freq.iter_mut() { *x = *x / 2 + 1; }
    }
}

#[target_feature(enable = "avx512f,avx512bw")]
fn ranks_wide(data: &[u8], rows: &mut [u32], alphabet: &[u8]) -> usize {
    use core::arch::x86_64::*;
    let mut inverse = [0; 256];
    for (i, &b) in alphabet.iter().enumerate() { inverse[b as usize] = i as u8; }
    ranks(data, rows, alphabet[0], alphabet.len(), |b| {
        let r = inverse[b as usize];
        let limit = _mm512_set1_epi8(r as i8);
        for chunk in inverse.as_chunks_mut::<64>().0 {
            let v = bare::simd::load64(chunk);
            let next = _mm512_mask_add_epi8(v, _mm512_cmplt_epu8_mask(v, limit), v, _mm512_set1_epi8(1));
            *chunk = bare::simd::bytes64(_mm512_maskz_mov_epi8(_mm512_cmpneq_epu8_mask(v, limit), next));
        }
        r as u32
    })
}

// Ranks replace consumed rows in place. Zero runs use binary digits worth 1 and 2.
#[inline(always)]
fn ranks(data: &[u8], rows: &mut [u32], mut front: u8, used: usize, mut rank: impl FnMut(u8) -> u32) -> usize {
    let (mut len, mut run) = (0, 1);
    for i in 0..=data.len() {
        let b = if i == data.len() { 0 } else {
            let row = rows[i] as usize;
            let b = data[if row == 0 { data.len() - 1 } else { row - 1 }];
            if b == front { run += 1; continue; }
            b
        };
        while run > 1 {
            rows[len] = run & 1;
            len += 1;
            run >>= 1;
        }
        if i == data.len() { rows[len] = used as u32 + 1; break; }
        rows[len] = rank(b) + 1;
        front = b;
        len += 1;
    }
    len + 1
}
