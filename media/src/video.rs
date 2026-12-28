use super::*;

pub struct Bits<'a>(pub &'a [u8], pub usize);
impl Bits<'_> {
    pub fn get(&mut self, n: usize) -> Option<u32> {
        let mut x = 0;
        for _ in 0..n {
            x = x << 1 | ((self.0.get(self.1 / 8)? >> (7 - self.1 % 8)) & 1) as u32;
            self.1 += 1;
        }
        Some(x)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut n = 0;
        while self.get(1)? == 0 { n += 1; if n > 24 { return None; } }
        Some((1 << n) - 1 + self.get(n)?)
    }
    fn end(&self) -> bool {
        self.1 / 8 + 1 == self.0.len() && self.0[self.1 / 8] << (self.1 % 8) == 128
    }
}

fn rbsp(nal: &[u8]) -> Option<Vec<u8>> {
    if nal.len() > 4096 { return None; }
    let mut data = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for (i, &v) in nal.iter().enumerate() {
        if zeros == 2 {
            if v < 3 { return None; }
            if v == 3 {
                if *nal.get(i + 1)? > 3 { return None; }
                zeros = 0;
                continue;
            }
        }
        if v == 0 { zeros += 1; } else { zeros = 0; }
        data.push(v);
    }
    Some(data)
}

fn vui(b: &mut Bits, s: &mut Stream, low_delay: bool) -> Option<()> {
    if b.get(1)? != 0 {
        s.aspect = match b.get(8)? {
            255 => ratio(b.get(16)?, b.get(16)?),
            i => *[(0,0), (1,1), (12,11), (10,11), (16,11), (40,33), (24,11), (20,11), (32,11),
                (80,33), (18,11), (15,11), (64,33), (160,99), (4,3), (3,2), (2,1)].get(i as usize)?,
        };
    }
    if b.get(1)? != 0 { b.get(1)?; }
    if b.get(1)? != 0 {
        if b.get(3)? > 5 || b.get(1)? != 0 { return None; }
        s.range = "tv";
        if b.get(1)? != 0 {
            let color = |x| match x { 1 => Some("bt709"), 2 => Some(""), 6 => Some("smpte170m"), _ => None };
            s.primaries = color(b.get(8)?)?;
            s.transfer = color(b.get(8)?)?;
            s.space = color(b.get(8)?)?;
        }
    }
    if b.get(1)? != 0 && (b.ue()? != 0 || b.ue()? != 0) { return None; }
    if b.get(1)? != 0 {
        let unit = b.get(32)?.checked_mul(2)?;
        let freq = b.get(32)?;
        if unit == 0 || freq == 0 { return None; }
        s.rate = ratio(freq, unit);
        b.get(1)?;
    }
    if b.get(2)? != 0 { return None; } // HRD
    b.get(1)?;
    if b.get(1)? == 0 { return low_delay.then_some(()); }
    b.get(1)?;
    for _ in 0..4 { if b.ue()? > 16 { return None; } }
    s.b_frames = b.ue()?;
    let buffering = b.ue()?;
    (s.b_frames <= buffering && buffering <= 16).then_some(())
}

fn pps(data: &[u8]) -> Option<()> {
    let raw = rbsp(data.strip_prefix(&[0x68])?)?;
    let mut b = Bits(&raw, 0);
    if b.ue()? != 0 || b.ue()? != 0 { return None; }
    b.get(2)?;
    if b.ue()? != 0 || b.ue()? > 31 || b.ue()? > 31 { return None; }
    b.get(3)?;
    if b.ue()? > 52 || b.ue()? > 52 || b.ue()? > 24 { return None; }
    b.get(3)?;
    if !b.end() {
        b.get(1)?;
        if b.get(1)? != 0 || b.ue()? > 24 { return None; }
    }
    b.end().then_some(())
}

