//! Non-fragmented QuickTime / ISO base media. Only one self-contained sample description per track.
use super::*;

fn atom<'a>(b: &mut &'a [u8]) -> Option<(&'a [u8; 4], &'a [u8])> {
    let header = take(b, 8)?;
    let data = take(b, (be32(header, 0)? as usize).checked_sub(8)?)?;
    Some((header.last_chunk()?, data))
}

fn boxes<'a, const N: usize>(mut data: &'a [u8], names: [&[u8; 4]; N]) -> Option<[Option<&'a [u8]>; N]> {
    let mut parts = [None; N];
    while !data.is_empty() {
        let (name, value) = atom(&mut data)?;
        let i = names.iter().position(|&n| n == name)?;
        if parts[i].replace(value).is_some() { return None; }
    }
    Some(parts)
}

fn only<'a>(mut data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let (key, value) = atom(&mut data)?;
    (key == name && data.is_empty()).then_some(value)
}

fn descriptor<'a>(b: &mut &'a [u8], kind: u8) -> Option<&'a [u8]> {
    if take(b, 1)?[0] != kind { return None; }
    let mut length = 0;
    for _ in 0..4 {
        let x = take(b, 1)?[0];
        length = length << 7 | (x & 127) as usize;
        if x < 128 { return take(b, length); }
    }
    None
}

fn esds(b: &[u8], kind: u8) -> Option<&[u8]> {
    let mut data = b.strip_prefix(&[0; 4])?;
    let mut es = descriptor(&mut data, 3)?;
    if !data.is_empty() || take(&mut es, 3)?[2] != 0 { return None; }
    let mut decoder = descriptor(&mut es, 4)?;
    if descriptor(&mut es, 6)? != [2] || !es.is_empty() { return None; }
    let head = take(&mut decoder, 13)?;
    if head[0] != kind || head[1] != if kind == 0x40 { 0x15 } else { 0x11 } { return None; }
    let config = descriptor(&mut decoder, 5)?;
    decoder.is_empty().then_some(config)
}

fn sound(tag: &[u8; 4], data: &[u8]) -> Option<Stream> {
    let channels = be16(data, 16)?;
    let rate = be16(data, 24)?;
    if be16(data, 18)? != 16 || be16(data, 26)? != 0 { return None; }
    let start = match be16(data, 8)? { 0 => 28, 1 if tag == b"mp4a" && be32(data, 28)? == 1024 => 44, _ => return None };
    let [es, wave, chan, bitrate] = boxes(data.get(start..)?, [b"esds", b"wave", b"chan", b"btrt"])?;
    if bitrate.is_some_and(|b| b.len() != 12) { return None; }
    match chan {
        Some(c) if c.len() == 16 && be32(c, 0)? == 0 && be32(c, 4)? == (99 + channels) << 16 | channels && c[8..] == [0; 8] => (),
        None => (),
        _ => return None,
    }
    let mut s = match tag {
        b"mp4a" => {
            let raw = match (es, wave) {
                (Some(raw), None) => raw,
                (None, Some(w)) => {
                    let [frma, mp4a, es, end] = boxes(w, [b"frma", b"mp4a", b"esds", &[0; 4]])?;
                    if frma? != b"mp4a" || mp4a? != [0; 4] || !end?.is_empty() { return None; }
                    es?
                }
                _ => return None,
            };
            let s = audio::aac(esds(raw, 0x40)?)?;
            if s.sample_rate != rate || s.channels != channels && (channels != 2 || chan.is_some()) { return None; }
            s
        }
        b"sowt" if wave.is_none() && es.is_none() && chan.is_some() => {
            let mut s = audio::pcm(1, 16, rate, channels)?;
            s.layout = audio::layout(channels)?;
            s
        }
        _ => return None,
    };
    s.tag = *tag;
    Some(s)
}

