use super::*;

fn image(codec: &'static str, long: &'static str, width: u32, height: u32, pix: &'static str) -> Option<Stream> {
    if !video::dimensions(width, height) { return None; }
    Some(Stream { codec, long, width, height, pix, rate: (25, 1), scale: 25, decoded: Some(1), packets: Some(1), ..Stream::default() })
}

pub fn bmp(b: &[u8], size: usize) -> Option<Media> {
    if le32(b, 2)? as usize != size || le32(b, 6)? != 0 || le32(b, 14)? != 40 || le16(b, 26)? != 1 || le32(b, 30)? != 0 { return None; }
    let (w, h, depth) = (le32(b, 18)?, (le32(b, 22)? as i32).unsigned_abs(), le16(b, 28)?);
    let n = le32(b, 46)?;
    let (pix, colors) = match depth {
        1 | 4 | 8 if n <= 1 << depth => ("pal8", if n == 0 { 1 << depth } else { n }),
        24 if n == 0 => ("bgr24", 0),
        32 if n == 0 => ("bgra", 0),
        _ => return None,
    };
    let s = image("bmp", "BMP (Windows and OS/2 bitmap)", w, h, pix)?;
    let offset = 54 + colors * 4;
    let length = (w * depth).div_ceil(32) * 4 * h;
    if le32(b, 10)? != offset || size != (offset + length) as usize || ![0, length].contains(&le32(b, 34)?) { return None; }
    Some(Media::single("bmp_pipe", "piped bmp sequence", 51, s, Tags::default()))
}

pub fn webp(b: &[u8]) -> Option<Media> {
    if le32(b, 4)? as usize + 8 != b.len() || b.get(12..16)? != b"VP8 " { return None; }
    let n = le32(b, 16)? as usize;
    if 20 + n + (n & 1) != b.len() { return None; }
    let (w, h) = video::vp8(&b[20..20+n], true)?;
    let mut s = image("webp", "WebP", w, h, "yuv420p")?;
    s.range = "tv";
    s.space = "bt470bg";
    Some(Media::single("webp_pipe", "piped webp sequence", 99, s, Tags::default()))
}

fn png_chunk<'a>(b: &mut &'a [u8], crc: bare::crc::Mode) -> Option<(&'a [u8], &'a [u8])> {
    let n = be32(take(b, 4)?, 0)? as usize;
    let data = take(b, n + 4)?;
    if crc.crc32b(0, data) != be32(take(b, 4)?, 0)? { return None; }
    Some(data.split_at(4))
}

fn rows(mut data: &[u8], row: usize, height: usize) -> Option<()> {
    let length = row * height;
    if length > 32 << 20 || be16(data, 0)? % 31 != 0 || data[0] & 0x8f != 8 || data[1] & 32 != 0 { return None; }
    data = &data[2..];
    let (mut filter, mut total, mut sum) = (0, 0, 1);
    zip::raw(&mut data, length, &mut |bytes| {
        total += bytes.len();
        if total > length { return None; }
        while filter < total {
            if bytes[filter - (total - bytes.len())] > 4 { return None; }
            filter += row;
        }
        sum = zip::adler32(sum, bytes);
        Some(())
    })?;
    (total == length && data == sum.to_be_bytes()).then_some(())
}

