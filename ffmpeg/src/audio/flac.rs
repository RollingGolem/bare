// RFC 9639. Every frame is checked, including those outside a requested time cut.
use super::*;

fn be16(b: &[u8]) -> usize { u16::from_be_bytes([b[0],b[1]]) as usize }
fn be24(b: &[u8]) -> usize { u32::from_be_bytes([0,b[0],b[1],b[2]]) as usize }
fn be64(b: &[u8]) -> usize { u64::from_be_bytes(*b.first_chunk().unwrap()) as usize }

pub struct Stream {
    input: Input,
    offset: usize,
    block: Range<usize>,
    frame: Range<usize>,
    seeks: Vec<(usize,usize,usize)>,
}

fn comments(mut b: &[u8]) -> Option<bool> {
    fn size(b: &mut &[u8]) -> Option<usize> {
        let (n,rest) = b.split_first_chunk()?;
        *b = rest;
        Some(u32::from_le_bytes(*n) as usize)
    }
    fn value<'a>(b: &mut &'a [u8]) -> Option<&'a str> {
        let n = size(b)?;
        let (text,rest) = b.split_at_checked(n)?;
        *b = rest;
        core::str::from_utf8(text).ok()
    }
    value(&mut b)?;
    let count = size(&mut b)?;
    if count > 128 { return None; }
    let mut tags = false;
    for _ in 0..count {
        let (key,_) = value(&mut b)?.split_once('=')?;
        match key.to_ascii_lowercase().as_str() {
            "encoder" => {}
            "title" | "album" | "artist" | "album_artist" | "date" | "genre" | "tracknumber" | "comment" => tags = true,
            _ => return None,
        }
    }
    b.is_empty().then_some(tags)
}

pub fn open(input: Input) -> Option<Track> {
    if input.size > 1 << 30 { return None; }
    let b = input.bytes(256 << 10)?;
    if b.len() < 42 || &b[..4] != b"fLaC" || b[4]&127 != 0 || be24(&b[5..]) != 34 { return None; }
    let block = be16(&b[8..])..be16(&b[10..]);
    let frame = be24(&b[12..])..be24(&b[15..]);
    let info = be64(&b[18..]);
    let depth = (info >> 36 & 31)+1;
    let samples = info & ((1<<36)-1);
    let fmt = Pcm { bytes: depth/8, ..S16 };
    let sound = Sound { fmt, rate: info>>44, channels: (info>>41 & 7)+1 };
    sound.valid()?;
    if !matches!(depth,16 | 24) || samples == 0 || samples*sound.channels > 1 << 27 ||
        block.start < 16 || block.start > block.end || frame.end > 1 << 20 ||
        frame.end != 0 && frame.start > frame.end { return None; }
    let (mut last,mut offset,mut tags,mut seeks) = (b[4]&128,42,None,None);
    while last == 0 {
        let head = b.get(offset..offset+4)?;
        last = head[0]&128;
        let len = be24(&head[1..]);
        let data = b.get(offset+4..offset+4+len)?;
        match head[0]&127 {
            1 if data.iter().all(|&x| x == 0) => {}
            3 if seeks.is_none() && len%18 == 0 => {
                let mut points = Vec::new();
                let mut padding = false;
                for p in data.as_chunks::<18>().0 {
                    let n = be64(p);
                    if n == usize::MAX { padding = true; continue; }
                    if padding || n >= samples { return None; }
                    points.push((n,be64(&p[8..]),be16(&p[16..])));
                }
                seeks = Some(points);
            }
            4 if tags.is_none() => tags = Some(comments(data)?),
            _ => return None,
        }
        offset += 4 + len;
    }
    let s = Stream { input, offset, block, frame, seeks: seeks.unwrap_or_default() };
    Some(Track { sound, samples, data: Data::Flac(s), tags: tags.unwrap_or(false) })
}

struct Bits<'a> { b: &'a [u8], at: usize }

