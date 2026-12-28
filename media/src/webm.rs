//! Finite, unlaced Matroska and WebM segments with a millisecond clock.
use super::*;

fn uint(b: &[u8]) -> Option<u64> {
    if b.is_empty() || b.len() > 8 { return None; }
    Some(b.iter().fold(0u64, |n, &v| n << 8 | v as u64))
}
fn vint(b: &mut &[u8], id: bool) -> Option<u64> {
    let n = b.first()?.leading_zeros() as usize + 1;
    if n > if id { 4 } else { 8 } { return None; }
    let v = uint(take(b, n)?)?;
    let bit = 1u64 << (n * 7);
    if v == 2 * bit - 1 { return None; }
    Some(if id { v } else { v - bit })
}
fn element<'a>(b: &mut &'a [u8]) -> Option<(u32, &'a [u8])> {
    let id = vint(b, true)? as u32;
    let size = vint(b, false)? as usize;
    Some((id, take(b, size)?))
}
fn expect<'a>(b: &mut &'a [u8], key: u32) -> Option<&'a [u8]> {
    let (id, data) = element(b)?;
    (key == id).then_some(data)
}
fn checked(mut b: &[u8]) -> Option<&[u8]> {
    if b.first() == Some(&0xbf) {
        let sum = expect(&mut b, 0xbf)?;
        if sum != bare::crc::Mode::new(false, true).crc32b(0, b).to_le_bytes() { return None; }
    }
    Some(b)
}
fn fields<const N: usize>(mut b: &[u8], keys: [u32; N]) -> Option<[Option<&[u8]>; N]> {
    let mut parts = [None; N];
    while !b.is_empty() {
        let (id, data) = element(&mut b)?;
        if id == 0xec { continue; }
        let i = keys.iter().position(|&key| id == key)?;
        if parts[i].replace(data).is_some() { return None; }
    }
    Some(parts)
}

fn frame_rate(ns: u64) -> Option<(u32, u32)> {
    match ns {
        41_708_333 => Some((24000, 1001)),
        33_366_666 => Some((30000, 1001)),
        16_683_333 => Some((19001, 317)),
        8_000_000..=1_000_000_000 => {
            let fps = 1_000_000_000 / ns;
            (1_000_000_000 / fps == ns).then_some((fps as u32, 1))
        }
        _ => None,
    }
}

fn picture(info: &[u8], codec: &[u8], extra: Option<&[u8]>, ns: u64) -> Option<Stream> {
    let [w, h, interlace, color] = fields(info, [0xb0, 0xba, 0x9a, 0x55b0])?;
    let width = u32::try_from(uint(w?)?).ok()?;
    let height = u32::try_from(uint(h?)?).ok()?;
    if !video::dimensions(width, height) || interlace? != [2] || color? != [0x55, 0xb9, 0x81, 1] { return None; }
    let rate = frame_rate(ns)?;
    let mut s = Stream { width, height, rate, aspect: (1,1), pix: "yuv420p", order: "progressive", range: "tv", ..Stream::default() };
    match (codec, extra) {
        (b"V_VP8", None) => { s.codec = "vp8"; s.long = "On2 VP8"; s.profile = "0"; s.mime = "vp8".into(); }
        (b"V_VP9", None) => {
            s.codec = "vp9"; s.long = "Google VP9"; s.profile = "Profile 0"; s.mime = video::vp9_mime(width, height, rate)?;
        }
        (b"V_MPEG4/ISO/AVC", Some(avc)) => {
            s = video::avc(avc)?;
            if s.width != width || s.height != height || s.aspect != (1,1) || s.rate != rate { return None; }
            s.range = "tv";
        }
        _ => return None,
    }
    Some(s)
}

fn sound(info: &[u8], codec: &[u8], extra: &[u8], delay: u64, preroll: Option<&[u8]>) -> Option<Stream> {
    let [channels, freq, bits] = fields(info, [0x9f, 0xb5, 0x6264])?;
    let s = match codec {
        b"A_OPUS" if uint(preroll?)? == 80_000_000 && uint(bits?)? == 16 => audio::opus(extra)?,
        b"A_AAC" if preroll.is_none() && uint(bits?)? == 32 => {
            let mut s = audio::aac(extra)?;
            s.padding = 1024;
            s
        }
        b"A_VORBIS" if preroll.is_none() && uint(bits?)? == 32 => {
            let mut raw = extra.strip_prefix(&[2, 30])?;
            let comment_size = take(&mut raw, 1)?[0] as usize;
            let id = take(&mut raw, 30)?;
            if !take(&mut raw, comment_size)?.starts_with(b"\x03vorbis") { return None; }
            let mut s = audio::vorbis(id, raw)?;
            s.extra = extra.len();
            s.padding = 128;
            s.bitrate = 0;
            s
        }
        _ => return None,
    };
    let rate = s.sample_rate as u64;
    if uint(channels?)? != s.channels as u64 || freq? != (rate as f64).to_be_bytes()
        || (s.padding as u64 * 1_000_000_000 + rate / 2) / rate != delay { return None; }
    Some(s)
}

