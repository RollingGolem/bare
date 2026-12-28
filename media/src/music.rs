use super::*;

fn comments(mut b: &[u8], tags: &mut Tags) -> Option<()> {
    fn string<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
        let n = le32(take(data, 4)?, 0)?;
        take(data, n as usize)
    }
    string(&mut b)?;
    let count = le32(take(&mut b, 4)?, 0)?;
    for _ in 0..count {
        let pair = string(&mut b)?;
        let at = pair.iter().position(|&c| c == b'=')?;
        let key = match &pair[..at] {
            b"encoder" => "encoder", b"title" => "title", b"artist" => "artist", b"album" => "album",
            b"date" => "date", b"genre" => "genre", b"comment" => "comment", b"tracknumber" => "track",
            _ => return None,
        };
        tags.add(key, &pair[at+1..])?;
    }
    b.is_empty().then_some(())
}

struct Page<'a> {
    flags: u8,
    serial: u32,
    end: u64,
    laces: &'a [u8],
    data: &'a [u8],
}

impl<'a> Page<'a> {
    fn read(b: &mut &'a [u8], seq: u32) -> Option<Self> {
        let h = take(b, 27)?;
        if !h.starts_with(b"OggS\0") || le32(h, 18)? != seq || h[26] == 0 { return None; }
        let laces = take(b, h[26] as usize)?;
        let n = laces.iter().map(|&v| v as usize).sum();
        let data = take(b, n)?;
        let crc = bare::crc::Mode::new(false, false);
        let sum = [&h[..22], &[0; 4], &h[26..], laces, data].iter().fold(0, |sum, part| crc.update::<false>(sum, part));
        if le32(h, 22)? != sum { return None; }
        Some(Self { flags: h[5], serial: le32(h, 14)?, end: u64::from_le_bytes(h[6..14].try_into().ok()?), laces, data })
    }
    fn packet(&mut self) -> Option<&'a [u8]> {
        let mut n = 0;
        loop {
            let x = take(&mut self.laces, 1)?[0];
            n += x as usize;
            if x != 255 { break; }
        }
        if n == 0 { return None; }
        take(&mut self.data, n)
    }
}

pub fn ogg(mut b: &[u8]) -> Option<Media> {
    let mut bos = Page::read(&mut b, 0)?;
    let id = bos.packet()?;
    let mut head = Page::read(&mut b, 1)?;
    if bos.flags != 2 || !bos.laces.is_empty() || head.flags != 0 || bos.end != 0 || head.end != 0 || bos.serial != head.serial { return None; }
    let tag = head.packet()?;
    let (mut s, text) = if id.starts_with(b"OpusHead") {
        (audio::opus(id)?, tag.strip_prefix(b"OpusTags")?)
    } else {
        let setup = head.packet()?;
        let mut s = audio::vorbis(id, setup)?;
        s.extra = setup.len() + 61; // Xiph lacing, identification and an empty comment header.
        (s, tag.strip_prefix(b"\x03vorbis")?.strip_suffix(&[1])?)
    };
    if !head.laces.is_empty() { return None; }
    comments(text, &mut s.tags)?;
    let opus = s.codec == "opus";
    let (mut count, mut end, mut seq) = (0u64, 0, 2);
    while !b.is_empty() {
        let mut page = Page::read(&mut b, seq)?;
        if page.serial != bos.serial || page.flags != if b.is_empty() { 4 } else { 0 } || page.end <= end || page.end > (1 << 40) { return None; }
        while !page.laces.is_empty() {
            let packet = page.packet()?;
            if opus {
                if !audio::opus_20ms(packet) { return None; }
            } else if packet[0] & 1 != 0 { return None; }
            count += 1;
        }
        end = page.end;
        if opus && (end > count * 960 || count * 960 - end >= if b.is_empty() { 960 } else { 1 }) { return None; }
        seq += 1;
    }
    if count <= (!opus) as u64 || end <= s.padding as u64 { return None; }
    s.scale = s.sample_rate;
    s.start = Some(0);
    s.duration = Some(end);
    s.packets = Some(count);
    s.decoded = Some(count - (!opus) as u64);
    Some(Media::single("ogg", "Ogg", 100, s, Tags::default()))
}

const CRC16: [u16; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut j = 0;
        while j < 8 { crc = crc << 1 ^ if crc >> 15 != 0 { 0x8005 } else { 0 }; j += 1; }
        table[i] = crc;
        i += 1;
    }
    table
};