impl Bits<'_> {
    #[inline]
    fn word(&self) -> Option<u64> {
        Some(u64::from_be_bytes(*self.b.get(self.at/8..)?.first_chunk()?) << (self.at&7))
    }
    #[inline]
    fn get(&mut self, n: usize) -> Option<usize> {
        if n == 0 { return Some(0); }
        let value = self.word()? >> (64-n);
        self.at += n;
        Some(value as usize)
    }
    fn signed(&mut self, n: usize) -> Option<i32> {
        if n == 0 { return Some(0); }
        Some(((self.get(n)? as u32) << (32-n)) as i32 >> (32-n))
    }
    fn unary(&mut self) -> Option<usize> {
        let start = self.at;
        loop {
            let n = self.word()?.leading_zeros() as usize;
            if n < 64 { self.at += n+1; return Some(self.at-start-1); }
            self.at += 64-(self.at&7);
        }
    }
    fn number(&mut self) -> Option<usize> {
        let head = self.get(8)? as u8;
        let n = head.leading_ones() as usize;
        if n == 0 { return Some(head as usize); }
        if !(2..=7).contains(&n) { return None; }
        let mut value = (head & (127>>n)) as usize;
        for _ in 1..n {
            if self.get(2)? != 2 { return None; }
            value = value*64 + self.get(6)?;
        }
        (value >= 1 << (5*n-4).max(7)).then_some(value)
    }

    fn header(&mut self, sound: Sound, id: usize, variable: usize) -> Option<(usize,usize)> {
        if self.get(16)? != 0xfff8+variable { return None; }
        let (size,freq,mode,bits) = (self.get(4)?,self.get(4)?,self.get(4)?,self.get(3)?);
        if self.get(1)? != 0 || self.number()? != id ||
            !matches!((mode,sound.channels), (0,1) | (1 | 8..=10,2)) ||
            bits != 0 && bits != sound.fmt.bytes*2 { return None; }
        let n = match size {
            0 => return None, 1 => 192, 2..=5 => 144 << size,
            6 => 1+self.get(8)?, 7 => 1+self.get(16)?, _ => 1 << size,
        };
        let rate = match freq {
            0 => sound.rate, 12 => self.get(8)?*1000, 13 => self.get(16)?, 14 => self.get(16)?*10,
            15 => return None,
            i => [0,88200,176400,192000,8000,16000,22050,24000,32000,44100,48000,96000][i],
        };
        if rate != sound.rate { return None; }
        let mut crc = 0u8;
        for &b in &self.b[..self.at/8] {
            crc ^= b;
            for _ in 0..8 { crc = (crc<<1) ^ if crc&128 == 0 { 0 } else { 7 }; }
        }
        (self.get(8)? == crc as usize).then_some((n,mode))
    }

    fn residual(&mut self, v: &mut [i32], order: usize) -> Option<()> {
        let width = self.get(2)?+4;
        let partitions = 1 << self.get(4)?;
        let size = v.len()/partitions;
        if width > 5 || size <= order || size*partitions != v.len() { return None; }
        for (i,part) in v.chunks_exact_mut(size).enumerate() {
            let samples = if i == 0 { &mut part[order..] } else { part };
            let k = self.get(width)?;
            if k == (1<<width)-1 {
                let bits = self.get(5)?;
                for x in samples { *x = self.signed(bits)?; }
            } else {
                for x in samples {
                    let r = (self.unary()? << k) | self.get(k)?;
                    if r >= u32::MAX as usize { return None; }
                    *x = (r>>1) as i32 ^ -((r&1) as i32);
                }
            }
        }
        Some(())
    }

    fn channel(&mut self, v: &mut [i32], depth: usize) -> Option<()> {
        if self.get(1)? != 0 { return None; }
        let kind = self.get(6)?;
        let wasted = if self.get(1)? == 0 { 0 } else { self.unary()?+1 };
        if wasted >= depth { return None; }
        let bits = depth-wasted;
        match kind {
            0 => v.fill(self.signed(bits)?),
            1 => for x in &mut *v { *x = self.signed(bits)?; },
            8..=12 | 32..=63 => {
                let order = if kind < 32 { kind-8 } else { kind-31 };
                for x in v.get_mut(..order)? { *x = self.signed(bits)?; }
                let mut coefficients = [0i32;32];
                let shift = if kind < 32 {
                    coefficients[..4].copy_from_slice(&[
                        [0,0,0,0], [1,0,0,0], [2,-1,0,0], [3,-3,1,0], [4,-6,4,-1],
                    ][order]);
                    0
                } else {
                    let width = self.get(4)?+1;
                    let shift = self.get(5)?;
                    if width > 15 || shift > 15 { return None; }
                    for c in &mut coefficients[..order] { *c = self.signed(width)?; }
                    shift
                };
                self.residual(v,order)?;
                let bound = 1i64 << (bits-1);
                for i in order..v.len() {
                    let mut predict = 0i64;
                    for (&c,&prev) in coefficients[..order].iter().zip(v[i-order..i].iter().rev()) {
                        predict += c as i64 * prev as i64;
                    }
                    let x = (predict>>shift) + v[i] as i64;
                    if x < -bound || x >= bound { return None; }
                    v[i] = x as i32;
                }
            }
            _ => return None,
        }
        if wasted > 0 { for x in v { *x <<= wasted; } }
        Some(())
    }

    fn footer(&mut self) -> Option<usize> {
        if self.get((8-self.at%8)%8)? != 0 { return None; }
        let n = self.at/8;
        const CRC: [u16;256] = {
            let mut table = [0;256];
            let mut i = 0;
            while i < 256 {
                let mut x = (i as u16)<<8;
                let mut j = 0;
                while j < 8 { x = (x<<1) ^ if x&0x8000 == 0 { 0 } else { 0x8005 }; j += 1; }
                table[i] = x;
                i += 1;
            }
            table
        };
        let mut crc = 0u16;
        for &b in &self.b[..n] { crc = (crc<<8) ^ CRC[((crc>>8) as u8 ^ b) as usize]; }
        (self.get(16)? == crc as usize).then_some(n+2)
    }
}

