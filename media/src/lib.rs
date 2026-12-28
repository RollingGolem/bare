//! ffprobe metadata from local, seekable files. Finish the whole query before writing.
#![forbid(unsafe_code)]
#![no_std]
#[macro_use]
extern crate alloc;
use bare::{cli, fs, prelude::*, rt, sys};

mod audio;
mod music;
mod mov;
mod output;
mod query;
mod still;
mod video;
mod webm;

fn be16(b: &[u8], at: usize) -> Option<u32> { Some(u16::from_be_bytes(*b.get(at..)?.first_chunk()?) as u32) }
fn be32(b: &[u8], at: usize) -> Option<u32> { Some(u32::from_be_bytes(*b.get(at..)?.first_chunk()?)) }
fn be64(b: &[u8], at: usize) -> Option<u64> { Some(u64::from_be_bytes(*b.get(at..)?.first_chunk()?)) }
fn le16(b: &[u8], at: usize) -> Option<u32> { Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?) as u32) }
fn le32(b: &[u8], at: usize) -> Option<u32> { Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?)) }
fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (v, tail) = b.split_at_checked(n)?;
    *b = tail;
    Some(v)
}

fn ratio(n: u32, d: u32) -> (u32, u32) {
    let (mut a, mut b) = (n, d);
    while b != 0 { (a, b) = (b, a % b); }
    let gcd = a.max(1);
    (n / gcd, d / gcd)
}

fn micros(ticks: u64, scale: u32) -> u64 {
    (ticks * 1_000_000 + (scale / 2) as u64) / scale as u64
}

#[derive(Default)]
struct Tags(Vec<(&'static str, String)>);
impl Tags {
    fn add(&mut self, key: &'static str, data: &[u8]) -> Option<()> {
        if data.is_empty() || data.len() > 2048 || self.0.len() == 32 || self.0.iter().any(|(k, _)| *k == key) { return None; }
        let value = core::str::from_utf8(data).ok()?;
        if value.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) { return None; }
        self.0.push((key, value.to_owned()));
        Some(())
    }
}

#[derive(Default)]
struct Stream {
    codec: &'static str,
    long: &'static str,
    profile: &'static str,
    tag: [u8; 4],
    mime: String,
    id: u32,
    default: bool,
    tags: Tags,
    width: u32,
    height: u32,
    aspect: (u32, u32),
    pix: &'static str,
    b_frames: u32,
    refs: u32,
    level: Option<i32>,
    range: &'static str,
    space: &'static str,
    transfer: &'static str,
    primaries: &'static str,
    chroma: &'static str,
    order: &'static str,
    sample_fmt: &'static str,
    sample_rate: u32,
    channels: u32,
    layout: &'static str,
    bits: u32,
    padding: u32,
    raw_bits: u32,
    rate: (u32, u32),
    real_rate: Option<(u32, u32)>,
    scale: u32,
    start: Option<u64>,
    duration: Option<u64>,
    bitrate: u64,
    frames: u64,
    packets: Option<u64>,
    decoded: Option<u64>,
    extra: usize,
}

struct Media {
    name: &'static str,
    long: &'static str,
    score: u32,
    start: Option<u64>,
    duration: Option<u64>,
    streams: Vec<Stream>,
    tags: Tags,
}
impl Media {
    fn single(name: &'static str, long: &'static str, score: u32, s: Stream, tags: Tags) -> Self {
        let start = s.start.map(|t| micros(t, s.scale));
        let duration = s.duration.map(|t| micros(t, s.scale));
        Self { name, long, score, start, duration, streams: vec![s], tags }
    }
}

struct File {
    fd: fs::Fd,
    size: usize,
    head: Vec<u8>,
}

impl File {
    fn read(&self, at: usize, buf: &mut [u8]) -> Option<()> {
        let end = at.checked_add(buf.len())?;
        if end > self.size { return None; }
        if let Some(data) = self.head.get(at..end) { buf.copy_from_slice(data); }
        else { fs::pread(self.fd.0, at, buf).ok()?; }
        Some(())
    }
    fn region(&self, at: usize, n: usize) -> Option<alloc::borrow::Cow<'_, [u8]>> {
        use alloc::borrow::Cow;
        if n > 8 << 20 || at.checked_add(n)? > self.size { return None; }
        if let Some(data) = self.head.get(at..at + n) { return Some(Cow::Borrowed(data)); }
        let mut data = vec![0; n];
        self.read(at, &mut data)?;
        Some(Cow::Owned(data))
    }
    fn probe(&self, q: &query::Query) -> Option<Media> {
        let b = &self.head;
        match b.get(..4)? {
            b"RIFF" if b.get(8..12)? == b"WAVE" => audio::wav(b, self.size),
            b"OggS" => music::ogg(&self.region(0, self.size)?),
            b"fLaC" => music::flac(&self.region(0, self.size)?),
            b"ID3\x04" => music::mp3(&self.region(0, self.size)?),
            b"RIFF" if b.get(8..12)? == b"WEBP" => still::webp(&self.region(0, self.size)?),
            b"\x89PNG" => still::png(&self.region(0, self.size)?),
            b"GIF8" => still::gif(&self.region(0, self.size)?, q.stream.has(query::Field::r_frame_rate)),
            [b'B', b'M', ..] => still::bmp(b, self.size),
            [0xff, 0xd8, 0xff, ..] => still::jpeg(&self.region(0, self.size)?, q.path),
            b"\x1a\x45\xdf\xa3" => webm::probe(&self.region(0, self.size)?),
            _ if b.get(4..8)? == b"ftyp" => mov::probe(self, q.count_frames || q.count_packets),
            _ => None,
        }
    }
}

fn query(args: &[&'static [u8]]) -> Option<String> {
    if rt::getenv(b"FFREPORT").is_some() { return None; }
    let q = query::Query::parse(args)?;
    let fd = fs::regular(fs::CWD, q.path.as_bytes(), false).ok()?;
    let st = fd.stat().ok()?;
    if fd.0 < 3 || fs::kind(&st) != sys::S_IFREG || !(16..=1 << 40).contains(&st.size) { return None; }
    let size = st.size as usize;
    let mut head = vec![0; size.min(8192)];
    fs::pread(fd.0, 0, &mut head).ok()?;
    let file = File { fd, size, head };
    let media = file.probe(&q)?;
    let stamp = |s: sys::Stat| (s.size, s.mtime, s.mtimensec, s.ctime, s.ctimensec);
    if stamp(st) != stamp(file.fd.stat().ok()?) { return None; }
    output::render(&q, &media, size)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Some(out) = query(args) else { cli::original(args) };
    let _ = sys::write_all(1, out.as_bytes());
    0
}