fn picture(tag: &[u8; 4], data: &[u8]) -> Option<Stream> {
    let [avc, es, pasp, bitrate] = boxes(data.get(78..)?, [b"avcC", b"esds", b"pasp", b"btrt"])?;
    if bitrate.is_some_and(|b| b.len() != 12) || be16(data, 40)? != 1 { return None; }
    let mut s = match tag {
        b"avc1" if es.is_none() => video::avc(avc?)?,
        b"mp4v" if avc.is_none() => video::mpeg4(esds(es?, 0x20)?)?,
        _ => return None,
    };
    if s.width != be16(data, 24)? || s.height != be16(data, 26)? { return None; }
    if let Some(p) = pasp {
        if p.len() != 8 { return None; }
        let r = ratio(be32(p, 0)?, be32(p, 4)?);
        if r.0 == 0 || r.1 == 0 || s.aspect.0 != 0 && r != s.aspect { return None; }
        s.aspect = r;
    }
    s.tag = *tag;
    Some(s)
}

fn creation(tags: &mut Tags, stamp: u32) -> Option<()> {
    if stamp == 0 { return Some(()); }
    let t = stamp as i64 - 2_082_844_800;
    if t < 0 { return None; }
    let mut year = 1970 + t / 31_536_000;
    if bare::time::utc(year, 1, 1, 0) > t { year -= 1; }
    let month = (1..=12).rev().find(|&m| bare::time::utc(year, m, 1, 0) <= t)?;
    let day = (t - bare::time::utc(year, month, 1, 0)) / 86400 + 1;
    let stamp = format!("{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000000Z", t / 3600 % 24, t / 60 % 60, t % 60);
    tags.add("creation_time", stamp.as_bytes())
}

fn sample_entry(stsd: &[u8], mdhd: &[u8], handler: &[u8], qt: bool) -> Option<Stream> {
    let mut b = stsd.strip_prefix(b"\0\0\0\0\0\0\0\x01")?;
    let (tag, data) = atom(&mut b)?;
    if !b.is_empty() || data.get(..8)? != b"\0\0\0\0\0\0\0\x01" || be32(handler, 0)? != 0 { return None; }
    if handler.get(4..8)? != if qt { b"mhlr" } else { &[0; 4] } || handler.get(12..24)? != [0; 12] { return None; }
    let mut s = match handler.get(8..12)? {
        b"vide" => picture(tag, data)?,
        b"soun" => sound(tag, data)?,
        _ => return None,
    };
    let tags = &mut s.tags;
    creation(tags, be32(mdhd, 4)?)?;
    let language = be16(mdhd, 20)?;
    if language != 0x7fff {
        if language & 0x8000 != 0 { return None; }
        let letters = [10, 5, 0].map(|shift| ((language >> shift & 31u32) + 96) as u8);
        if !letters.iter().all(u8::is_ascii_lowercase) { return None; }
        tags.add("language", &letters)?;
    }
    let name = handler.get(24..)?;
    let name = if qt {
        let (&n, name) = name.split_first()?;
        if n as usize != name.len() { return None; }
        name
    } else { name.strip_suffix(&[0])? };
    if !name.is_empty() { tags.add("handler_name", name)?; }
    let vendor = data.get(12..16)?.try_into().ok()?;
    if qt { tags.add("vendor_id", output::fourcc(vendor).as_bytes())?; }
    else if vendor != [0; 4] { return None; }
    if s.width > 0 {
        let n = data[42] as usize;
        if n > 31 { return None; }
        if n > 0 { tags.add("encoder", &data[43..43 + n])?; }
    }
    Some(s)
}

fn user_data(mut b: &[u8], qt: bool, tags: &mut Tags) -> Option<()> {
    if !qt {
        let meta = only(b, b"meta")?.strip_prefix(&[0; 4])?;
        let [hdlr, list] = boxes(meta, [b"hdlr", b"ilst"])?;
        if hdlr?.get(8..12)? != b"mdir" { return None; }
        b = list?;
    }
    while !b.is_empty() {
        let (key, value) = atom(&mut b)?;
        let name = match key {
            b"\xa9too" | b"\xa9swr" => "encoder", b"\xa9nam" => "title", b"\xa9ART" => "artist", b"\xa9alb" => "album",
            b"\xa9day" => "date", b"\xa9cmt" => "comment", b"\xa9gen" => "genre", b"\xa9wrt" => "composer", b"cprt" => "copyright",
            _ => return None,
        };
        let value = if qt {
            if be16(value, 0)? as usize + 4 != value.len() || be16(value, 2)? != 0x55c4 { return None; }
            &value[4..]
        } else { only(value, b"data")?.strip_prefix(b"\0\0\0\x01\0\0\0\0")? };
        tags.add(name, value)?;
    }
    Some(())
}

