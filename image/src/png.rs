use super::*;

pub const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
pub const CHRM: [u32; 8] = [31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000];

pub struct Png {
    pub w: usize, pub h: usize, pub bits: u8, pub kind: u8,
    pub page: [usize; 4], pub file: sys::Stat, pub bg: Pixel,
    pub phys: Option<[u8; 9]>, pub chrm: bool, pub time: bool,
    pub palette: Vec<Pixel>, pub alpha: bool,
    key: Option<Pixel>, data: Vec<u8>,
}

pub fn channels(kind: u8) -> usize { [1,0,3,1,2,0,4][kind as usize] }
fn be(b: &[u8]) -> usize { u32::from_be_bytes(b[..4].try_into().unwrap()) as usize }
fn word(b: &[u8]) -> u16 { u16::from_be_bytes([b[0], b[1]]) }
fn rgb(c: &[u8]) -> Pixel { [c[0] as u16 * 257, c[1] as u16 * 257, c[2] as u16 * 257, 65535] }

// Expand four 8-bit pixels with one shuffle. The last group can be shorter.
#[target_feature(enable = "avx2")]
fn expand(mut src: &[u8], dst: &mut [Pixel], alpha: bool) -> usize {
    use core::arch::x86_64::*;
    let map = _mm256_setr_epi8(0,0,1,1,2,2,-1,-1,3,3,4,4,5,5,-1,-1,
                               6,6,7,7,8,8,-1,-1,9,9,10,10,11,11,-1,-1);
    let mut at = 0;
    let n = if alpha { 4 } else { 3 };
    for out in dst.as_chunks_mut::<4>().0 {
        let Some(raw) = src.first_chunk::<16>() else { break };
        let raw = bare::simd::load16(raw);
        let v = if alpha {
            let p = _mm256_cvtepu8_epi16(raw);
            _mm256_or_si256(p,_mm256_slli_epi16::<8>(p))
        } else {
            let p = _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(raw),map);
            _mm256_or_si256(p,_mm256_set1_epi64x(-1<<48))
        };
        let bytes = bare::simd::bytes32(v);
        for (pixel, data) in out.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *pixel = data.as_chunks::<2>().0.first_chunk::<4>().unwrap().map(u16::from_le_bytes);
        }
        at += 4;
        src = &src[4*n..];
    }
    at
}

#[target_feature(enable = "avx2")]
fn sub(row: &mut [u8], n: usize) -> usize {
    use core::arch::x86_64::*;
    let tail = _mm_setr_epi8(12,13,14,12,13,14,12,13,14,12,13,14,12,13,14,-1);
    let mut carry = _mm_setzero_si128();
    let mut i = 0;
    while let Some(p) = row[i..].first_chunk_mut::<16>() {
        let raw = bare::simd::load16(p);
        let v = if n == 4 {
            let a = _mm_add_epi8(raw,_mm_slli_si128::<4>(raw));
            let b = _mm_add_epi8(a,_mm_slli_si128::<8>(a));
            let v = _mm_add_epi8(b,carry);
            carry = _mm_shuffle_epi32::<255>(v);
            v
        } else {
            let a = _mm_add_epi8(raw,_mm_slli_si128::<3>(raw));
            let b = _mm_add_epi8(a,_mm_slli_si128::<6>(a));
            let c = _mm_add_epi8(b,_mm_slli_si128::<12>(b));
            let v = _mm_add_epi8(c,carry);
            carry = _mm_shuffle_epi8(v,tail);
            _mm_blendv_epi8(v,raw,_mm_set_epi64x(-1<<56,0))
        };
        *p = bare::simd::bytes16(v);
        i += if n == 4 { 16 } else { 15 };
    }
    i.max(n)
}

impl Png {
    pub fn indexed(&self) -> bool { self.kind == 3 || self.kind == 0 && self.bits < 16 }
    pub fn gray(&self) -> bool { matches!(self.kind, 0 | 4) }
    fn samples(&self, b: &[u8]) -> Option<Pixel> {
        let max = (1u32 << self.bits) - 1;
        let scale = |p: &[u8]| {
            let v = word(p) as u32;
            (v <= max).then_some((v * (65535 / max)) as u16)
        };
        if self.gray() && b.len() == 2 {
            let v = scale(b)?;
            Some([v,v,v,65535])
        } else if !self.gray() && b.len() == 6 {
            Some([scale(b)?, scale(&b[2..])?, scale(&b[4..])?, 65535])
        } else { None }
    }

