use super::*;

const GUID: &[u8] = b"\0\0\x10\0\x80\0\0\xaa\0\x38\x9bq";

fn short(b: &[u8],at: usize) -> usize { u16::from_le_bytes([b[at],b[at+1]]) as usize }
fn long(b: &[u8],at: usize) -> usize { u32::from_le_bytes(b[at..at+4].try_into().unwrap()) as usize }

fn format(d: &[u8]) -> Option<Sound> {
    if !matches!(d.len(), 16 | 18 | 40) { return None; }
    let (channels,rate,bits) = (short(d,2),long(d,4),short(d,14));
    let mut tag = short(d,0);
    if tag == 0xfffe {
        if d.len() != 40 || short(d,16) != 22 || short(d,18) != bits || &d[28..] != GUID ||
            long(d,20) != if channels == 1 { 4 } else { 3 } { return None; }
        tag = long(d,24);
    } else if d.len() == 40 || d.len() == 18 && short(d,16) != 0 { return None; }
    let fmt = match (tag,bits) {
        (1,8) => U8,
        (1,16 | 24 | 32) => Pcm { bytes: bits/8, ..S16 },
        (3,32) => Pcm { bytes: 4, float: true, ..S16 },
        _ => return None,
    };
    let s = Sound { fmt, channels, rate };
    s.valid()?;
    (short(d,12) == s.step() && long(d,8) == s.step()*rate).then_some(s)
}

fn info(mut d: &[u8]) -> Option<bool> {
    d = d.strip_prefix(b"INFO")?;
    let mut tags = false;
    while !d.is_empty() {
        let head = d.get(..8)?;
        let n = long(head,4);
        let text = d.get(8..8+n)?.strip_suffix(&[0])?;
        if !text.iter().all(|b| b.is_ascii_graphic() || *b == b' ') { return None; }
        tags |= &head[..4] != b"ISFT";
        d = d.get(8+n+(n&1)..)?;
    }
    Some(tags)
}

pub fn read(input: Input) -> Option<Track> {
    let b = input.bytes(64 << 10)?;
    if b.get(..4)? != b"RIFF" || b.get(8..16)? != b"WAVEfmt " || long(&b,4)+8 != input.size { return None; }
    let mut at = 20+long(b.get(..20)?,16);
    let sound = format(b.get(20..at)?)?;
    let (mut tags,mut fact,mut seen) = (false,None,false);
    loop {
        let head = b.get(at..at+8)?;
        let n = long(head,4);
        at += 8;
        if &head[..4] == b"data" {
            if at+n != input.size && at+n+(n&1) != input.size ||
                fact.is_some_and(|m| m != n/sound.step()) { return None; }
            return Track::raw(input,sound,at,n,tags);
        }
        let d = b.get(at..at+n)?;
        match &head[..4] {
            b"LIST" if !seen => { tags = info(d)?; seen = true; }
            b"fact" if n == 4 && fact.is_none() => fact = Some(long(d,0)),
            b"JUNK" => {}
            _ => return None,
        }
        at += n+(n&1);
    }
}

pub fn header(s: Sound, samples: usize, seekable: bool, bitexact: bool) -> Option<Vec<u8>> {
    let f = s.fmt;
    if f.big || f.bytes == 1 && !f.unsigned { return None; }
    let extended = s.rate > 48000 || !f.float && f.bytes > 2;
    let tag = if f.float { 3u16 } else { 1 };
    let len = if extended { 40u32 } else if f.float { 18 } else { 16 };
    let bits = f.bytes as u16 * 8;
    let mut b = b"RIFF\xff\xff\xff\xffWAVEfmt ".to_vec();
    b.extend(len.to_le_bytes());
    b.extend(if extended { 0xfffe } else { tag }.to_le_bytes());
    b.extend((s.channels as u16).to_le_bytes());
    b.extend((s.rate as u32).to_le_bytes());
    b.extend(((s.rate * s.step()) as u32).to_le_bytes());
    b.extend((s.step() as u16).to_le_bytes());
    b.extend(bits.to_le_bytes());
    if extended {
        b.extend([22,0]);
        b.extend(bits.to_le_bytes());
        b.extend([if s.channels == 1 { 4 } else { 3 },0,0,0]);
        b.extend((tag as u32).to_le_bytes());
        b.extend(GUID);
    } else if f.float { b.extend([0,0]); }
    if f.float && seekable {
        b.extend(b"fact\x04\0\0\0");
        b.extend((samples as u32).to_le_bytes());
    }
    if !bitexact {
        b.extend(b"LIST\x1a\0\0\0INFOISFT\x0d\0\0\0");
        b.extend(ENCODER);
        b.extend([0,0]);
    }
    let n = samples*s.step();
    if seekable {
        let riff = (b.len()+n+(n&1)) as u32;
        b[4..8].copy_from_slice(&riff.to_le_bytes());
    }
    b.extend(b"data");
    b.extend(if seekable { n as u32 } else { u32::MAX }.to_le_bytes());
    Some(b)
}