fn table(b: &[u8], width: usize) -> Option<&[u8]> {
    let n = be32(b, 4)? as usize;
    (be32(b, 0)? == 0 && n > 0 && b.len() == 8 + width * n).then_some(&b[8..])
}

fn timing(s: &mut Stream, stts: &[u8], ctts: Option<&[u8]>, edit: u32, duration: u32) -> Option<()> {
    let runs = table(stts, 8)?;
    let step = be32(runs, 4)?;
    let count = be32(runs, 0)? as u64;
    if step == 0 || count == 0 { return None; }
    if s.codec == "aac" {
        if step != 1024 || edit != 1024 || ctts.is_some() || s.frames <= 1 { return None; }
        let last = match runs.len() {
            8 if count == s.frames => 0,
            16 if count + 1 == s.frames && be32(runs, 8)? == 1 => be32(runs, 12)?,
            _ => return None,
        };
        if last > step || last == 0 && runs.len() != 8 || count * step as u64 + last as u64 != duration as u64 { return None; }
        s.padding = edit;
        s.duration = Some(duration.checked_sub(edit)? as u64);
        s.decoded = Some(s.frames - 1);
        return Some(());
    }
    if runs.len() != 8 || count != s.frames || count * step as u64 != duration as u64 { return None; }
    s.duration = Some(duration as u64);
    if s.width == 0 {
        if ctts.is_some() || edit != 0 || step != 1 { return None; }
        s.packets = Some(0);
        return Some(());
    }
    let rate = ratio(s.scale, step);
    if rate.0 as u64 > 1000 * rate.1 as u64 || s.rate.0 != 0 && s.rate != rate { return None; }
    s.rate = rate;
    if let Some(ctts) = ctts {
        // Composition timestamps must be a permutation of the constant-rate presentation times.
        if !matches!(be32(ctts, 0)?, 0 | 0x01000000) || ctts.len() != 8 + 8 * be32(ctts, 4)? as usize { return None; }
        let (mut decoded, mut shown, mut queued) = (0i64, 0i64, 0u64);
        for entry in ctts[8..].as_chunks::<8>().0 {
            let n = be32(entry, 0)? as i64;
            let offset = be32(entry, 4)? as i32 as i64 - edit as i64;
            if n == 0 || decoded + n > count as i64 || offset % step as i64 != 0 { return None; }
            for _ in 0..n {
                let next = decoded + offset / step as i64 - shown;
                if !(0..64).contains(&next) || queued & (1 << next) != 0 { return None; }
                queued |= 1 << next;
                while queued & 1 != 0 { queued >>= 1; shown += 1; }
                decoded += 1;
            }
        }
        if shown != count as i64 { return None; }
    } else if edit != 0 { return None; }
    s.decoded = Some(count);
    Some(())
}

struct Chunks<'a> {
    offsets: &'a [u8],
    width: usize,
    runs: &'a [u8],
    sizes: &'a [u8],
    fixed: usize,
    sync: Option<&'a [u8]>,
    chunk: u32,
    per_chunk: u32,
    samples: u64,
    bytes: u64,
    raw_ticks: u32,
}

const WINDOW: usize = 128 << 10;
struct Payload<'a> {
    file: &'a File,
    end: usize,
    inspect: usize,
    base: usize,
    buf: Vec<u8>,
}

