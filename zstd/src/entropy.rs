// RFC 8878 §4. The tables are described from the front, but codes come off the end.
use super::*;

pub struct Bits<'a> { bytes: &'a [u8], pub left: usize, head: u64 }
impl<'a> Bits<'a> {
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        let left = (bytes.len().checked_sub(1)? * 8) + bytes.last()?.checked_ilog2()? as usize;
        let mut first = [0; 8];
        let n = bytes.len().min(8);
        first[..n].copy_from_slice(&bytes[..n]);
        Some(Self { bytes, left, head: u64::from_le_bytes(first) })
    }
    #[inline(always)]
    fn top(&self) -> u64 {
        let n = (self.left + 7) >> 3;
        if n < 8 { self.head.wrapping_shl((64 - self.left) as u32) }
        else { u64::from_le_bytes(self.bytes[n - 8..n].try_into().unwrap()) << (8 * n - self.left) }
    }
    // Called with at least 57 bits remaining, so the ending byte has seven predecessors.
    #[inline(always)]
    unsafe fn word(&self) -> usize {
        self.bytes.as_ptr().add(((self.left + 7) >> 3) - 8).cast::<usize>().read_unaligned()
    }
    #[inline(always)]
    unsafe fn marked(&self) -> usize { (self.word() << (self.left.wrapping_neg() & 7)) | 1 }
    #[inline(always)]
    pub fn sequence(&mut self, o: Step, m: Step, l: Step, more: bool) -> Option<([usize; 3], [usize; 3])> {
        let added = o.extra + m.extra + l.extra;
        let states = l.bits + m.bits + o.bits;
        let total = added + states;
        let (v, w) = if (total <= 56) & (self.left >= 57) & more {
            let shift = (self.left.wrapping_neg() & 7) + total as usize;
            let word = unsafe { self.word() };
            self.left -= total as usize;
            let all = word.wrapping_shr(shift.wrapping_neg() as u32) & ((1 << total) - 1);
            (all >> states, all & ((1 << states) - 1))
        } else { self.long_sequence(added, if more { states } else { 0 })? };
        let split = |v: usize, a: u8, b: u8| [v >> (a+b), (v >> b) & ((1 << a) - 1), v & ((1 << b) - 1)];
        let xyz = if m.extra | l.extra == 0 { [v, 0, 0] } else { split(v, m.extra, l.extra) };
        Some((xyz, split(w, m.bits, o.bits)))
    }
    #[cold]
    fn long_sequence(&mut self, added: u8, states: u8) -> Option<(usize, usize)> {
        Some((self.take(added)?, self.take(states)?))
    }
    #[inline(always)]
    pub fn take(&mut self, n: u8) -> Option<usize> {
        if n == 0 { return Some(0); }
        let v = self.top() >> (64 - n);
        self.left = self.left.checked_sub(n as usize)?;
        Some(v as usize)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Step { pub extra: u8, pub bits: u8, pub base: u16, pub value: u32 }
impl Step {
    #[inline(always)]
    pub fn next(self, bits: &mut Bits) -> Option<usize> { Some(self.base as usize + bits.take(self.bits)?) }
}
pub const STATES: usize = 1 << 9;
#[derive(Default)]
pub struct Fse { pub log: u8, table: Vec<Step>, predefined: bool }
impl Fse {
    pub fn steps(&self) -> Option<&[Step; STATES]> { self.table.as_slice().try_into().ok() }
    pub fn set(&mut self, src: &mut &[u8], mode: u8, standard: &[i16], values: &[(u32, u8)], limit: u8) -> Option<()> {
        match mode {
            0 if !self.predefined => {
                self.build(if limit == 8 { 5 } else { 6 }, standard)?;
                self.predefined = true;
            }
            1 => {
                let symbol = byte(src)?;
                if symbol as usize >= values.len() { return None; }
                self.predefined = false;
                self.log = 0;
                self.table.clear();
                self.table.push(Step { value: symbol as u32, ..Step::default() });
            }
            2 => self.read(src, values.len(), limit)?,
            3 if self.table.is_empty() => return None,
            _ => return Some(()),
        }
        for step in &mut self.table { (step.value, step.extra) = values[step.value as usize]; }
        self.table.resize(STATES, Step::default());
        Some(())
    }
    fn read(&mut self, src: &mut &[u8], count: usize, limit: u8) -> Option<()> {
        let log = (src.first()? & 15) + 5;
        if log > limit { return None; }
        let mut pos = 4usize;
        let mut get = |n: u32| {
            let b = src.get(pos >> 3..)?;
            let v = b.first().copied()? as usize | ((*b.get(1).unwrap_or(&0) as usize) << 8)
                | ((*b.get(2).unwrap_or(&0) as usize) << 16);
            let start = pos & 7;
            pos += n as usize;
            (pos <= src.len() * 8).then_some((v >> start) & ((1 << n) - 1))
        };
        let mut prob = [0i16; 53];
        let (mut i, mut rem) = (0usize, 1usize << log);
        while rem != 0 {
            if i >= count { return None; }
            let width = (rem + 1).ilog2();
            let cutoff = (2 << width) - rem - 2;
            let mut v = get(width)?;
            if v >= cutoff && get(1)? != 0 { v += (1 << width) - cutoff; }
            let p = v as i16 - 1;
            rem = rem.checked_sub(p.unsigned_abs() as usize)?;
            prob[i] = p;
            i += 1;
            if p == 0 {
                loop {
                    let skip = get(2)?;
                    i += skip;
                    if i >= count { return None; }
                    if skip != 3 { break; }
                }
            }
        }
        take(src, pos.div_ceil(8))?;
        self.build(log, &prob[..i])
    }
    fn build(&mut self, log: u8, prob: &[i16]) -> Option<()> {
        let size = 1usize << log;
        self.log = log;
        self.predefined = false;
        self.table.resize(size, Step::default());
        let mut next = [0u16; 53];
        if prob.iter().filter(|&&n| n != 0).count() < 2 { return None; }
        for (s, &n) in prob.iter().enumerate() { next[s] = n.unsigned_abs(); }
        spread(log, prob, |i, s| self.table[i].value = s as u32);
        for t in &mut self.table {
            let n = &mut next[t.value as usize];
            t.bits = log - n.ilog2() as u8;
            t.base = (*n << t.bits) - size as u16;
            *n += 1;
        }
        Some(())
    }
}

pub(super) fn spread(log: u8, prob: &[i16], mut set: impl FnMut(usize, usize)) {
    let size = 1usize << log;
    let mut high = size;
    for (s, &n) in prob.iter().enumerate() {
        if n < 0 { high -= 1; set(high, s); }
    }
    let mut i = 0;
    let step = size / 2 + size / 8 + 3;
    for (s, &n) in prob.iter().enumerate() {
        for _ in 0..n {
            set(i, s);
            loop {
                i = (i + step) & (size - 1);
                if i < high { break; }
            }
        }
    }
}

#[derive(Default)]
pub struct Huffman {
    shift: u8, codes: Vec<u16>, pairs: Vec<u32>, literals: Vec<u8>,
}
impl Huffman {
    fn build(&mut self, src: &mut &[u8]) -> Option<()> {
        let mut weights = [0u8; 256];
        let header = byte(src)? as usize;
        let n = if header >= 128 {
            let n = header - 127;
            let raw = take(src, n.div_ceil(2))?;
            for i in 0..n { weights[i] = if i & 1 == 0 { raw[i / 2] >> 4 } else { raw[i / 2] & 15 }; }
            n
        } else {
            let mut block = take(src, header)?;
            let mut f = Fse::default();
            f.read(&mut block, 12, 6)?;
            let mut bits = Bits::new(block)?;
            let mut a = bits.take(f.log)?;
            let mut b = bits.take(f.log)?;
            let mut i = 0;
            loop {
                if i >= 254 { return None; }
                let state = *f.table.get(a)?;
                weights[i] = state.value as u8;
                i += 1;
                if let Some(next) = state.next(&mut bits) { (a, b) = (b, next); }
                else { weights[i] = f.table.get(b)?.value as u8; break i + 1; }
            }
        };
        let mut count = [0usize; 12];
        let mut total = 0usize;
        for &w in &weights[..n] {
            *count.get_mut(w as usize)? += 1;
            if w != 0 { total += 1 << (w - 1); }
        }
        let depth = total.checked_ilog2()? as usize + 1;
        if depth > 11 { return None; }
        let left = (1usize << depth) - total;
        if !left.is_power_of_two() { return None; }
        weights[n] = left.ilog2() as u8 + 1;
        count[weights[n] as usize] += 1;
        if count[1] < 2 || count[1] % 2 != 0 { return None; }
        let mut off = 0;
        for (shift, n) in count[1..=depth].iter_mut().enumerate() {
            let start = off;
            off += *n << shift;
            *n = start;
        }
        self.pairs.clear();
        self.shift = (64 - depth) as u8;
        self.codes.resize(1 << depth, 0);
        for (sym, &w) in weights[..=n].iter().enumerate() {
            if w == 0 { continue; }
            let p = &mut count[w as usize];
            let end = *p + (1 << (w - 1));
            let code = ((depth + 1 - w as usize) << 8) | sym;
            self.codes.get_mut(*p..end)?.fill(code as u16);
            *p = end;
        }
        Some(())
    }
    fn stream(&mut self, src: &[u8], len: usize) -> Option<()> {
        let mut bits = Bits::new(src)?;
        let at = self.literals.len();
        self.literals.resize(at + len, 0);
        for out in &mut self.literals[at..] {
            let code = *self.codes.get((bits.top() >> self.shift) as usize)?;
            bits.left = bits.left.checked_sub((code >> 8) as usize)?;
            *out = code as u8;
        }
        (bits.left == 0).then_some(())
    }
    // At depth five every eleven-bit prefix yields two symbols.
    #[target_feature(enable = "bmi2")]
    unsafe fn doubles(table: &[u32; 2048], bits: &mut [Bits; 4], dst: &mut [u8], part: usize) -> usize {
        let mut pos = 0;
        while pos + 10 <= dst.len() - part * 3 &&
              bits[0].left >= 57 && bits[1].left >= 57 && bits[2].left >= 57 && bits[3].left >= 57 {
            // A marker in bit zero tracks the number of bits consumed by five lookups.
            let mut words = [bits[0].marked(), bits[1].marked(), bits[2].marked(), bits[3].marked()];
            macro_rules! emit {
                ($i:literal) => {{
                    let x = table[(words[$i] >> 53) as usize];
                    dst.as_mut_ptr().add(pos + $i * part).cast::<u16>().write_unaligned((x >> 8) as u16);
                    words[$i] <<= x as u8;
                }};
            }
            macro_rules! round { () => { emit!(0); emit!(1); emit!(2); emit!(3); pos += 2; }; }
            round!(); round!(); round!(); round!(); round!();
            for i in 0..4 { bits[i].left -= words[i].trailing_zeros() as usize; }
        }
        pos
    }
    // The front eleven bits often identify two symbols. Four independent streams hide lookup latency.
    fn four(&mut self, mut block: &[u8], n: usize) -> Option<()> {
        let part = n.div_ceil(4);
        if part * 3 > n { return None; }
        let mut jumps = take(&mut block, 6)?;
        let mut stream = || Bits::new(take(&mut block, little(&mut jumps, 2)?)?);
        let mut bits = [stream()?, stream()?, stream()?, Bits::new(block)?];
        let mut at = [0, part, part * 2, part * 3];
        let end = [part, part * 2, part * 3, n];
        self.literals.resize(n, 0);
        if n >= 4096 {
            if self.pairs.is_empty() {
                let shift = self.shift - 53;
                self.pairs.resize(2048, 0);
                for (i, pair) in self.pairs.iter_mut().enumerate() {
                    let a = self.codes[i >> shift] as u32;
                    let b = self.codes[((i << (a >> 8)) & 2047) >> shift] as u32;
                    let both = (a >> 8) + (b >> 8);
                    *pair = if both <= 11 { (a & 255) << 8 | (b & 255) << 16 | both | 2 << 24 }
                        else { (a & 255) << 8 | (a >> 8) | 1 << 24 };
                }
            }
            let table: &[u32; 2048] = self.pairs.as_slice().try_into().unwrap();
            if self.shift >= 59 && rt::cpu().seven_b & (1 << 8) != 0 {
                let count = unsafe { Self::doubles(table, &mut bits, &mut self.literals, part) };
                for pos in &mut at { *pos += count; }
            }
            while (0..4).all(|i| bits[i].left >= 57 && at[i] + 10 <= end[i]) {
                // The low bit records how many of the upper 55 bits we used.
                let mut words = unsafe { [bits[0].marked(), bits[1].marked(), bits[2].marked(), bits[3].marked()] };
                for _ in 0..5 {
                    macro_rules! emit {
                        ($i:literal) => {{
                            let x = table[(words[$i] >> 53) as usize];
                            // Ten bytes of room per stream, five writes advancing by one or two.
                            unsafe { self.literals.as_mut_ptr().add(at[$i]).cast::<u16>().write_unaligned((x >> 8) as u16); }
                            at[$i] += (x >> 24) as usize;
                            let width = x as u8;
                            words[$i] <<= width;
                        }};
                    }
                    emit!(0); emit!(1); emit!(2); emit!(3);
                }
                for i in 0..4 { bits[i].left -= words[i].trailing_zeros() as usize; }
            }
        }
        for i in 0..4 {
            for dst in &mut self.literals[at[i]..end[i]] {
                let value = self.codes[(bits[i].top() >> self.shift) as usize];
                bits[i].left = bits[i].left.checked_sub((value >> 8) as usize)?;
                *dst = value as u8;
            }
            if bits[i].left != 0 { return None; }
        }
        Some(())
    }
    pub fn literals<'a>(&'a mut self, src: &mut &'a [u8], max: usize) -> Option<&'a [u8]> {
        let first = *src.first()?;
        let kind = first & 3;
        let form = (first >> 2 & 3) as usize;
        self.literals.clear();
        if kind < 2 {
            let width = [1, 2, 1, 3][form];
            let n = little(src, width)? >> if width == 1 { 3 } else { 4 };
            if n > max { return None; }
            if kind == 0 { return take(src, n); }
            self.literals.resize(n, byte(src)?);
        } else {
            let width = [3, 3, 4, 5][form];
            let sizes = little(src, width)? >> 4;
            let shift = 4 * width - 2;
            let n = sizes & ((1 << shift) - 1);
            if n > max { return None; }
            let mut block = take(src, sizes >> shift)?;
            if kind == 2 { self.build(&mut block)?; }
            if self.codes.is_empty() { return None; }
            if form == 0 { self.stream(block, n)?; }
            else { self.four(block, n)?; }
        }
        Some(&self.literals)
    }
}