fn frame_header(mut b: &[u8], stream: &Stream, index: u64, samples: u64) -> Option<usize> {
    let frame = b;
    let h = take(&mut b, 4)?;
    if h[..2] != [0xff, 0xf8] || h[3] & 1 != 0 { return None; }
    let channels = match h[3] >> 4 { 0 => 1, 1 | 8..=10 => 2, _ => return None };
    let bits = [stream.raw_bits, 8, 12, 0, 16, 20, 24, 32][(h[3] as usize >> 1) & 7];
    let rate = *[stream.sample_rate, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000].get((h[2] & 15) as usize)?;
    if bits != stream.raw_bits || rate != stream.sample_rate || channels != stream.channels { return None; }
    let first = take(&mut b, 1)?[0];
    let n = first.leading_ones();
    if n == 1 || n > 5 { return None; }
    let mut number = (first & (127 >> n)) as u64;
    for _ in 1..n {
        let x = take(&mut b, 1)?[0];
        if x & 192 != 128 { return None; }
        number = number << 6 | (x & 63) as u64;
    }
    let block = match h[2] >> 4 {
        0 => return None, 1 => 192, i @ 2..=5 => 144 << i,
        6 => take(&mut b, 1)?[0] as u64 + 1, 7 => be16(take(&mut b, 2)?, 0)? as u64 + 1,
        i => 1 << i,
    };
    if number != index || block != samples { return None; }
    let size = frame.len() - b.len();
    let mut crc = 0u8;
    for &x in &frame[..size] {
        crc ^= x;
        for _ in 0..8 { crc = crc << 1 ^ if crc & 128 != 0 { 7 } else { 0 }; }
    }
    (b.first()? == &crc).then_some(size + 1)
}

fn flac_frames(mut b: &[u8], s: &Stream, info: &[u8]) -> Option<u64> {
    let block = be16(info, 0)? as u64;
    if block < 16 || block != be16(info, 2)? as u64 { return None; }
    let min = (be32(info, 3)? & 0xffffff) as usize;
    let max = (be32(info, 6)? & 0xffffff) as usize;
    let samples = s.duration?;
    let frames = samples.div_ceil(block);
    if min < 9 || min > max || frames * min as u64 > b.len() as u64 { return None; }
    let (mut shortest, mut longest) = (max, min);
    for index in 0..frames {
        let header = frame_header(b, s, index, block.min(samples - index * block))?;
        let mut crc = 0u16;
        let mut n = 0;
        loop {
            let &x = b.get(n)?;
            crc = crc << 8 ^ CRC16[((crc >> 8) as u8 ^ x) as usize];
            n += 1;
            if n > max { return None; }
            if n >= min && n >= header + 3 && crc == 0 && (b.len() == n || b[n..].starts_with(b"\xff\xf8")) { break; }
        }
        shortest = shortest.min(n);
        longest = longest.max(n);
        b = &b[n..];
    }
    (b.is_empty() && (shortest, longest) == (min, max)).then_some(frames)
}

pub fn flac(b: &[u8]) -> Option<Media> {
    let mut b = b.strip_prefix(b"fLaC\0\0\0\x22")?;
    let info = take(&mut b, 34)?;
    let values = be64(info, 10)?;
    let rate = (values >> 44) as u32;
    let channels = ((values >> 41) as u32 & 7) + 1;
    let bits = ((values >> 36) as u32 & 31) + 1;
    let samples = values & 0xfffffffff;
    if !(8000..=192000).contains(&rate) || !matches!(bits, 16 | 24) || samples == 0 { return None; }
    let mut tags = Tags::default();
    let mut seen = false;
    loop {
        let h = be32(take(&mut b, 4)?, 0)?;
        let data = take(&mut b, (h & 0xffffff) as usize)?;
        match h >> 24 & 127 {
            1 if data.iter().all(|&x| x == 0) => (),
            4 if !seen => { comments(data, &mut tags)?; seen = true; }
            _ => return None,
        }
        if h >> 31 != 0 { break; }
    }
    let mut s = Stream { codec: "flac", long: "FLAC (Free Lossless Audio Codec)", mime: "flac".into(), raw_bits: bits,
        sample_fmt: if bits == 16 { "s16" } else { "s32" }, sample_rate: rate, channels, layout: audio::layout(channels)?,
        scale: rate, duration: Some(samples), extra: 34, ..Stream::default() };
    let frames = flac_frames(b, &s, info)?;
    s.start = (frames > 1).then_some(0);
    s.packets = Some(frames);
    s.decoded = s.packets;
    Some(Media::single("flac", "raw FLAC", 100, s, tags))
}