impl Payload<'_> {
    fn check(&mut self, s: &Stream, at: usize, size: usize, first: bool, key: bool) -> Option<()> {
        let minimum = match s.codec { "h264" => 8, "mpeg4" => 7, _ => 2 };
        if size < minimum || size > 8 << 20 || at + size > self.end { return None; }
        if !first && at >= self.inspect { return Some(()); }
        let data = if let Some(d) = self.file.head.get(at..at+size) { d } else {
            if at + size > self.base + self.buf.len() {
                self.base = at;
                self.buf.resize(WINDOW.max(size).min(self.end - at), 0);
                self.file.read(at, &mut self.buf)?;
            }
            &self.buf[at - self.base..at - self.base + size]
        };
        match s.codec {
            "h264" => video::avc_sample(data, key, s),
            "mpeg4" => {
                let pic = if data.starts_with(b"\0\0\x01\xb3") { data.get(7..)? } else { data };
                let vop = pic.strip_prefix(b"\0\0\x01\xb6")?;
                (vop.len() >= 3 && vop[0] >> 6 == (!key) as u8).then_some(())
            }
            "aac" => audio::aac_sample(data, s.channels),
            _ => None,
        }
    }
}

impl Chunks<'_> {
    fn next(&self) -> Option<usize> {
        if self.width == 8 { Some(be64(self.offsets, 0)? as usize) }
        else { Some(be32(self.offsets, 0)? as usize) }
    }
    fn advance(&mut self, s: &mut Stream, payload: &mut Payload, mut at: usize) -> Option<usize> {
        take(&mut self.offsets, self.width)?;
        self.chunk += 1;
        if !self.runs.is_empty() && be32(self.runs, 0)? == self.chunk {
            let run = take(&mut self.runs, 12)?;
            self.per_chunk = be32(run, 4)?;
            if be32(run, 8)? != 1 { return None; }
        }
        let n = self.per_chunk as u64;
        if n == 0 || self.samples + n > s.frames { return None; }
        let start = at;
        if s.codec == "pcm_s16le" {
            let bytes = n * self.fixed as u64;
            if bytes > (payload.end - at) as u64 { return None; }
            at += bytes as usize;
            self.samples += n;
            *s.packets.as_mut()? += n.div_ceil(1024);
        } else {
            for _ in 0..n {
                let size = if self.fixed == 0 { be32(take(&mut self.sizes, 4)?, 0)? as usize } else { self.fixed };
                let key = if let Some(sync) = &mut self.sync {
                    if !sync.is_empty() && be32(sync, 0)? as u64 == self.samples + 1 { take(sync, 4)?; true } else { false }
                } else { true };
                payload.check(s, at, size, self.samples == 0, key)?;
                at += size;
                self.samples += 1;
            }
        }
        self.bytes += (at - start) as u64;
        Some(at)
    }
    fn finish(&self, s: &mut Stream) -> Option<()> {
        if !self.runs.is_empty() || !self.offsets.is_empty() || !self.sizes.is_empty()
            || self.samples != s.frames || self.sync.is_some_and(|sync| !sync.is_empty()) { return None; }
        if s.codec == "pcm_s16le" { s.decoded = s.packets; }
        else { s.bitrate = (self.bytes as u128 * 8 * s.scale as u128 / self.raw_ticks as u128) as u64; }
        Some(())
    }
}

fn identity(data: &[u8]) -> bool {
    data == b"\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x40\0\0\0"
}

