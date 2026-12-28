use super::*;

/// Decode a file range with pread. Only success verifies every block and member CRC.
pub fn decode(fd: i32, start: usize, len: usize, limit: usize, mut emit: impl FnMut(usize, &[u8]) -> Option<()>) -> Option<usize> {
    let range = Some((start, start.checked_add(len)?));
    Decoder::default().streams(Input { fd, range }, 0, limit, &mut |pos, b| emit(pos, b).ok_or(Stop)).ok()
}

type Emit<'a> = dyn FnMut(usize, &[u8]) -> Result<()> + 'a;
#[derive(Default)]
pub(super) struct Decoder { rows: Vec<u32>, stream: Vec<[u8; LANES]> }
impl Decoder {
    pub(super) fn streams(&mut self, input: Input, verbose: usize, limit: usize, emit: &mut Emit) -> Result<usize> {
        let mut bits = Bits { input, buf: vec![0; BUFFER + 8], at: 0, end: 0 };
        let mut out = Output { emit, mode: Mode::new(false, false), limit, offset: 0, used: 0, buf: vec![0; CHUNK + 259] };
        let mut first = true;
        loop {
            match bits.member(self, &mut out, verbose) {
                Ok(()) => out.send(out.used)?,
                Err(Magic) if !first => return Err(Trailing),
                Err(e @ (Short | Data)) => {
                    // The command publishes complete 5000-byte reads before an error.
                    let n = out.used.saturating_sub((e == Data) as usize);
                    out.send(n - n % 5000)?;
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
            bits.at = bits.at.next_multiple_of(8);
            if bits.at == bits.end && !bits.more()? { return Ok(out.offset); }
            first = false;
        }
    }
}

// Bits are read most significant first. Eight bytes of padding keep lookahead in bounds.
struct Bits { input: Input, buf: Vec<u8>, at: usize, end: usize }
impl Bits {
    fn more(&mut self) -> Result<bool> {
        let used = self.at / 8;
        self.buf.copy_within(used..self.end / 8, 0);
        self.at -= used * 8;
        self.end -= used * 8;
        let n = self.input.read(&mut self.buf[self.end / 8..BUFFER])?;
        self.end += n * 8;
        Ok(n != 0)
    }
    #[inline(always)]
    fn peek(&self) -> u32 {
        let x = u64::from_be_bytes(*self.buf[self.at / 8..].first_chunk().unwrap());
        ((x << (self.at & 7)) >> 32) as u32
    }
    fn get(&mut self, width: usize) -> Result<u32> {
        while self.at + width > self.end { if !self.more()? { return Err(Short); } }
        let x = self.peek() >> (32 - width);
        self.at += width;
        Ok(x)
    }
    fn member(&mut self, workspace: &mut Decoder, out: &mut Output, verbose: usize) -> Result<()> {
        for &b in MAGIC { if self.get(8)? != b as u32 { return Err(Magic); } }
        let level = self.get(8)? as u8;
        if !(b'1'..=b'9').contains(&level) { return Err(Magic); }
        let size = (level - b'0') as usize * 100000;
        let mut combined = 0u32;
        for index in 1usize.. {
            let marker = match self.get(8)? as u8 {
                b'1' => BLOCK, 0x17 => END, _ => return Err(Data),
            };
            for &b in &marker[1..] { if self.get(8)? != b as u32 { return Err(Data); } }
            if marker == END {
                let crc = self.get(32)?;
                if verbose >= 3 { note(format!("\n    combined CRCs: stored = 0x{crc:08x}, computed = 0x{combined:08x}").as_bytes()); }
                return if combined == crc { Ok(()) } else { Err(Data) };
            }
            if verbose >= 2 { note(format!("\n    [{index}: huff+mtf ").as_bytes()); }
            let crc = self.get(32)?;
            let random = self.get(1)? != 0;
            let start = self.get(24)? as usize;
            if start > size + 10 { return Err(Data); }
            let tt = &mut workspace.rows;
            self.block(tt, size)?;
            if start >= tt.len() { return Err(Data); }
            if verbose >= 2 { note(b"rt+rld"); }
            let actual = out.expand(tt, start, random, &mut workspace.stream)?;
            if verbose >= 3 { note(format!(" {{0x{crc:08x}, 0x{actual:08x}}}").as_bytes()); }
            if verbose >= 2 { note(b"]"); }
            if actual != crc { return Err(Data); }
            combined = combined.rotate_left(1) ^ crc;
        }
        unreachable!()
    }

    fn block(&mut self, tt: &mut Vec<u32>, size: usize) -> Result<()> {
        let ranges = self.get(16)?;
        let mut masks = [0; 16];
        for (i, mask) in masks.iter_mut().enumerate() {
            if ranges & (0x8000 >> i) != 0 { *mask = self.get(16)? as u16; }
        }
        let (mut mtf, used) = alphabet(masks);
        if used == 0 { return Err(Data); }
        let groups = self.get(3)? as usize;
        let count = self.get(15)? as usize;
        if !(2..=6).contains(&groups) || count == 0 { return Err(Data); }
        let mut order = [0, 1, 2, 3, 4, 5];
        let mut selectors = Vec::with_capacity(count);
        for _ in 0..count {
            let mut i = 0;
            while self.get(1)? != 0 { i += 1; if i >= groups { return Err(Data); } }
            selectors.push(move_front(&mut order, i));
        }
        let mut tables = Vec::with_capacity(groups);
        for _ in 0..groups { tables.push(Huffman::read(self, used + 2)?); }
        tt.clear();
        tt.try_reserve_exact(size).map_err(|_| Io(12))?;
        let mut spans = Vec::new();
        let mut freq = [0usize; 256];
        let (mut run, mut weight) = (0, 1);
        let mut selected = selectors.into_iter();
        'data: loop {
            let selector = selected.next().ok_or(Data)?;
            let table = &tables[selector as usize];
            for _ in 0..GROUP {
                let symbol = table.symbol(self)?;
                if symbol < 2 {
                    run += (symbol + 1) * weight;
                    if run > size - tt.len() { return Err(Data); }
                    weight <<= 1;
                    continue;
                }
                if run != 0 {
                    if run >= 128 { spans.push((tt.len() as u32, run as u32)); }
                    freq[mtf[0] as usize] += run;
                    tt.resize(tt.len() + run, mtf[0] as u32);
                    (run, weight) = (0, 1);
                }
                if symbol == used + 1 { break 'data; }
                if tt.len() == size { return Err(Data); }
                let byte = move_front(&mut mtf, symbol - 1);
                freq[byte as usize] += 1;
                tt.push(byte as u32);
            }
        }
        // Stable sort the last column. The high bits link each first-column row to its successor.
        let mut sum = 0;
        for f in &mut freq { let n = *f; *f = sum; sum += n; }
        let mut i = 0;
        for (end, n) in spans.into_iter().chain(core::iter::once((tt.len() as u32, 0))) {
            while i < end {
                let row = &mut freq[tt[i as usize] as u8 as usize];
                tt[*row] |= i << 8;
                *row += 1;
                i += 1;
            }
            if n == 0 { break; }
            let row = &mut freq[tt[i as usize] as u8 as usize];
            for (j, v) in tt[*row..*row + n as usize].iter_mut().enumerate() { *v |= (i + j as u32) << 8; }
            *row += n as usize;
            i += n;
        }
        Ok(())
    }
}

const FAST: usize = 10;
const MAX: usize = 20;
struct Huffman {
    direct: [u16; 1 << FAST], end: [u32; MAX + 1], delta: [i32; MAX + 1], symbols: [u16; SYMBOLS],
}
impl Huffman {
    fn read(bits: &mut Bits, n: usize) -> Result<Self> {
        let mut lengths = [0usize; SYMBOLS];
        let mut counts = [0; MAX + 1];
        let mut k = bits.get(5)? as usize;
        for width in &mut lengths[..n] {
            loop {
                if !(1..=MAX).contains(&k) { return Err(Data); }
                if bits.get(1)? == 0 { break; }
                if bits.get(1)? == 0 { k += 1; } else { k -= 1; }
            }
            *width = k;
            counts[k] += 1;
        }
        let mut h = Self { direct: [0; 1 << FAST], end: [0; MAX + 1], delta: [0; MAX + 1], symbols: [0; SYMBOLS] };
        let mut next = [0; MAX + 1];
        let mut total = 0;
        for width in 1..=MAX {
            next[width] = h.end[width - 1] * 2;
            h.end[width] = next[width] + counts[width];
            h.delta[width] = total - next[width] as i32;
            total += counts[width] as i32;
        }
        for (i, &width) in lengths[..n].iter().enumerate() {
            let code = next[width];
            next[width] += 1;
            if code >= 1 << width { continue; } // unaddressable code in a redundant table
            if width <= FAST {
                let a = (code as usize) << (FAST - width);
                h.direct[a..a + (1 << (FAST - width))].fill((i * 32 + width) as u16);
            } else { h.symbols[(code as i32 + h.delta[width]) as usize] = i as u16; }
        }
        Ok(h)
    }
    #[inline(always)]
    fn symbol(&self, bits: &mut Bits) -> Result<usize> {
        while bits.at + MAX > bits.end { if !bits.more()? { break; } }
        let x = bits.peek();
        let entry = self.direct[(x >> (32 - FAST)) as usize] as usize;
        if entry != 0 {
            bits.at += entry & 31;
            return if bits.at <= bits.end { Ok(entry >> 5) } else { Err(Short) };
        }
        for width in FAST + 1..=MAX {
            let code = x >> (32 - width);
            if code < self.end[width] {
                bits.at += width;
                if bits.at > bits.end { return Err(Short); }
                return Ok(self.symbols[(code as i32 + self.delta[width]) as usize] as usize);
            }
        }
        Err(if bits.at + MAX >= bits.end { Short } else { Data })
    }
}

const CHUNK: usize = 60000;
struct Output<'a> {
    emit: &'a mut Emit<'a>, mode: Mode, limit: usize, offset: usize, used: usize, buf: Vec<u8>,
}
impl Output<'_> {
    fn send(&mut self, n: usize) -> Result<()> {
        if n == 0 { return Ok(()); }
        if n > self.limit - self.offset { return Err(Stop); }
        (self.emit)(self.offset, &self.buf[..n])?;
        self.offset += n;
        self.buf.copy_within(n..self.used, 0);
        self.used -= n;
        Ok(())
    }
    #[inline(never)]
    fn expand(&mut self, tt: &mut [u32], start: usize, random: bool, stream: &mut Vec<[u8; LANES]>) -> Result<u32> {
        let mut at = tt[start] >> 8;
        let first = tt[at as usize] as u8;
        let pieces = if tt.len() >= 65536 {
            at = MARK;
            stream.clear();
            stream.try_reserve_exact(tt.len() / LANES).map_err(|_| Io(12))?;
            split(tt, start, stream)
        } else { Vec::new() };
        let mut carry = 0;
        let (mut next, mut index) = (RANDOM[0] as usize - 2, 1);
        let mut base = self.used;
        let mut crc = !0;
        let mut lane = 0;
        let mut rows = &stream[..0];
        let mut raw = [0; 4096];
        let mut done = 0;
        while done < tt.len() {
            let n = (tt.len() - done).min(raw.len() - carry);
            let data = &mut raw[carry..carry + n];
            let mut pos = 0;
            while pos < n {
                if !rows.is_empty() {
                    let k = rows.len().min(n - pos);
                    for (slot, row) in data[pos..pos + k].iter_mut().zip(rows) { *slot = row[lane]; }
                    rows = &rows[k..];
                    pos += k;
                } else if at >= MARK {
                    let p = &pieces[(at - MARK) as usize];
                    lane = p.begin % LANES;
                    rows = &stream[p.begin / LANES..p.end];
                    at = p.next;
                } else {
                    while at < MARK && pos < n {
                        let v = tt[at as usize];
                        at = v >> 8;
                        data[pos] = v as u8;
                        pos += 1;
                    }
                }
            }
            if random {
                while next < done + n {
                    data[next - done] ^= 1;
                    next += RANDOM[index] as usize;
                    index = (index + 1) & 511;
                }
            }
            done += n;
            let end = carry + n;
            let mut src = &raw[..end];
            while src.len() >= 5 || done == tt.len() && !src.is_empty() {
                let b = src[0];
                if src.len() >= 4 && src[..4] == [b; 4] {
                    // A missing count is detected after the transform wraps to its first byte.
                    let len = 4 + src.get(4).copied().unwrap_or(first) as usize;
                    self.buf[self.used..self.used + len].fill(b);
                    self.used += len;
                    if src.len() == 4 { return Err(Data); }
                    src = &src[5..];
                } else {
                    self.buf[self.used] = b;
                    self.used += 1;
                    src = &src[1..];
                }
                if self.used > CHUNK {
                    crc = self.mode.update::<false>(crc, &self.buf[base..CHUNK]);
                    self.send(CHUNK)?;
                    base = 0;
                }
            }
            carry = src.len();
            raw.copy_within(end - carry..end, 0);
        }
        Ok(!self.mode.update::<false>(crc, &self.buf[base..self.used]))
    }
}