fn track(b: &[u8], n: usize, webm: bool) -> Option<(u64, Stream)> {
    let [number, uid, lacing, language, default, codec, delay, preroll, ty, ns, video, audio, max_id, extra] =
        fields(b, [0xd7, 0x73c5, 0x9c, 0x22b59c, 0x88, 0x86, 0x56aa, 0x56bb, 0x83, 0x23e383, 0xe0, 0xe1, 0x55ee, 0x63a2])?;
    let uid = uint(uid?)?;
    let codec = codec?;
    if uid == 0 || uint(number?)? != n as u64 || lacing? != [0] || max_id.is_some_and(|v| v != [0])
        || webm && matches!(codec, b"V_MPEG4/ISO/AVC" | b"A_AAC") { return None; }
    let mut s = match uint(ty?)? {
        1 if audio.is_none() && delay.is_none() && preroll.is_none() => picture(video?, codec, extra, uint(ns?)?)?,
        2 if video.is_none() => sound(audio?, codec, extra?, uint(delay?)?, preroll)?,
        _ => return None,
    };
    let lang = language?;
    if lang.len() != 3 || !lang.iter().all(u8::is_ascii_lowercase) { return None; }
    if lang != b"und" { s.tags.add("language", lang)?; }
    s.default = match default { Some([0]) => false, Some([1]) | None => true, _ => return None };
    s.scale = 1000;
    s.start = Some(0);
    s.packets = Some(0);
    Some((uid, s))
}

fn tags(mut data: &[u8], media: &mut Media, ids: &[u64]) -> Option<()> {
    while !data.is_empty() {
        let mut tag = expect(&mut data, 0x7373)?;
        let mut target = expect(&mut tag, 0x63c0)?;
        let tags = if target.is_empty() { &mut media.tags } else {
            let uid = uint(expect(&mut target, 0x63c5)?)?;
            if !target.is_empty() { return None; }
            &mut media.streams[ids.iter().position(|&id| id == uid)?].tags
        };
        while !tag.is_empty() {
            let [key, value] = fields(expect(&mut tag, 0x67c8)?, [0x45a3, 0x4487])?;
            let value = value?;
            let name = match key? {
                b"ENCODER" => "ENCODER", b"DURATION" => "DURATION", b"ARTIST" => "ARTIST",
                b"ALBUM" => "ALBUM", b"COMMENT" => "COMMENT", _ => return None,
            };
            tags.add(name, value.strip_suffix(&[0]).unwrap_or(value))?;
        }
    }
    Some(())
}

fn cluster(mut b: &[u8], media: &mut Media, end: &mut [u64], ms: u64) -> Option<()> {
    let base = uint(expect(&mut b, 0xe7)?)?;
    if base > ms || b.is_empty() { return None; }
    while !b.is_empty() {
        let (kind, data) = element(&mut b)?;
        let (mut block, duration, discard) = match kind {
            0xa3 => (data, None, None),
            0xa0 => {
                let [block, duration, discard] = fields(data, [0xa1, 0x9b, 0x75a2])?;
                (block?, duration, discard)
            }
            _ => return None,
        };
        let n = vint(&mut block, false)?.checked_sub(1)? as usize;
        let s = media.streams.get_mut(n)?;
        let header = take(&mut block, 3)?;
        let pts = base as i64 + be16(header, 0)? as i16 as i64;
        if pts < 0 || pts as u64 > ms || header[2] & 0x7f != 0 || block.is_empty() { return None; }
        let count = s.packets?;
        let key = header[2] == 128;
        if count == 0 && (pts != 0 || s.width != 0 && !key) { return None; }
        let pts = pts as u64;
        let (step, expected) = match s.codec {
            "opus" => (20, count * 20),
            "aac" | "vorbis" => {
                let rate = s.sample_rate as u64;
                let expected = if s.codec == "aac" { count * 1_024_000 / rate } else { end[n] };
                ((1_024_000 + rate/2) / rate, expected)
            }
            _ => {
                let (num, den) = (s.rate.0 as u64, 1000 * s.rate.1 as u64);
                ((den + num/2) / num, count * den / num)
            }
        };
        if s.codec != "h264" && pts.abs_diff(expected) > 1 { return None; }
        let ticks = match duration {
            Some(d) => uint(d)?,
            None if s.codec == "vorbis" => return None,
            None => step,
        };
        if ticks == 0 || ticks > step+1 || pts + ticks > ms { return None; }
        if let Some(discard) = discard {
            if s.width != 0 || uint(discard)? > (step+1) * 1_000_000 { return None; }
        }
        end[n] = end[n].max(pts + ticks);
        match s.codec {
            "vp9" => video::vp9(block, key, s.width, s.height)?,
            "vp8" => {
                let dims = video::vp8(block, key)?;
                if key && dims != (s.width, s.height) { return None; }
            }
            "h264" => video::avc_sample(block, key, s)?,
            "aac" => audio::aac_sample(block, s.channels)?,
            "opus" if audio::opus_20ms(block) => (),
            "vorbis" if block[0] & 1 == 0 => (),
            _ => return None,
        }
        s.packets = Some(count + 1);
    }
    Some(())
}