fn track(data: &[u8], qt: bool, movie_scale: u32) -> Option<(Stream, Chunks<'_>, u32)> {
    let [tkhd, edts, mdia] = boxes(data, [b"tkhd", b"edts", b"mdia"])?;
    let tkhd = tkhd?;
    if tkhd.len() != 84 || !matches!(be32(tkhd, 0)?, 2 | 3) || !identity(&tkhd[40..76]) { return None; }
    let length = be32(tkhd, 20)?;
    let (edit, play) = if let Some(edts) = edts {
        let list = only(edts, b"elst")?;
        if list.len() != 20 || be64(list, 0)? != 1 || be32(list, 16)? != 0x10000 { return None; }
        (be32(list, 12)?, be32(list, 8)? as u64)
    } else { (0, length as u64) };
    let [mdhd, handler, minf] = boxes(mdia?, [b"mdhd", b"hdlr", b"minf"])?;
    let mdhd = mdhd?;
    if mdhd.len() != 24 || be32(mdhd, 0)? != 0 || be16(mdhd, 22)? != 0 { return None; }
    let [vmhd, smhd, hdlr, dinf, stbl] = boxes(minf?, [b"vmhd", b"smhd", b"hdlr", b"dinf", b"stbl"])?;
    if hdlr.is_some_and(|d| !qt || d.get(4..12) != Some(b"dhlrurl ")) { return None; }
    let dref = only(dinf?, b"dref")?;
    if be64(dref, 0)? != 1 || only(&dref[8..], b"url ")? != [0,0,0,1] { return None; }
    let [stsd, stts, ctts, stss, stsc, stsz, stco, co64, sgpd, sbgp] =
        boxes(stbl?, [b"stsd", b"stts", b"ctts", b"stss", b"stsc", b"stsz", b"stco", b"co64", b"sgpd", b"sbgp"])?;
    let mut s = sample_entry(stsd?, mdhd, handler?, qt)?;
    s.id = be32(tkhd, 12)?;
    s.default = tkhd[3] & 1 != 0;
    s.scale = be32(mdhd, 12)?;
    let offset = match (edts, ctts) {
        (None, Some(b)) if be32(b, 0)? == 0 => be32(b, 12)?,
        _ => 0,
    };
    s.start = Some(offset as u64);
    if !(1..=i32::MAX as u32).contains(&s.id) || !(1..=1_000_000_000).contains(&s.scale) { return None; }
    if s.width != 0 {
        if smhd.is_some() || vmhd? != [0,0,0,1,0,0,0,0,0,0,0,0] || be32(tkhd, 80)? != s.height << 16 { return None; }
        let w = (s.width as u64) << 16;
        let display = if s.aspect.1 > 0 { w * s.aspect.0 as u64 / s.aspect.1 as u64 } else { w };
        if be32(tkhd, 76)? as u64 != display { return None; }
    } else if vmhd.is_some() || smhd? != [0; 8] || s.scale != s.sample_rate || be64(tkhd, 76)? != 0 || stss.is_some() { return None; }
    let sizes = stsz?;
    let fixed = be32(sizes, 4)? as usize;
    s.frames = be32(sizes, 8)? as u64;
    if be32(sizes, 0)? != 0 || s.frames == 0 || sizes.len() != 12 + if fixed == 0 { 4 * s.frames as usize } else { 0 } { return None; }
    if s.codec == "pcm_s16le" {
        if fixed != 2 * s.channels as usize { return None; }
    } else if s.frames > 2_000_000 { return None; }
    if sgpd.is_some() || sbgp.is_some() {
        let group = sbgp?;
        if s.codec != "aac" || sgpd? != b"\x01\0\0\0roll\0\0\0\x02\0\0\0\x01\xff\xff" || group.len() != 20 ||
            group[..12] != *b"\0\0\0\0roll\0\0\0\x01" || be32(group, 12)? as u64 != s.frames || be32(group, 16)? != 1 { return None; }
    }
    s.packets = Some(s.frames);
    let raw_ticks = be32(mdhd, 16)?;
    timing(&mut s, stts?, ctts, edit + offset, raw_ticks)?;
    let units = s.duration? * movie_scale as u64;
    if units.div_ceil(s.scale as u64) != length as u64 || play == 0 || play > length as u64 || play < units / s.scale as u64 { return None; }
    // The edit bounds presentation time. Stream bitrate uses the full decode timeline.
    if edts.is_some() {
        let scaled = (play * s.scale as u64 + (movie_scale / 2) as u64) / movie_scale as u64;
        let shown = scaled.min(raw_ticks as u64);
        if shown == 0 || (s.codec == "pcm_s16le" && shown != s.duration?) { return None; }
        s.duration = Some(shown);
    }
    let sync = match stss {
        Some(b) => { let entries = table(b, 4)?; if be32(entries, 0)? != 1 { return None; } Some(entries) }
        None => None,
    };
    let (offsets, width) = match (stco, co64) { (Some(b), None) => (b, 4), (None, Some(b)) => (b, 8), _ => return None };
    let chunks = Chunks { offsets: table(offsets, width)?, width, runs: table(stsc?, 12)?, sizes: &sizes[12..], fixed,
        sync, chunk: 0, per_chunk: 0, samples: 0, bytes: 0, raw_ticks };
    Some((s, chunks, length))
}

