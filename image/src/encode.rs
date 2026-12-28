use super::*;
use transform::Image;
use bare::time;

// At most 256 distinct colors. Preserve discovery order within each alpha class.
struct Palette { colors: Vec<Pixel>, index: [u16; 512] }
impl Palette {
    fn slot(&self, [r,g,b,a]: Pixel) -> usize {
        let x = r as u64 | (g as u64)<<16 | (b as u64)<<32 | (a as u64)<<48;
        let mut pos = (x.wrapping_mul(0x9e3779b97f4a7c15) >> 55) as usize;
        loop {
            let n = self.index[pos] as usize;
            if n == 0 || self.colors[n-1] == [r,g,b,a] { return pos; }
            pos = (pos+1) & 511;
        }
    }
    fn new(pixels: &[Pixel]) -> Option<Self> {
        let mut p = Self { colors: Vec::new(), index: [0;512] };
        for &px in pixels {
            let k = p.slot(px);
            if p.index[k] == 0 {
                if p.colors.len() == 256 { return None; }
                p.colors.push(px);
                p.index[k] = p.colors.len() as u16;
            }
        }
        Some(p)
    }
    fn order(&mut self) {
        self.colors.sort_by_key(|p| match p[3] { 0 => 0, 65535 => 2, _ => 1 });
        self.index.fill(0);
        for (i,&px) in self.colors.iter().enumerate() { self.index[self.slot(px)] = i as u16+1; }
    }
}

pub fn scale(c: u16) -> u8 { ((c as u32 + 128)/257) as u8 }
pub fn gray(p: &Pixel) -> bool { p[0] == p[1] && p[0] == p[2] }
fn small(p: &Pixel) -> bool { p[..3].iter().all(|v| v % 257 == 0) }

struct Mode {
    bits: u8, kind: u8, key: Option<Pixel>, palette: Option<Palette>,
}

impl Mode {
    fn choose(image: &mut Image) -> Option<Self> {
        let pixels = &mut image.pixels;
        let mut palette = Palette::new(pixels);
        let colors = palette.as_ref().map_or(&pixels[..], |p| &p.colors[..]);
        let monochrome = !(image.wide && image.hdri.color) && colors.iter().all(gray);
        let mut bits = if !image.hdri.fractional && (!image.wide || small(&image.bg)) && colors.iter().all(small) { 8 } else { 16 };
        if bits == 8 && image.alpha && colors.iter().any(|p| p[3] % 257 != 0) {
            for p in pixels.iter_mut() { p[3] = scale(p[3]) as u16 * 257; }
            palette = Palette::new(pixels);
        }
        if bits == 16 && image.alpha {
            if image.hdri.blend { palette = None; }
            else if image.hdri.fractional && palette.is_some() && pixels.len() > 256 {
                // The unrounded palette may exceed 256 colors and retain opaque alpha.
                return None;
            }
        }
        image.time |= palette.is_some();
        let mut key = None;
        let mut alpha = image.alpha;
        if let Some(mut p) = palette {
            if !monochrome && bits == 8 {
                p.order();
                bits = match p.colors.len() { 1..=2 => 1, 3..=4 => 2, 5..=16 => 4, _ => 8 };
                return Some(Self { bits, kind: 3, key: None, palette: Some(p) });
            }
            let mut trans = p.colors.iter().filter(|p| p[3] != 65535);
            alpha = match trans.next() {
                None => false,
                Some(t) if t[3] == 0 && trans.next().is_none() && !p.colors.iter().any(|v| v[..3] == t[..3] && v[3] == 65535) => {
                    key = Some(*t);
                    false
                }
                _ => true,
            };
            if monochrome && !alpha && bits == 8 {
                for b in [1,2,4] {
                    if p.colors.iter().all(|c| c[0] % (65535 / ((1 << b)-1)) == 0) { bits = b; break; }
                }
            }
        }
        Some(Self { bits, kind: (!monochrome as u8)*2 + (alpha as u8)*4, key, palette: None })
    }
    fn samples(&self, p: Pixel) -> Vec<u8> {
        let n = if self.kind & 2 == 0 { 1 } else { 3 };
        p[..n].iter().flat_map(|&c| {
            let v = if self.bits == 8 { c & 255 } else { c / (65535 / ((1u32 << self.bits)-1)) as u16 };
            v.to_be_bytes()
        }).collect()
    }
    fn pack(&self, row: &mut [u8], pixels: &[Pixel]) {
        if self.bits < 8 || self.kind == 3 {
            row.fill(0);
            let bits = self.bits as usize;
            for (i,&p) in pixels.iter().enumerate() {
                let v = if let Some(pal) = &self.palette { (pal.index[pal.slot(p)]-1) as u8 }
                        else { (p[0] >> (16-bits)) as u8 };
                row[i*bits/8] |= v << (8-bits-i*bits%8);
            }
            return;
        }
        let n = png::channels(self.kind);
        if self.bits == 8 {
            for (b,p) in row.chunks_exact_mut(n).zip(pixels) {
                b[0] = p[0] as u8;
                if n >= 3 { b[1] = p[1] as u8; b[2] = p[2] as u8; }
                if n & 1 == 0 { b[n-1] = p[3] as u8; }
            }
        } else {
            for (b,p) in row.chunks_exact_mut(n*2).zip(pixels) {
                b[..2].copy_from_slice(&p[0].to_be_bytes());
                if n >= 3 {
                    b[2..4].copy_from_slice(&p[1].to_be_bytes());
                    b[4..6].copy_from_slice(&p[2].to_be_bytes());
                }
                if n & 1 == 0 { b[2*n-2..].copy_from_slice(&p[3].to_be_bytes()); }
            }
        }
    }
}