// Walk independent pieces of the inverse permutation in parallel. Sampled rows end
// a piece. A marked successor links to its piece instead of the next raw row.
const LANES: usize = 8;
const MARK: u32 = 1 << 23;
struct Piece { begin: usize, end: usize, next: u32 }

fn split(tt: &mut [u32], start: usize, stream: &mut Vec<[u8; LANES]>) -> Vec<Piece> {
    let mut pieces = Vec::with_capacity(2 + tt.len() / 4096);
    for i in core::iter::once(start).chain((0..tt.len()).step_by(4096).filter(|&i| i != start)) {
        let k = pieces.len();
        pieces.push(Piece { begin: k % LANES, end: 0, next: tt[i] >> 8 });
        tt[i] = ((MARK | k as u32) << 8) | (tt[i] & 255);
    }
    // Each row belongs to at most one piece. Finish the last partial batch in order.
    let mut active: [usize; LANES] = core::array::from_fn(|i| i);
    let mut row: [u32; LANES] = core::array::from_fn(|i| pieces[i].next);
    let mut free = LANES;
    while free < pieces.len() {
        let nodes = row.map(|r| tt[r as usize]);
        row = nodes.map(|x| x >> 8);
        stream.push(nodes.map(|x| x as u8));
        if nodes.iter().fold(0, |a, b| a | b) >> 31 != 0 {
            for i in 0..LANES {
                if row[i] < MARK || free == pieces.len() { continue; }
                let p = &mut pieces[active[i]];
                p.end = stream.len();
                p.next = row[i];
                active[i] = free;
                pieces[free].begin = stream.len() * LANES + i;
                row[i] = pieces[free].next;
                free += 1;
            }
        }
    }
    for i in 0..LANES {
        let p = &mut pieces[active[i]];
        p.end = stream.len();
        p.next = row[i];
    }
    pieces
}