fn seek(mut table: &[u8], segment: &[u8]) -> Option<()> {
    while !table.is_empty() {
        let [id, pos] = fields(expect(&mut table, 0x4dbb)?, [0x53ab, 0x53ac])?;
        let off = uint(pos?)? as usize;
        if id?.len() != 4 || !segment.get(off..)?.starts_with(id?) { return None; }
    }
    Some(())
}

fn cues(mut b: &[u8], segment: &[u8], tracks: usize) -> Option<()> {
    while !b.is_empty() {
        let [time, pos] = fields(expect(&mut b, 0xbb)?, [0xb3, 0xb7])?;
        uint(time?)?;
        let [track, cluster, offset] = fields(pos?, [0xf7, 0xf1, 0xf0])?;
        let n = uint(track?)? as usize;
        if n == 0 || n > tracks { return None; }
        let mut c = segment.get(uint(cluster?)? as usize..)?;
        let data = expect(&mut c, 0x1f43b675)?;
        if !matches!(data.get(uint(offset?)? as usize)?, 0xa3 | 0xa0) { return None; }
    }
    Some(())
}

pub fn probe(mut b: &[u8]) -> Option<Media> {
    let [version, read, id_width, size_width, doctype, doc, compat] =
        fields(expect(&mut b, 0x1a45dfa3)?, [0x4286, 0x42f7, 0x42f2, 0x42f3, 0x4282, 0x4287, 0x4285])?;
    if version? != [1] || read? != [1] || id_width? != [4] || size_width? != [8] || !matches!(doc?, [2] | [4]) || compat? != [2] { return None; }
    let webm = match doctype? { b"webm" => true, b"matroska" => false, _ => return None };
    let segment = expect(&mut b, 0x18538067)?;
    if !b.is_empty() { return None; }
    let mut b = segment;
    seek(checked(expect(&mut b, 0x114d9b74)?)?, segment)?;
    if b.first() == Some(&0xec) { expect(&mut b, 0xec)?; }
    let [scale, mux, writer, uid, title, duration] =
        fields(checked(expect(&mut b, 0x1549a966)?)?, [0x2ad7b1, 0x4d80, 0x5741, 0x73a4, 0x7ba9, 0x4489])?;
    if uint(scale?)? != 1_000_000 || !mux?.starts_with(b"Lavf") || writer? != mux? || uid.is_some_and(|v| v.len() != 16) { return None; }
    let duration = f64::from_be_bytes(duration?.try_into().ok()?);
    if !(1.0..=1_000_000_000.0).contains(&duration) || duration != duration as u64 as f64 { return None; }
    let ms = duration as u64;
    let mut media = Media { name: "matroska,webm", long: "Matroska / WebM", score: 100, start: Some(0), duration: Some(ms * 1000),
        streams: Vec::new(), tags: Tags::default() };
    if let Some(title) = title { media.tags.add("title", title)?; }
    let mut tracks = checked(expect(&mut b, 0x1654ae6b)?)?;
    let mut ids = Vec::new();
    while !tracks.is_empty() {
        if ids.len() == 8 { return None; }
        let (uid, s) = track(expect(&mut tracks, 0xae)?, ids.len() + 1, webm)?;
        if ids.contains(&uid) { return None; }
        ids.push(uid);
        media.streams.push(s);
    }
    if ids.is_empty() { return None; }
    tags(checked(expect(&mut b, 0x1254c367)?)?, &mut media, &ids)?;
    let mut end = vec![0; ids.len()];
    while b.starts_with(b"\x1f\x43\xb6\x75") { cluster(checked(expect(&mut b, 0x1f43b675)?)?, &mut media, &mut end, ms)?; }
    cues(checked(expect(&mut b, 0x1c53bb6b)?)?, segment, ids.len())?;
    if !b.is_empty() || !end.contains(&ms) { return None; }
    for (s, t) in media.streams.iter_mut().zip(end) {
        let count = s.packets?;
        if count == 0 || s.codec == "h264" && (count <= 4 || s.rate.0 <= 5 * s.rate.1) { return None; }
        let duration = format!("{:02}:{:02}:{:02}.{:03}000000", t / 3_600_000, t / 60_000 % 60, t / 1000 % 60, t % 1000);
        if !s.tags.0.iter().any(|(k, v)| *k == "DURATION" && *v == duration) { return None; }
        let skip = matches!(s.codec, "aac" | "vorbis") as u64;
        if count <= skip { return None; }
        s.decoded = Some(count - skip);
        if s.width != 0 && count <= 2 && s.rate.0 <= 5 { s.real_rate = Some((1000, 1)); }
    }
    Some(media)
}