pub fn probe(file: &File, count: bool) -> Option<Media> {
    let mut b = file.head.as_slice();
    let (typ, ftyp) = atom(&mut b)?;
    if typ != b"ftyp" || ftyp.len() < 12 || ftyp.len() % 4 != 0 || !matches!(&ftyp[..4], b"isom" | b"iso2" | b"iso4" | b"mp41" | b"mp42" | b"M4A " | b"qt  ") { return None; }
    let qt = ftyp.starts_with(b"qt  ");
    let mut tags = Tags::default();
    tags.add("major_brand", &ftyp[..4])?;
    tags.add("minor_version", be32(ftyp, 4)?.to_string().as_bytes())?;
    tags.add("compatible_brands", &ftyp[8..])?;
    let mut at = file.head.len() - b.len();
    let (mut moov, mut mdat) = (None, None);
    for _ in 0..16 {
        if at == file.size { break; }
        let mut header = [0; 8];
        file.read(at, &mut header)?;
        let mut n = be32(&header, 0)? as usize;
        let mut head = 8;
        if n == 1 {
            let mut long = [0; 8];
            file.read(at + 8, &mut long)?;
            n = be64(&long, 0)? as usize;
            head = 16;
        }
        if n < head || n > file.size - at { return None; }
        match &header[4..] {
            b"moov" if moov.is_none() => moov = Some((at + head, n - head)),
            b"mdat" if mdat.is_none() && n > head => mdat = Some((at + head, at + n)),
            b"wide" if n == 8 => (),
            b"free" | b"skip" => (),
            _ => return None,
        }
        at += n;
    }
    if at != file.size { return None; }
    let (at, length) = moov?;
    let meta = file.region(at, length)?;
    let mut b = &*meta;
    let (typ, mvhd) = atom(&mut b)?;
    if typ != b"mvhd" || mvhd.len() != 100 || be32(mvhd, 0)? != 0 || !identity(&mvhd[36..72]) { return None; }
    creation(&mut tags, be32(mvhd, 4)?)?;
    let scale = be32(mvhd, 12)?;
    if !(1000..=1_000_000_000).contains(&scale) { return None; }
    let next_id = be32(mvhd, 96)?;
    let (mut streams, mut chunks) = (Vec::new(), Vec::new());
    let (mut longest, mut duration, mut udta) = (0, 0, false);
    while !b.is_empty() {
        let (typ, data) = atom(&mut b)?;
        match typ {
            b"trak" if streams.len() < 8 => {
                let (s, table, len) = track(data, qt, scale)?;
                if s.id >= next_id || streams.iter().any(|v: &Stream| v.id == s.id) { return None; }
                longest = longest.max(len);
                duration = duration.max(micros(s.duration?, s.scale));
                streams.push(s);
                chunks.push(table);
            }
            b"udta" if !udta => { user_data(data, qt, &mut tags)?; udta = true; }
            _ => return None,
        }
    }
    if streams.is_empty() || longest != be32(mvhd, 16)? { return None; }
    let start_time = micros(streams[0].start?, streams[0].scale);
    if streams.len() > 1 && streams.iter().any(|s| s.start != Some(0)) { return None; }
    // Merge the tracks' sorted chunk lists. They must cover mdat exactly, with no aliases or gaps.
    let (start, end) = mdat?;
    if count && end - start > 256 << 20 { return None; }
    let inspect = if count { end } else { start + WINDOW };
    let mut payload = Payload { file, end, inspect, base: start, buf: Vec::new() };
    let mut at = start;
    while at < end {
        let i = chunks.iter().position(|c| c.next() == Some(at))?;
        at = chunks[i].advance(&mut streams[i], &mut payload, at)?;
    }
    for (s, table) in streams.iter_mut().zip(chunks) { table.finish(s)?; }
    Some(Media { name: "mov,mp4,m4a,3gp,3g2,mj2", long: "QuickTime / MOV", score: 100,
        start: Some(start_time), duration: Some(duration), streams, tags })
}