// Bit-flip intervals in legacy randomised blocks.
const RANDOM: [u16; 512] = [
    619,720,127,481,931,816,813,233,566,247,985,724,205,454,863,491,
    741,242,949,214,733,859,335,708,621,574,73,654,730,472,419,436,
    278,496,867,210,399,680,480,51,878,465,811,169,869,675,611,697,
    867,561,862,687,507,283,482,129,807,591,733,623,150,238,59,379,
    684,877,625,169,643,105,170,607,520,932,727,476,693,425,174,647,
    73,122,335,530,442,853,695,249,445,515,909,545,703,919,874,474,
    882,500,594,612,641,801,220,162,819,984,589,513,495,799,161,604,
    958,533,221,400,386,867,600,782,382,596,414,171,516,375,682,485,
    911,276,98,553,163,354,666,933,424,341,533,870,227,730,475,186,
    263,647,537,686,600,224,469,68,770,919,190,373,294,822,808,206,
    184,943,795,384,383,461,404,758,839,887,715,67,618,276,204,918,
    873,777,604,560,951,160,578,722,79,804,96,409,713,940,652,934,
    970,447,318,353,859,672,112,785,645,863,803,350,139,93,354,99,
    820,908,609,772,154,274,580,184,79,626,630,742,653,282,762,623,
    680,81,927,626,789,125,411,521,938,300,821,78,343,175,128,250,
    170,774,972,275,999,639,495,78,352,126,857,956,358,619,580,124,
    737,594,701,612,669,112,134,694,363,992,809,743,168,974,944,375,
    748,52,600,747,642,182,862,81,344,805,988,739,511,655,814,334,
    249,515,897,955,664,981,649,113,974,459,893,228,433,837,553,268,
    926,240,102,654,459,51,686,754,806,760,493,403,415,394,687,700,
    946,670,656,610,738,392,760,799,887,653,978,321,576,617,626,502,
    894,679,243,440,680,879,194,572,640,724,926,56,204,700,707,151,
    457,449,797,195,791,558,945,679,297,59,87,824,713,663,412,693,
    342,606,134,108,571,364,631,212,174,643,304,329,343,97,430,751,
    497,314,983,374,822,928,140,206,73,263,980,736,876,478,430,305,
    170,514,364,692,829,82,855,953,676,246,369,970,294,750,807,827,
    150,790,288,923,804,378,215,828,592,281,565,555,710,82,896,831,
    547,261,524,462,293,465,502,56,661,821,976,991,658,869,905,758,
    745,193,768,550,608,933,378,286,215,979,792,961,61,688,793,644,
    986,403,106,366,905,644,372,567,466,434,645,210,389,550,919,135,
    780,773,635,389,707,100,626,958,165,504,920,176,193,713,857,265,
    203,50,668,108,645,990,626,197,510,357,358,850,858,364,936,638,
];
