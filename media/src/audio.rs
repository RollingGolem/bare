use super::*;

pub fn layout(channels: u32) -> Option<&'static str> {
    match channels { 1 => Some("mono"), 2 => Some("stereo"), _ => None }
}

pub fn pcm(code: u32, bits: u32, rate: u32, channels: u32) -> Option<Stream> {
    if !(8000..=384000).contains(&rate) || !(1..=8).contains(&channels) { return None; }
    let (codec, long, sample_fmt) = match (code, bits) {
        (1, 8) => ("pcm_u8", "PCM unsigned 8-bit", "u8"),
        (1, 16) => ("pcm_s16le", "PCM signed 16-bit little-endian", "s16"),
        (1, 24) => ("pcm_s24le", "PCM signed 24-bit little-endian", "s32"),
        (1, 32) => ("pcm_s32le", "PCM signed 32-bit little-endian", "s32"),
        (3, 32) => ("pcm_f32le", "PCM 32-bit floating point little-endian", "flt"),
        (3, 64) => ("pcm_f64le", "PCM 64-bit floating point little-endian", "dbl"),
        (6, 8) => ("pcm_alaw", "PCM A-law / G.711 A-law", "s16"),
        (7, 8) => ("pcm_mulaw", "PCM mu-law / G.711 mu-law", "s16"),
        _ => return None,
    };
    Some(Stream { codec, long, sample_fmt, sample_rate: rate, scale: rate, channels, bits, tag: code.to_le_bytes(),
        bitrate: (rate * channels * bits) as u64, raw_bits: if code == 1 && bits >= 24 { bits } else { 0 }, ..Stream::default() })
}

fn wave_fmt(b: &[u8]) -> Option<Stream> {
    let (mut code, channels, rate, bits) = (le16(b, 0)?, le16(b, 2)?, le32(b, 4)?, le16(b, 14)?);
    let mut layout = "";
    match (code, b.len()) {
        (1, 16) => (),
        (_, 18) if le16(b, 16)? == 0 => (),
        (0xfffe, 40) if le16(b, 16)? == 22 && le16(b, 18)? == bits &&
            b[26..] == *b"\0\0\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71" => {
            code = le16(b, 24)?;
            layout = match (channels, le32(b, 20)?) {
                (_, 0) => "", (1, 4) => "mono", (2, 3) => "stereo", (6, 63) => "5.1",
                (6, 0x60f) => "5.1(side)", (8, 0x63f) => "7.1", _ => return None,
            };
        }
        _ => return None,
    }
    let mut s = pcm(code, bits, rate, channels)?;
    if le16(b, 12)? != channels * bits / 8 || le32(b, 8)? != s.bitrate as u32 / 8 { return None; }
    s.layout = layout;
    Some(s)
}

fn info(mut data: &[u8], tags: &mut Tags) -> Option<()> {
    if take(&mut data, 4)? != b"INFO" { return None; }
    while !data.is_empty() {
        let header = take(&mut data, 8)?;
        let name = match &header[..4] {
            b"ISFT" => "encoder", b"INAM" => "title", b"ICMT" => "comment", b"IART" => "artist",
            b"ICRD" => "date", b"IPRD" => "album", b"IGNR" => "genre", b"IPRT" => "track",
            b"ICOP" => "copyright", _ => return None,
        };
        let n = le32(header, 4)? as usize;
        tags.add(name, take(&mut data, n + (n & 1))?[..n].strip_suffix(&[0])?)?;
    }
    Some(())
}