pub fn avc(data: &[u8]) -> Option<Stream> {
    let &[1, profile, flags, level, 0xff, 0xe1, ..] = data else { return None };
    let mut tail = data.get(8..)?;
    let sps = take(&mut tail, be16(data, 6)? as usize)?;
    if sps.get(..4)? != [0x67, profile, flags, level] || flags & 3 != 0 || profile > 100 && flags & 16 != 0 { return None; }
    if !matches!(level, 10..=13 | 20..=22 | 30..=32 | 40..=42 | 50..=52 | 60..=62) { return None; }
    let head = take(&mut tail, 3)?;
    if head[0] != 1 { return None; }
    pps(take(&mut tail, be16(head, 1)? as usize)?)?;
    let name = match profile {
        66 if flags & 64 != 0 => "Constrained Baseline",
        66 => "Baseline", 77 => "Main", 100 => "High", 110 => "High 10", 122 => "High 4:2:2",
        244 => "High 4:4:4 Predictive", _ => return None,
    };
    let raw = rbsp(sps)?;
    let mut b = Bits(&raw, 32);
    if b.ue()? != 0 { return None; }
    let (mut chroma, mut deep) = (1, 0);
    if profile >= 100 {
        chroma = b.ue()?;
        if chroma == 3 && b.get(1)? != 0 { return None; }
        deep = b.ue()?;
        if b.ue()? != deep || b.get(2)? != 0 { return None; }
    }
    let pix = match (chroma, deep) {
        (1, 0) => "yuv420p", (2, 0) => "yuv422p", (3, 0) => "yuv444p",
        (1, 2) => "yuv420p10le", (2, 2) => "yuv422p10le", (3, 2) => "yuv444p10le",
        _ => return None,
    };
    if !tail.is_empty() && tail != [0xfc | chroma as u8, 0xf8 | deep as u8, 0xf8 | deep as u8, 0] { return None; }
    if b.ue()? > 12 { return None; }
    match b.ue()? { 0 if b.ue()? <= 12 => (), 2 => (), _ => return None }
    let refs = b.ue()?;
    if refs > 16 || b.get(1)? != 0 { return None; }
    let mut width = 16 * (1 + b.ue()?);
    let mut height = 16 * (1 + b.ue()?);
    if b.get(1)? == 0 { return None; }
    b.get(1)?;
    if b.get(1)? != 0 {
        if b.ue()? != 0 { return None; }
        let right = b.ue()? * if chroma < 3 { 2 } else { 1 };
        if b.ue()? != 0 { return None; }
        let bottom = b.ue()? * if chroma == 1 { 2 } else { 1 };
        if right > 15 || bottom > 15 { return None; }
        width -= right;
        height -= bottom;
    }
    if !dimensions(width, height) { return None; }
    let mut s = Stream { codec: "h264", long: "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10", profile: name, width, height, pix, refs,
        level: Some(level as i32), chroma: "left", order: "progressive", raw_bits: deep + 8, extra: data.len(),
        mime: format!("avc1.{profile:02x}{flags:02x}{level:02x}"), ..Stream::default() };
    if b.get(1)? == 0 { return None; }
    vui(&mut b, &mut s, profile == 100 && flags & 16 != 0)?;
    if !b.end() { return None; }
    Some(s)
}

pub fn dimensions(w: u32, h: u32) -> bool {
    (1..=16384).contains(&w) && (1..=16384).contains(&h) && w * h <= 100_000_000
}

fn sei(nal: &[u8]) -> Option<()> {
    let raw = rbsp(nal.strip_prefix(&[6, 5])?)?;
    let mut b = raw.strip_suffix(&[128])?;
    let mut length = 0;
    loop {
        let n = take(&mut b, 1)?[0];
        length += n as usize;
        if n != 255 { break; }
    }
    (length >= 16 && length == b.len()).then_some(())
}

pub fn avc_sample(mut data: &[u8], key: bool, s: &Stream) -> Option<()> {
    let mut next = 0;
    let blocks = s.width.div_ceil(16) * s.height.div_ceil(16);
    while !data.is_empty() {
        let size = be32(take(&mut data, 4)?, 0)? as usize;
        let nal = take(&mut data, size)?;
        let h = *nal.first()?;
        if h & 128 != 0 { return None; }
        match h & 31 {
            1 | 5 => {
                if (h & 31 == 5) != key || key && h < 32 || nal.len() < 4 || nal.last()? == &0 { return None; }
                let mut bits = Bits(nal, 8);
                let first = bits.ue()?;
                if first < next || first >= blocks || next == 0 && first != 0 { return None; }
                next = first + 1;
                let ty = bits.ue()?;
                if ty > 9 || ty % 5 > 2 || key && ty % 5 != 2 || ty % 5 == 1 && s.b_frames == 0 || bits.ue()? != 0 { return None; }
                // A slice may not contain an unescaped start code or a stray escape byte.
                let mut body = nal;
                while let Some(i) = rt::memmem(body, &[0, 0]) {
                    body = body.get(i+2..)?;
                    if *body.first()? < 3 || body[0] == 3 && body.get(1).is_some_and(|&v| v > 3) { return None; }
                }
            }
            6 if next == 0 => sei(nal)?,
            9 if next == 0 && h == 9 && size == 2 && nal[1] & 31 == 16 => (),
            _ => return None,
        }
    }
    (next > 0).then_some(())
}