fn id3(mut b: &[u8]) -> Option<(Tags, &[u8])> {
    fn size(b: &[u8]) -> Option<usize> {
        b.iter().try_fold(0, |n, &x| (x < 128).then_some(n << 7 | x as usize))
    }
    let head = take(&mut b, 10)?;
    if &head[..6] != b"ID3\x04\0\0" { return None; }
    let length = size(&head[6..])?;
    if length > 1024 { return None; }
    let mut frames = take(&mut b, length)?;
    let mut tags = Tags::default();
    while !frames.is_empty() && frames[0] != 0 {
        let h = take(&mut frames, 10)?;
        if h[8..] != [0,0] { return None; }
        let key = match &h[..4] {
            b"TSSE" => "encoder", b"TIT2" => "title", b"TPE1" => "artist", b"TALB" => "album",
            b"TDRC" => "date", b"TCON" => "genre", b"TRCK" => "track", _ => return None,
        };
        let text = take(&mut frames, size(&h[4..8])?)?.strip_prefix(&[3])?.strip_suffix(&[0])?;
        tags.add(key, text)?;
    }
    if frames.iter().any(|&c| c != 0) { return None; }
    Some((tags, b))
}

fn mp3_frame<'a>(b: &mut &'a [u8], rate: u32, channels: u32) -> Option<(u64, &'a [u8])> {
    let h = b.get(..4)?;
    let hz = *[44100, 48000, 32000].get((h[2] >> 2 & 3) as usize)?;
    if h[..2] != [255, 251] || hz != rate || (h[3] >> 6 == 3) != (channels == 1) || h[3] & 3 == 2 { return None; }
    let kb = *[0,32,40,48,56,64,80,96,112,128,160,192,224,256,320].get((h[2] >> 4) as usize)?;
    if kb == 0 { return None; }
    let length = kb * 144000 / hz + (h[2] >> 1 & 1) as u32;
    Some((kb as u64 * 1000, take(b, length as usize)?))
}

fn music_crc(crc: u16, bytes: &[u8]) -> u16 {
    const TABLE: [u16; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 { table[i] = CRC16[(i as u8).reverse_bits() as usize].reverse_bits(); i += 1; }
        table
    };
    bytes.iter().fold(crc, |r, &x| r >> 8 ^ TABLE[(r as u8 ^ x) as usize])
}

pub fn mp3(b: &[u8]) -> Option<Media> {
    let (tags, mut frames) = id3(b)?;
    let size = frames.len() as u64;
    let rate = *[44100, 48000, 32000].get((frames.get(2)? >> 2 & 3) as usize)?;
    let channels = if *frames.get(3)? >> 6 == 3 { 1 } else { 2 };
    let (_, first) = mp3_frame(&mut frames, rate, channels)?;
    let offset = if channels == 1 { 21 } else { 36 };
    let x = first.get(offset..offset + 156)?;
    let vbr = match &x[..4] { b"Xing" => true, b"Info" => false, _ => return None };
    let n = be32(x, 8)? as u64;
    if be32(x, 4)? != 15 || n < 2 || be32(x, 12)? as u64 != size || !x[16..116].is_sorted() ||
        !x[120..].starts_with(b"Lavc") || be32(x, 148)? as u64 != size || first[4..offset].iter().any(|&x| x != 0) { return None; }
    let crc = music_crc(0, &first[..offset+154]);
    let padded = music_crc(crc, &[0; 15][..36-offset]);
    if padded as u32 != be16(x, 154)? || music_crc(0, frames) as u32 != be16(x, 152)? { return None; }
    let delay = be16(x, 141)? >> 4;
    let pad = be16(x, 142)? & 4095;
    if delay != 576 || !(529..=1680).contains(&pad) { return None; }
    let samples = (n * 1152).checked_sub((delay + pad) as u64)?;
    if samples == 0 { return None; }
    let mut bitrate = 0;
    for i in 0..n {
        let (bits, _) = mp3_frame(&mut frames, rate, channels)?;
        if !vbr && i > 0 && bits != bitrate { return None; }
        bitrate = bits;
    }
    if !frames.is_empty() { return None; }
    if vbr { bitrate = (size * 8 * rate as u64 + n * 576) / (n * 1152); }
    let ticks = 14_112_000 / rate as u64;
    let mut s = Stream { codec: "mp3", long: "MP3 (MPEG audio layer 3)", mime: "mp4a.40.34".into(), sample_fmt: "fltp",
        sample_rate: rate, channels, layout: audio::layout(channels)?, start: Some((delay as u64 + 529) * ticks), scale: 14_112_000,
        duration: Some(samples * ticks), bitrate, decoded: Some(n), packets: Some(n), ..Stream::default() };
    if channels == 2 { s.tags.add("encoder", &x[120..129])?; }
    let score = match n { 2 => 1, 3..=5 => 25, _ => 52 };
    Some(Media::single("mp3", "MP2/3 (MPEG audio layer 2/3)", score, s, tags))
}