pub fn wav(head: &[u8], size: usize) -> Option<Media> {
    if le32(head, 4)? as usize + 8 != size { return None; }
    let mut b = head.get(12..)?;
    let (mut fmt, mut fact, mut tags) = (None, None, Tags::default());
    loop {
        let header = take(&mut b, 8)?;
        let len = le32(header, 4)? as usize;
        let padded = len + (len & 1);
        if &header[..4] == b"data" {
            let mut s: Stream = fmt?;
            let block = (s.channels * s.bits / 8) as usize;
            if len == 0 || !len.is_multiple_of(block) || head.len() - b.len() + padded != size { return None; }
            let samples = (len / block) as u64;
            if fact.is_some_and(|n| n as u64 != samples) || s.tag[0] != 1 && fact.is_none() { return None; }
            if s.channels == 2 && s.bits == 16 && b.windows(4).any(|v| matches!(v, b"\x72\xf8\x1f\x4e" | b"\x7f\xfe\x80\x01" | b"\xfe\x7f\x01\x80")) { return None; }
            s.duration = Some(samples);
            let packet_samples = 1u64 << (s.sample_rate / 10).ilog2();
            s.packets = Some(samples.div_ceil(packet_samples));
            s.decoded = s.packets;
            return Some(Media::single("wav", "WAV / WAVE (Waveform Audio)", 99, s, tags));
        }
        let data = &take(&mut b, padded)?[..len];
        match &header[..4] {
            b"fmt " if fmt.is_none() => fmt = Some(wave_fmt(data)?),
            b"fact" if fact.is_none() && len == 4 => fact = Some(le32(data, 0)?),
            b"LIST" => info(data, &mut tags)?,
            b"JUNK" | b"PAD " => (),
            _ => return None,
        }
    }
}

pub fn aac(data: &[u8]) -> Option<Stream> {
    let config = be16(data, 0)?;
    if config >> 11 != 2 || config & 7 != 0 || !matches!(&data[2..], b"" | b"\x56\xe5\0") { return None; }
    let rate = *[96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000].get((config >> 7 & 15) as usize)?;
    let channels = config >> 3 & 15;
    Some(Stream { codec: "aac", long: "AAC (Advanced Audio Coding)", profile: "LC", sample_fmt: "fltp",
        sample_rate: rate, channels, layout: layout(channels)?, extra: data.len(), mime: "mp4a.40.2".into(), ..Stream::default() })
}

pub fn opus(h: &[u8]) -> Option<Stream> {
    if h.len() != 19 || !h.starts_with(b"OpusHead\x01") || h[16..] != [0; 3] { return None; }
    let channels = h[9] as u32;
    Some(Stream { codec: "opus", long: "Opus (Opus Interactive Audio Codec)", mime: "opus".into(),
        sample_fmt: "fltp", sample_rate: 48000, channels, layout: layout(channels)?, padding: le16(h, 10)?, extra: h.len(), ..Stream::default() })
}

pub fn vorbis(id: &[u8], setup: &[u8]) -> Option<Stream> {
    if id.len() != 30 || !id.starts_with(b"\x01vorbis\0\0\0\0") || id[29] != 1 || id[28] != 0xb8
        || setup.len() < 64 || !setup.starts_with(b"\x05vorbis") || setup.get(8..11)? != b"BCV" { return None; }
    let (channels, rate) = (id[11] as u32, le32(id, 12)?);
    if !(8000..=192000).contains(&rate) { return None; }
    Some(Stream { codec: "vorbis", long: "Vorbis", mime: "vorbis".into(), sample_fmt: "fltp",
        sample_rate: rate, channels, layout: layout(channels)?, bitrate: le32(id, 20)? as u64, ..Stream::default() })
}

pub fn aac_sample(data: &[u8], channels: u32) -> Option<()> {
    let h = *data.first()? >> 5;
    if h != channels as u8 - 1 && h != 6 { return None; }
    let bits = be16(data, data.len().checked_sub(2)?)?;
    (bits != 0 && bits.trailing_zeros() <= 7 && bits >> bits.trailing_zeros() & 7 == 7).then_some(())
}

pub fn opus_20ms(packet: &[u8]) -> bool {
    (2..=1276).contains(&packet.len()) && packet[0] & 3 == 0 &&
        matches!(packet[0] >> 3, 1 | 5 | 9 | 13 | 15 | 19 | 23 | 27 | 31)
}