pub fn mpeg4(data: &[u8]) -> Option<Stream> {
    let config = data.strip_prefix(b"\0\0\x01\xb0")?;
    let level = *config.first()?;
    if !(1..=3).contains(&level) { return None; }
    let vol = config[1..].strip_prefix(b"\0\0\x01\xb5\x89\x13\0\0\x01\0\0\0\x01\x20")?;
    let mut b = Bits(vol, 0);
    if b.get(17)? != 0x189 { return None; }
    let aspect = match b.get(4)? {
        15 => ratio(b.get(8)?, b.get(8)?),
        n => *[(0,0), (1,1), (12,11), (10,11), (16,11), (40,33)].get(n as usize)?,
    };
    if b.get(8)? != 0xb1 || b.get(16)? == 0 || b.get(3)? != 5 { return None; }
    let width = b.get(13)?;
    if b.get(1)? == 0 { return None; }
    let height = b.get(13)?;
    if !dimensions(width, height) || b.get(7)? != 0x51 { return None; }
    b.get(1)?;
    if b.get(2)? != 0 { return None; }
    Some(Stream { codec: "mpeg4", long: "MPEG-4 part 2", profile: "Simple Profile", width, height, pix: "yuv420p",
        aspect, level: Some(level as i32), chroma: "left", extra: data.len(), mime: "mp4v.20".into(), ..Stream::default() })
}

pub fn vp8(data: &[u8], key: bool) -> Option<(u32, u32)> {
    let header = le32(data, 0)? & 0xffffff;
    if header & 31 != 0x10 | (!key) as u32 || header >> 5 < 3 || (header >> 5) as usize + if key { 10 } else { 3 } >= data.len() { return None; }
    if !key { return Some((0, 0)); }
    if data.get(3..6)? != b"\x9d\x01\x2a" { return None; }
    let (w, h) = (le16(data, 6)?, le16(data, 8)?);
    (w < 16384 && h < 16384 && dimensions(w, h)).then_some((w, h))
}

pub fn vp9(data: &[u8], key: bool, w: u32, h: u32) -> Option<()> {
    if data.len() < 8 || data[0] & 0xfe != if key { 0x82 } else { 0x86 } { return None; }
    let resilient = data[0] & 1 != 0;
    let mut b = Bits(data, 8);
    if key {
        if b.get(24)? != 0x498342 || b.get(4)? != 0 { return None; }
    } else {
        if !resilient { b.get(2)?; }
        b.get(20)?; // refresh flags and three references
    }
    if (key || b.get(1)? == 0 && b.get(1)? == 0 && b.get(1)? == 0) && (b.get(16)? + 1 != w || b.get(16)? + 1 != h) { return None; }
    if b.get(1)? != 0 { return None; }
    if !key {
        b.get(1)?;
        if b.get(1)? == 0 { b.get(2)?; }
    }
    if !resilient { b.get(2)?; }
    b.get(11)?; // context, filter level and sharpness
    if b.get(1)? != 0 && b.get(1)? != 0 {
        for _ in 0..6 { if b.get(1)? != 0 { b.get(7)?; } }
    }
    b.get(8)?;
    for _ in 0..3 { if b.get(1)? != 0 { b.get(5)?; } }
    if b.get(1)? != 0 { // segmentation
        if b.get(1)? != 0 {
            for _ in 0..7 { if b.get(1)? != 0 { b.get(8)?; } }
            if b.get(1)? != 0 { for _ in 0..3 { if b.get(1)? != 0 { b.get(8)?; } } }
        }
        if b.get(1)? != 0 {
            b.get(1)?;
            for _ in 0..8 { for n in [9, 7, 2, 0] { if b.get(1)? != 0 { b.get(n)?; } } }
        }
    }
    let cols = w.div_ceil(64);
    let mut log = 0;
    while 64 << log < cols { log += 1; }
    while cols >> (log + 1) >= 4 && b.get(1)? != 0 { log += 1; }
    if b.get(1)? != 0 { log += 1 + b.get(1)?; }
    let bytes = b.get(16)? as usize;
    if bytes == 0 || b.get((8 - b.1 % 8) % 8)? != 0 { return None; }
    let mut data = data.get(b.1/8..)?;
    if take(&mut data, bytes)?[0] & 128 != 0 { return None; }
    for _ in 1..1 << log {
        let size = be32(take(&mut data, 4)?, 0)? as usize;
        if *take(&mut data, size)?.first()? & 128 != 0 { return None; }
    }
    (data.first()? & 128 == 0).then_some(())
}

pub fn vp9_mime(w: u32, h: u32, rate: (u32, u32)) -> Option<String> {
    let area = w * h;
    let per_second = area as u64 * rate.0 as u64 / rate.1 as u64;
    for (level, samples, picture, dim) in [
        (10, 829440, 36864, 512), (11, 2764800, 73728, 768), (20, 4608000, 122880, 960),
        (21, 9216000, 245760, 1344), (30, 20736000, 552960, 2048), (31, 36864000, 983040, 2752),
        (40, 83558400, 2228224, 4160), (41, 160432128, 2228224, 4160), (50, 311951360, 8912896, 8384),
        (51, 588251136, 8912896, 8384), (52, 1176502272, 8912896, 8384),
    ] {
        if area <= picture && w.max(h) <= dim && per_second <= samples { return Some(format!("vp09.00.{level}.08")); }
    }
    None
}