type Emit<'a> = dyn FnMut(&[u8],&[u8]) -> Option<()> + 'a;

impl Stream {
    pub fn header(&self, bitexact: bool, sink: &mut Sink) -> Option<()> {
        let mut info = [0;42];
        self.input.read(0,&mut info)?;
        info[4] = 0;
        sink.write(&info)?;
        if bitexact { sink.write(b"\x04\0\0\x0e\x06\0\0\0ffmpeg\0\0\0\0")?; }
        else {
            sink.write(b"\x04\0\0\x2c\x0c\0\0\0")?;
            sink.write(ENCODER)?;
            sink.write(b"\x01\0\0\0\x14\0\0\0encoder=")?;
            sink.write(ENCODER)?;
        }
        sink.write(b"\x81\0\x20\0")?;
        sink.write(&[0;8192])
    }

    #[inline(never)]
    pub fn decode(&self, sound: Sound, count: usize, span: Range<usize>, emit: &mut Emit<'_>) -> Option<()> {
        let bound = if self.frame.end == 0 { 1 << 20 } else { self.frame.end };
        let cap = (2*bound).max(128 << 10);
        let mut buf = buffer(cap+8)?;
        let mut left = vec![0; self.block.end];
        let mut right = vec![0; self.block.end];
        let mut pcm = buffer(self.block.end * sound.step())?;
        let bytes = sound.fmt.bytes;
        let depth = bytes*8;
        let (mut start,mut pos,mut len) = (self.offset,0,0);
        let (mut total,mut index,mut seeks) = (0,0,self.seeks.as_slice());
        let mut variable = None;
        while total < count {
            if len-pos < bound && start+len < self.input.size {
                buf.copy_within(pos..len,0);
                start += pos;
                len -= pos;
                pos = 0;
                let n = cap.min(self.input.size-start);
                self.input.read(start+len,&mut buf[len..n])?;
                len = n;
            }
            if len-pos < 8 { return None; }
            let var = *variable.get_or_insert(buf[pos+1] as usize&1);
            let mut bits = Bits { b: &buf[pos..len.min(pos+bound)+8], at: 0 };
            let (n,mode) = bits.header(sound,if var == 0 { index } else { total },var)?;
            if n > self.block.end || total+n > count || total+n != count &&
                (n < self.block.start || var == 0 && n != self.block.end) { return None; }
            if let Some(&(sample,offset,block)) = seeks.first() {
                if sample == total {
                    if offset != start+pos-self.offset || block != n { return None; }
                    seeks = &seeks[1..];
                }
            }
            bits.channel(&mut left[..n],depth+usize::from(mode == 9))?;
            if sound.channels == 2 { bits.channel(&mut right[..n],depth+usize::from(mode == 8 || mode == 10))?; }
            let used = bits.footer()?;
            if used > len-pos || used > bound || used < self.frame.start { return None; }
            let limit = 1 << (depth-1);
            for (i,stereo) in pcm[..n*sound.step()].chunks_exact_mut(sound.step()).enumerate() {
                let (a,b) = (left[i],right[i]);
                let (l,r) = match mode {
                    8 => (a,a-b), 9 => (a+b,b), 10 => (a+((b+1)>>1),a-(b>>1)), _ => (a,b),
                };
                if !(-limit..limit).contains(&l) || !(-limit..limit).contains(&r) { return None; }
                stereo[..bytes].copy_from_slice(&l.to_le_bytes()[..bytes]);
                if sound.channels == 2 { stereo[bytes..].copy_from_slice(&r.to_le_bytes()[..bytes]); }
            }
            let (from,to) = (total.max(span.start), (total+n).min(span.end));
            if from < to { emit(&pcm[(from-total)*sound.step()..(to-total)*sound.step()], &buf[pos..pos+used])?; }
            pos += used;
            index += 1;
            total += n;
        }
        if start+pos != self.input.size || !seeks.is_empty() { return None; }
        self.input.unchanged()
    }
}