pub fn png(b: &[u8]) -> Option<Media> {
    let mut b = b.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let crc = bare::crc::Mode::new(false, true);
    let (id, ihdr) = png_chunk(&mut b, crc)?;
    if id != b"IHDR" || ihdr.len() != 13 || ihdr[10..] != [0; 3] { return None; }
    let (w, h, depth, color) = (be32(ihdr, 0)?, be32(ihdr, 4)?, ihdr[8], ihdr[9]);
    let (pix, planes) = match (color, depth) {
        (0, 1) => ("monob", 1), (0, 8) => ("gray", 1), (0, 16) => ("gray16be", 1),
        (2, 8) => ("rgb24", 3), (2, 16) => ("rgb48be", 3), (3, 1 | 2 | 4 | 8) => ("pal8", 1),
        (4, 8) => ("ya8", 2), (4, 16) => ("ya16be", 2), (6, 8) => ("rgba", 4), (6, 16) => ("rgba64be", 4),
        _ => return None,
    };
    let mut s = image("png", "PNG (Portable Network Graphics) image", w, h, pix)?;
    s.range = "pc";
    s.space = "gbr";
    let (mut palette, mut trns, mut gamma, mut srgb) = (0, false, false, false);
    let mut compressed = alloc::borrow::Cow::Borrowed(&[][..]);
    while !b.is_empty() {
        let (name, value) = png_chunk(&mut b, crc)?;
        if !compressed.is_empty() && !matches!(name, b"IDAT" | b"IEND") { return None; }
        match name {
            b"PLTE" if color == 3 && palette == 0 && !value.is_empty() && value.len() % 3 == 0 && value.len() / 3 <= 1 << depth => palette = value.len() / 3,
            b"tRNS" if !trns => {
                s.pix = match (color, depth, value.len()) {
                    (3, _, n) if n > 0 && n <= palette => "pal8", (2, 8, 6) => "rgba", (2, 16, 6) => "rgba64be",
                    (0, 8, 2) => "ya8", (0, 16, 2) => "ya16be", _ => return None,
                };
                trns = true;
            }
            b"pHYs" if s.aspect == (0,0) && value.len() == 9 && value[8] <= 1 => {
                s.aspect = ratio(be32(value, 0)?, be32(value, 4)?);
                if s.aspect.0 == 0 || s.aspect.1 == 0 || s.aspect.0.max(s.aspect.1) > 65535 { return None; }
            }
            b"sRGB" if !srgb && matches!(value, [0..=3]) => { srgb = true; s.primaries = "bt709"; s.transfer = "iec61966-2-1"; }
            b"gAMA" if !gamma && value.len() == 4 && be32(value, 0)? == 45455 => { gamma = true; if !srgb { s.transfer = "bt470m"; } }
            b"tEXt" if value.len() < 65536 && value.iter().take(80).position(|&v| v == 0).is_some_and(|v| v > 0) => (),
            b"IDAT" if !value.is_empty() => {
                if compressed.is_empty() { compressed = alloc::borrow::Cow::Borrowed(value); }
                else { compressed.to_mut().extend_from_slice(value); }
            }
            b"IEND" if b.is_empty() && value.is_empty() && (color != 3 || palette != 0) => {
                let row = 1 + (w as usize * planes * depth as usize).div_ceil(8);
                rows(&compressed, row, h as usize)?;
                return Some(Media::single("png_pipe", "piped png sequence", 99, s, Tags::default()));
            }
            _ => return None,
        }
    }
    None
}

// Walk the entropy codes without reconstructing coefficients or pixels.
struct Huffman<'a> {
    fast: [u16; 256],
    end: [u32; 16],
    offset: [u32; 16],
    symbols: &'a [u8],
}

impl<'a> Huffman<'a> {
    fn read(b: &mut &'a [u8], ac: bool) -> Option<Self> {
        let lengths = take(b, 16)?;
        let total = lengths.iter().map(|&n| n as usize).sum();
        if total == 0 || total > 256 { return None; }
        let symbols = take(b, total)?;
        let mut tree = Self { fast: [0; 256], end: [0; 16], offset: [0; 16], symbols };
        let (mut code, mut pos) = (0, 0);
        for (i, &n) in lengths.iter().enumerate() {
            code *= 2;
            tree.end[i] = code + n as u32;
            if tree.end[i] >= 2 << i { return None; }
            tree.offset[i] = code - pos;
            while code < tree.end[i] {
                let symbol = symbols[pos as usize];
                if if ac { symbol & 15 > 10 || symbol & 15 == 0 && !matches!(symbol, 0 | 0xf0) } else { symbol > 11 } { return None; }
                if i < 8 {
                    let n = 128 >> i;
                    let at = code as usize * n;
                    tree.fast[at..at + n].fill((i as u16 + 1) << 8 | symbol as u16);
                }
                code += 1;
                pos += 1;
            }
        }
        Some(tree)
    }
}

struct Scan<'a> { bytes: &'a [u8], bits: u64, have: u32 }
impl Scan<'_> {
    fn symbol(&mut self, h: &Huffman) -> Option<u8> {
        while self.have < 32 && !self.bytes.is_empty() {
            let (&x, tail) = self.bytes.split_first()?;
            self.bytes = if x == 255 { tail.strip_prefix(&[0])? } else { tail };
            self.bits = self.bits << 8 | x as u64;
            self.have += 8;
        }
        let top = (self.bits.checked_shl(64 - self.have)? >> 48) as u32;
        let short = h.fast[(top >> 8) as usize];
        if short != 0 {
            self.have = self.have.checked_sub((short >> 8) as u32)?;
            return Some(short as u8);
        }
        for i in 8..16 {
            let code = top >> (15 - i);
            if code < h.end[i] {
                self.have = self.have.checked_sub(i as u32 + 1)?;
                return h.symbols.get(code.checked_sub(h.offset[i])? as usize).copied();
            }
        }
        None
    }
    fn block(&mut self, dc: &Huffman, ac: &Huffman) -> Option<()> {
        let size = self.symbol(dc)? as u32;
        self.have = self.have.checked_sub(size)?;
        let mut k = 1;
        while k < 64 {
            let pair = self.symbol(ac)?;
            if pair == 0 { return Some(()); }
            k += 1 + (pair >> 4);
            self.have = self.have.checked_sub((pair & 15) as u32)?;
        }
        (k == 64).then_some(())
    }
}