    pub fn read(path: Arg, ping: bool, crc: crc::Mode) -> Option<Self> {
        Self::load(path, ping, crc, false, false)
    }

    pub fn frame(path: &[u8], crc: crc::Mode) -> Option<Self> {
        Self::load(path, false, crc, true, false)
    }

    /// For showing: notes that don't change the pixels are passed over.
    pub fn icon(path: &[u8], crc: crc::Mode) -> Option<Self> {
        Self::load(path, false, crc, false, true)
    }

    fn load(path: &[u8], ping: bool, crc: crc::Mode, video: bool, loose: bool) -> Option<Self> {
        if !filename(path) || !path[path.len().checked_sub(4)?..].eq_ignore_ascii_case(b".png") { return None; }
        let st = sys::do_stat(path,false)?;
        if fs::kind(&st) != sys::S_IFREG { return None; }
        let (fd, file) = fs::checked_regular(path, &st).ok()?;
        if !(57..=80 << 20).contains(&file.size) { return None; }
        let n = (file.size as usize).min(if ping { 8192 } else { usize::MAX });
        let mut data = Vec::new();
        data.try_reserve_exact(n).ok()?;
        data.resize(n, 0);
        fs::pread(fd.0, 0, &mut data).ok()?;
        let now = fd.stat().ok()?;
        if (file.ctime, file.ctimensec, file.size) != (now.ctime, now.ctimensec, now.size) { return None; }
        if !data.starts_with(SIG) || &data[8..16] != b"\0\0\0\rIHDR" || data[26..29] != [0; 3] ||
            crc.crc32b(0, &data[12..29]) as usize != be(&data[29..]) { return None; }
        let (w,h,bits,kind) = (be(&data[16..]), be(&data[20..]), data[24], data[25]);
        if !(1..=32768).contains(&w) || !(1..=32768).contains(&h) || w*h > MAX_PIXELS ||
            !matches!((kind, bits), (0 | 3, 1 | 2 | 4 | 8) | (2 | 4 | 6, 8 | 16) | (0,16)) { return None; }
        let mut png = Self {
            w,h,bits,kind, file, page: [w,h,0,0], bg: WHITE, phys: None, chrm: false, time: false,
            palette: Vec::new(), alpha: kind & 4 != 0, key: None, data: Vec::new(),
        };
        let (mut pos, mut len, mut seen) = (33, 0, 0u32);
        loop {
            let head = data.get(pos..pos+8)?;
            let size = be(head);
            let tag: [u8; 4] = head[4..].try_into().ok()?;
            let end = pos + 8 + size;
            if &tag == b"IDAT" {
                if kind == 3 && png.palette.is_empty() || end + 16 > file.size as usize { return None; }
                if ping { return Some(png); }
            }
            if end + 4 > data.len() || crc.crc32b(0, &data[pos+4..end]) as usize != be(&data[end..]) { return None; }
            let d = &data[pos+8..end];
            let flag = match &tag {
                b"IEND" if len >= 8 && size == 0 && end + 4 == data.len() => break,
                b"IDAT" if size != 0 => {
                    data.copy_within(pos+8..end, len);
                    len += size;
                    0
                }
                _ if loose && tag[0] & 32 != 0 && &tag != b"tRNS" => 0,
                _ if len != 0 => return None,
                b"PLTE" if kind == 3 && size > 0 && size <= 3 << bits && size % 3 == 0 => {
                    png.palette = d.as_chunks::<3>().0.iter().map(|p| rgb(p)).collect();
                    1
                }
                b"tRNS" if !png.alpha && seen & 4 == 0 => {
                    if kind == 3 {
                        if size == 0 || size > png.palette.len() { return None; }
                        for (p, &a) in png.palette.iter_mut().zip(d) { p[3] = a as u16 * 257; }
                    } else { png.key = Some(png.samples(d)?); }
                    png.alpha = true;
                    2
                }
                b"bKGD" => {
                    png.bg = if kind == 3 {
                        if size != 1 { return None; }
                        let mut px = *png.palette.get(d[0] as usize)?;
                        // Fedora scales palette background samples using the index depth.
                        let scale = 65535 / ((1u32<<bits)-1);
                        for v in &mut px[..3] { *v = (*v as u8 as u32*scale) as u16; }
                        px[3] = 65535;
                        px
                    } else { png.samples(d)? };
                    4
                }
                b"cHRM" if seen & 7 == 0 && size == 32 && d.as_chunks::<4>().0.iter().zip(CHRM).all(|(b,v)| be(b) == v as usize) => {
                    png.chrm = true;
                    8
                }
                b"gAMA" if seen & 7 == 0 && d == 45455u32.to_be_bytes() => 16,
                b"sRGB" if seen & 7 == 0 && matches!(d, [0..=3]) => 32,
                // FFmpeg writes a 0:1 ratio for unknown sample aspect.
                b"pHYs" if video && d == b"\0\0\0\0\0\0\0\x01\0" => 64,
                b"pHYs" if size == 9 && d[8] <= 1 && (1..=1_000_000).contains(&be(d)) && (1..=1_000_000).contains(&be(&d[4..])) => {
                    png.phys = Some(d.try_into().ok()?);
                    64
                }
                b"tIME" if matches!(d, [_,_,1..=12,1..=31,0..=23,0..=59,0..=60]) => { png.time = true; 128 }
                b"tEXt" => {
                    let (key, val) = d.split_at_checked(size.checked_sub(25)?)?;
                    if !b"0000-00-00T00:00:00+00:00".iter().zip(val).all(|(&a,&b)| if a == b'0' { b.is_ascii_digit() } else { a == b }) { return None; }
                    match key {
                        b"date:create\0" => 256,
                        b"date:modify\0" => 512,
                        b"date:timestamp\0" => 1024,
                        _ => return None,
                    }
                }
                b"caNv" if size == 16 => {
                    png.page = core::array::from_fn(|i| be(&d[i*4..]));
                    if png.page[0] == 0 || png.page[1] == 0 || png.page.iter().any(|&v| v > 32768) { return None; }
                    2048
                }
                _ => return None,
            };
            if seen & flag != 0 { return None; }
            seen |= flag;
            pos = end + 4;
        }
        data.truncate(len);
        png.data = data;
        Some(png)
    }