// Feed DEFLATE a window at a time, keeping just two unpacked scanlines.
struct Rows<'a> {
    rows: core::slice::ChunksExact<'a,Pixel>, mode: &'a Mode, step: usize,
    row: Vec<u8>, last: Vec<u8>, buf: Vec<u8>, sum: u32,
}

fn filter(row: &[u8], prev: &[u8], step: usize, out: &mut [u8]) {
    let (kind, dst) = out.split_first_mut().unwrap();
    if row == prev { *kind = 2; dst.fill(0); return; }
    let cost = |v: u8| (v as i8).unsigned_abs() as usize;
    let (mut raw,mut left,mut up,mut diag) = (0,0,0,0);
    for i in (step..row.len()).step_by(7) {
        raw += cost(row[i]);
        left += cost(row[i].wrapping_sub(row[i-step]));
        up += cost(row[i].wrapping_sub(prev[i]));
        diag += cost(row[i].wrapping_sub(png::paeth(row[i-step],prev[i],prev[i-step])));
    }
    if diag < up && diag < left && diag < raw {
        *kind = 4;
        for i in 0..step { dst[i] = row[i].wrapping_sub(prev[i]); }
        for i in step..row.len() { dst[i] = row[i].wrapping_sub(png::paeth(row[i-step],prev[i],prev[i-step])); }
    } else if raw <= left && raw <= up { *kind = 0; dst.copy_from_slice(row); }
    else if up <= left {
        *kind = 2;
        for ((v,&a),&b) in dst.iter_mut().zip(row).zip(prev) { *v = a.wrapping_sub(b); }
    } else {
        *kind = 1;
        dst[..step].copy_from_slice(&row[..step]);
        for i in step..row.len() { dst[i] = row[i].wrapping_sub(row[i-step]); }
    }
}

impl zip::Input for Rows<'_> {
    fn chunk(&mut self, used: usize, want: usize) -> Option<&[u8]> {
        self.buf.copy_within(used..,0);
        self.buf.truncate(self.buf.len()-used);
        let start = self.buf.len();
        while self.buf.len() < want {
            let Some(pixels) = self.rows.next() else { break };
            let at = self.buf.len();
            self.buf.resize(at+1+self.row.len(),0);
            self.mode.pack(&mut self.row, pixels);
            if self.mode.kind == 3 || self.mode.bits < 8 {
                self.buf[at+1..].copy_from_slice(&self.row);
            } else {
                filter(&self.row,&self.last,self.step,&mut self.buf[at..]);
                core::mem::swap(&mut self.row,&mut self.last);
            }
        }
        self.sum = zip::adler32(self.sum, &self.buf[start..]);
        Some(&self.buf)
    }
}