fn scan(data: &[u8], frame: &[u8], header: &[u8], quant: u8, trees: &[Option<Huffman>; 4]) -> Option<Stream> {
    let (h, w) = (be16(frame, 1)?, be16(frame, 3)?);
    let n = *frame.get(5)? as usize;
    if !matches!(n, 1 | 3) || frame.len() != 6 + 3 * n || frame[0] != 8 || header.len() != 4 + 2 * n ||
        header[0] as usize != n || !header.ends_with(&[0,63,0]) { return None; }
    let (pix, x, y) = match (n, frame[7]) {
        (1, 0x11 | 0x21 | 0x22) => ("gray", 1, 1), (3, 0x11) => ("yuvj444p", 1, 1),
        (3, 0x21) => ("yuvj422p", 2, 1), (3, 0x22) => ("yuvj420p", 2, 2),
        _ => return None,
    };
    let mut s = image("mjpeg", "Motion JPEG", w, h, pix)?;
    let mut blocks = Vec::new();
    for c in 0..n {
        let p = &frame[6 + c*3..];
        let selector = header[2 + c*2];
        if p[0] as usize != c+1 || header[1 + c*2] != p[0] || c != 0 && p[1] != 0x11 || p[2] > 3 ||
            quant & (1 << p[2]) == 0 || selector & 0xee != 0 { return None; }
        let dc = trees[(selector >> 4) as usize].as_ref()?;
        let ac = trees[2 + (selector & 1) as usize].as_ref()?;
        for _ in 0..if c == 0 { x*y } else { 1 } { blocks.push((dc, ac)); }
    }
    let mut scan = Scan { bytes: data, bits: 0, have: 0 };
    for _ in 0..w.div_ceil(8*x) * h.div_ceil(8*y) {
        for (dc, ac) in &blocks { scan.block(dc, ac)?; }
    }
    if !scan.bytes.is_empty() || scan.have >= 8 || !scan.bits & ((1 << scan.have) - 1) != 0 { return None; }
    s.profile = "Baseline";
    s.raw_bits = 8;
    s.chroma = "center";
    if n == 3 { s.range = "pc"; }
    s.space = "bt470bg";
    Some(s)
}

pub fn jpeg(b: &[u8], path: &str) -> Option<Media> {
    let mut data = b.strip_prefix(b"\xff\xd8")?.strip_suffix(b"\xff\xd9")?;
    let (mut jfif, mut frame, mut quant) = (None, None, 0u8);
    let mut trees = [const { None }; 4];
    loop {
        let marker = take(&mut data, 4)?;
        if marker[0] != 0xff { return None; }
        let mut value = take(&mut data, (be16(marker, 2)? as usize).checked_sub(2)?)?;
        match marker[1] {
            0xe0 if jfif.is_none() && value.len() == 14 && value.starts_with(b"JFIF\0\x01") && value[7] <= 2 && value[12..] == [0,0] => {
                let aspect = ratio(be16(value, 8)?, be16(value, 10)?);
                if aspect.0 == 0 || aspect.1 == 0 { return None; }
                jfif = Some(aspect);
            }
            0xfe => (),
            0xc0 if frame.is_none() => frame = Some(value),
            0xdb if !value.is_empty() => while !value.is_empty() {
                let q = take(&mut value, 65)?;
                if q[0] > 3 || q[1..].contains(&0) || quant & (1 << q[0]) != 0 { return None; }
                quant |= 1 << q[0];
            }
            0xc4 if !value.is_empty() => while !value.is_empty() {
                let t = take(&mut value, 1)?[0];
                if t & 0xee != 0 { return None; }
                let slot = (t >> 4) * 2 + (t & 1);
                if trees[slot as usize].replace(Huffman::read(&mut value, t >= 16)?).is_some() { return None; }
            }
            0xda => {
                let mut s = scan(data, frame?, value, quant, &trees)?;
                s.aspect = jfif?;
                if b.len() <= 2048 { return Some(Media::single("jpeg_pipe", "piped jpeg sequence", 51, s, Tags::default())); }
                let (_, ext) = path.rsplit_once('.')?;
                if !ext.eq_ignore_ascii_case("jpg") && !ext.eq_ignore_ascii_case("jpeg") { return None; }
                s.start = Some(0);
                s.duration = Some(1);
                return Some(Media::single("image2", "image2 sequence", 50, s, Tags::default()));
            }
            _ => return None,
        }
    }
}