    fn sample(&self, row: &[u8], i: usize) -> usize {
        let b = self.bits as usize;
        (row[i*b/8] as usize >> (8-b-i*b%8)) & ((1 << b)-1)
    }

    fn pixels(&self, row: &[u8], x: usize, dst: &mut [Pixel]) {
        match (self.kind, self.bits) {
            (3, _) => for (i,p) in dst.iter_mut().enumerate() { *p = self.palette[self.sample(row, x+i)]; },
            (0, 1 | 2 | 4 | 8) => {
                let factor = 65535 / ((1u32 << self.bits) - 1);
                for (i,p) in dst.iter_mut().enumerate() {
                    let v = self.sample(row, x+i) as u16 * factor as u16;
                    *p = [v,v,v,65535];
                }
            }
            (2 | 6, 8) => {
                let alpha = self.kind == 6;
                let n = if alpha { 4 } else { 3 };
                let src = &row[x*n..];
                #[expect(unsafe_code, reason = "AVX2 checked before dispatch")]
                let at = if rt::has(1) { unsafe { expand(src,dst,alpha) } } else { 0 };
                for (p,c) in dst[at..].iter_mut().zip(src[at*n..].chunks_exact(n)) {
                    *p = rgb(c);
                    if alpha { p[3] = c[3] as u16 * 257; }
                }
            }
            (4, 8) => for (p,c) in dst.iter_mut().zip(row[2*x..].as_chunks::<2>().0) {
                let v = c[0] as u16 * 257;
                *p = [v,v,v,c[1] as u16 * 257];
            }
            _ => {
                let n = channels(self.kind)*2;
                for (p,c) in dst.iter_mut().zip(row[n*x..].chunks_exact(n)) {
                    let v = word(c);
                    *p = [v,v,v,65535];
                    if !self.gray() { p[1] = word(&c[2..]); p[2] = word(&c[4..]); }
                    if self.kind & 4 != 0 { p[3] = word(&c[n-2..]); }
                }
            }
        }
        if let Some(key) = self.key { for p in dst { if *p == key { p[3] = 0; } } }
    }