struct Writer { out: Vec<u8>, crc: crc::Mode }
impl Writer {
    fn chunk(&mut self, name: &[u8;4], data: &[u8]) {
        self.out.extend((data.len() as u32).to_be_bytes());
        let start = self.out.len();
        self.out.extend_from_slice(name);
        self.out.extend_from_slice(data);
        self.out.extend(self.crc.crc32b(0, &self.out[start..]).to_be_bytes());
    }
    fn dates(&mut self, create: i64, modify: i64, stamp: bool) {
        time::set_tz(Some(b"UTC0".to_vec()));
        let now = sys::now(0).sec;
        if stamp {
            let t = time::local(now);
            let year = (t.year+1900) as u16;
            self.chunk(b"tIME", &[(year >> 8) as u8,year as u8,(t.mon+1) as u8,t.mday as u8,t.hour as u8,t.min as u8,t.sec as u8]);
        }
        for (name,stamp) in [("create",create),("modify",modify),("timestamp",now)] {
            let t = time::local(stamp);
            self.chunk(b"tEXt", format!("date:{name}\0{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
                t.year+1900,t.mon+1,t.mday,t.hour,t.min,t.sec).as_bytes());
        }
        time::clear_tz();
    }
}

pub fn png(image: &mut Image, crc: crc::Mode) -> Option<Vec<u8>> {
    let (w,h) = (image.w,image.h);
    let m = Mode::choose(image)?;
    let mut out = Writer { out: png::SIG.to_vec(), crc };
    let size = |n: usize| (n as u32).to_be_bytes();
    let mut head = [0;13];
    head[..4].copy_from_slice(&size(w));
    head[4..8].copy_from_slice(&size(h));
    head[8] = m.bits;
    head[9] = m.kind;
    out.chunk(b"IHDR",&head);
    if !image.strip && image.chrm { out.chunk(b"cHRM", png::CHRM.map(u32::to_be_bytes).as_flattened()); }
    if let Some(p) = &m.palette {
        let rgb = p.colors.iter().flat_map(|c| [c[0] as u8,c[1] as u8,c[2] as u8]).collect::<Vec<_>>();
        out.chunk(b"PLTE",&rgb);
        let alpha = p.colors.iter().take_while(|c| c[3] != 65535).map(|c| c[3] as u8).collect::<Vec<_>>();
        if !alpha.is_empty() { out.chunk(b"tRNS",&alpha); }
        if !image.strip {
            if let Some(i) = p.colors.iter().position(|p| p[..3] == image.bg[..3]) { out.chunk(b"bKGD",&[i as u8]); }
        }
    } else {
        if let Some(key) = m.key { out.chunk(b"tRNS",&m.samples(key)); }
        if !image.strip {
            if m.kind & 2 == 0 && !gray(&image.bg) { return None; }
            if m.bits < 8 && !image.bg[0].is_multiple_of(65535 / ((1<<m.bits)-1)) { return None; }
            out.chunk(b"bKGD",&m.samples(image.bg));
        }
    }
    if !image.strip {
        if let Some(mut phys) = image.phys {
            if phys[8] == 1 {
                for s in phys[..8].as_chunks_mut::<4>().0 {
                    let n = u32::from_be_bytes(*s);
                    s.copy_from_slice(&((n as f64/100.0*100.0) as u32).to_be_bytes());
                }
            }
            out.chunk(b"pHYs",&phys);
        }
        if let Some((c,m)) = image.dates { out.dates(c,m,image.time); }
        if image.page != [w,h,0,0] { out.chunk(b"caNv",image.page.map(size).as_flattened()); }
    }
    let bpp = png::channels(m.kind)*m.bits as usize;
    let n = (w*bpp).div_ceil(8);
    let mut rows = Rows {
        rows: image.pixels.chunks_exact(w), mode: &m, step: bpp.div_ceil(8), row: vec![0;n], last: vec![0;n],
        buf: Vec::with_capacity(65536+n+1), sum: 1,
    };
    let start = out.out.len();
    out.out.extend_from_slice(b"\0\0\0\0IDAT\x78\x9c");
    zip::Encoder::default().deflate(&mut rows, 6, &mut |b| {
        out.out.try_reserve(b.len()+20).ok()?;
        out.out.extend_from_slice(b);
        Some(())
    })?;
    out.out.extend(rows.sum.to_be_bytes());
    let len = out.out.len()-start-8;
    out.out[start..start+4].copy_from_slice(&size(len));
    out.out.extend(crc.crc32b(0,&out.out[start+4..]).to_be_bytes());
    out.chunk(b"IEND",&[]);
    Some(out.out)
}