// GIF only needs dictionary entry lengths to validate the stream and count pixels.
fn lzw(b: &mut &[u8], colors: usize, mut pixels: u32, lengths: &mut [u16; 4096]) -> Option<()> {
    let min = take(b, 1)?[0];
    if !(2..=8).contains(&min) { return None; }
    let clear = 1usize << min;
    let (mut width, mut next, mut prev) = (min+1, 0, 0);
    let (mut bits, mut have) = (0u32, 0);
    let mut block = &[][..];
    loop {
        while have < width {
            if block.is_empty() {
                let n = take(b, 1)?[0];
                block = take(b, n as usize)?;
            }
            bits |= (take(&mut block, 1)?[0] as u32) << have;
            have += 8;
        }
        let code = bits as usize & ((1 << width) - 1);
        bits >>= width;
        have -= width;
        if code == clear {
            (width, next, prev) = (min+1, clear+2, 0);
            continue;
        }
        if next == 0 { return None; }
        if code == clear+1 {
            return (pixels == 0 && bits == 0 && (block.is_empty() || have == 0 && block == [0]) && take(b, 1)? == [0]).then_some(());
        }
        let count = if code < clear && code < colors { 1 }
            else if code > clear+1 && code < next { lengths[code] }
            else if code == next && prev != 0 { prev + 1 }
            else { return None; };
        pixels = pixels.checked_sub(count as u32)?;
        if prev != 0 && next < 4096 {
            lengths[next] = prev + 1;
            next += 1;
            if width < 12 && next == 1 << width { width += 1; }
        }
        prev = count;
    }
}

pub fn gif(mut b: &[u8], need_rate: bool) -> Option<Media> {
    let head = take(&mut b, 13)?;
    let extended = match &head[..6] { b"GIF87a" => false, b"GIF89a" => true, _ => return None };
    let mut s = image("gif", "CompuServe GIF (Graphics Interchange Format)", le16(head, 6)?, le16(head, 8)?, "bgra")?;
    let global = 2usize << (head[10] & 7);
    if head[10] & 128 == 0 || head[11] as usize >= global { return None; }
    s.aspect = match head[12] { 0 => (0,0), 49 => (1,1), _ => return None };
    take(&mut b, global * 3)?;
    if extended && b.starts_with(b"\x21\xff\x0bNETSCAPE2.0\x03\x01") && take(&mut b, 19)?[18] != 0 { return None; }
    let (mut total, mut first, mut constant) = (0u64, 0, true);
    let mut lengths = [0; 4096];
    while b != [0x3b] {
        let mut transparent = 0;
        let delay = if extended && b.starts_with(b"\x21\xf9\x04") {
            let ctrl = take(&mut b, 8)?;
            if ctrl[3] & 0xf2 != 0 || ctrl[7] != 0 { return None; }
            if ctrl[3] & 1 != 0 { transparent = ctrl[6]; }
            match le16(ctrl, 4)? { 0 => 10, t => t }
        } else if s.frames == 0 { 0 } else { return None };
        if s.frames == 0 { first = delay; } else if delay != first { constant = false; }
        let frame = take(&mut b, 10)?;
        let (w, h) = (le16(frame, 5)?, le16(frame, 7)?);
        if frame[0] != 0x2c || frame[9] & 0x18 != 0 || w == 0 || h == 0 ||
            le16(frame, 1)? + w > s.width || le16(frame, 3)? + h > s.height || s.frames >= 65535 { return None; }
        let colors = if frame[9] & 128 == 0 { global } else {
            let n = 2usize << (frame[9] & 7);
            take(&mut b, n * 3)?;
            n
        };
        if transparent as usize >= colors { return None; }
        lzw(&mut b, colors, w*h, &mut lengths)?;
        s.frames += 1;
        total += delay as u64;
    }
    if s.frames == 0 || s.frames > 1 && total < s.frames { return None; }
    s.scale = 100;
    s.rate = if total == 0 { (0,0) } else if s.frames == 1 { (100, first) } else { ratio(100, (total/s.frames) as u32) };
    if s.frames <= 2 { s.real_rate = Some((100,1)); }
    else if need_rate && (!constant || !matches!(first, 1 | 2 | 4 | 5 | 6 | 8 | 10 | 15 | 20 | 25 | 30 | 50 | 100)) { return None; }
    s.start = Some(0);
    s.duration = Some(total);
    s.packets = Some(s.frames);
    s.decoded = s.packets;
    let mut media = Media::single("gif", "CompuServe Graphics Interchange Format (GIF)", 100, s, Tags::default());
    if total == 0 { media.duration = None; }
    Some(media)
}