    // An empty rectangle checks the stream without allocating an image.
    pub fn decode(&self, area: [usize;4], dst: &mut [Pixel], stride: usize) -> Option<()> {
        if area[3].saturating_sub(1).checked_mul(stride)?.checked_add(area[2])? > dst.len() { return None; }
        self.bands(area,dst,stride,&mut |_| {})
    }

    pub fn bands(&self, [x,y,w,h]: [usize;4], dst: &mut [Pixel], stride: usize, emit: &mut dyn FnMut(&[Pixel])) -> Option<()> {
        if self.data.is_empty() || x.checked_add(w)? > self.w || y.checked_add(h)? > self.h ||
            w > stride || w == 0 && h != 0 { return None; }
        let mut start = 0;
        let bpp = self.bits as usize * channels(self.kind);
        let width = (self.w*bpp).div_ceil(8);
        let indexed = self.kind == 3 && self.palette.len() < 1 << self.bits;
        let keep = if indexed { width } else { ((x+w)*bpp).div_ceil(8) };
        let mut prev = vec![0; keep+1];
        let mut row = vec![0; keep+1];
        let (mut at, mut j, mut sum) = (0, 0, 1);
        let z = &self.data;
        if z[0] & 0x8f != 8 || z[1] & 32 != 0 || word(z) % 31 != 0 { return None; }
        let window = 1 << (8 + (z[0] >> 4));
        if window < 32768 && (width+1)*self.h > window { return None; }
        let mut src = &z[2..];
        zip::raw(&mut src, z.len(), &mut |mut bytes| {
            sum = zip::adler32(sum, bytes);
            while !bytes.is_empty() {
                if j == self.h { return None; }
                let n = bytes.len().min(width+1-at);
                if at < row.len() {
                    let take = n.min(row.len()-at);
                    row[at..at+take].copy_from_slice(&bytes[..take]);
                }
                at += n;
                bytes = &bytes[n..];
                if at != width+1 { break; }
                if row[0] > 4 { return None; }
                if indexed || j < y+h {
                    unfilter(&mut row, &prev[1..], bpp.div_ceil(8));
                    if indexed && (0..self.w).any(|i| self.sample(&row[1..],i) >= self.palette.len()) { return None; }
                    if j >= y && j < y+h {
                        self.pixels(&row[1..], x, dst.get_mut(start..start+w)?);
                        start = start.checked_add(stride)?;
                        if start >= dst.len() || j+1 == y+h {
                            emit(&dst[..start.min(dst.len())]);
                            start = 0;
                        }
                    }
                    core::mem::swap(&mut prev,&mut row);
                }
                at = 0;
                j += 1;
            }
            Some(())
        })?;
        (j == self.h && at == 0 && src == sum.to_be_bytes()).then_some(())
    }
}

#[inline]
pub fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (lo,hi) = (a.min(b),a.max(b));
    let t = c as i16*3-a as i16-b as i16;
    if t <= lo as i16 { hi } else if t >= hi as i16 { lo } else { c }
}

fn unfilter(row: &mut [u8], prev: &[u8], n: usize) {
    let (&mut kind, row) = row.split_first_mut().unwrap();
    match kind {
        0 => {}
        1 => {
            #[expect(unsafe_code, reason = "AVX2 checked before dispatch")]
            let at = if matches!(n,3|4) && rt::has(1) { unsafe { sub(row,n) } } else { n };
            for i in at..row.len() { row[i] = row[i].wrapping_add(row[i-n]); }
        }
        2 => for (v,&b) in row.iter_mut().zip(prev) { *v = v.wrapping_add(b); },
        3 => for i in 0..row.len() {
            let a = if i < n { 0 } else { row[i-n] };
            row[i] = row[i].wrapping_add(((a as u16 + prev[i] as u16) / 2) as u8);
        }
        _ => {
            for i in 0..n { row[i] = row[i].wrapping_add(prev[i]); }
            let mut i = n;
            while i < row.len() {
                if i+16 <= row.len() && row[i..i+16] == [0;16] && row[i-n..i] == prev[i-n..i] {
                    row[i..i+16].copy_from_slice(&prev[i..i+16]);
                    i += 16;
                } else {
                    let end = row.len().min(i+16);
                    while i < end {
                        let p = paeth(row[i-n],prev[i],prev[i-n]);
                        row[i] = row[i].wrapping_add(p);
                        i += 1;
                    }
                }
            }
        }
    }
}
