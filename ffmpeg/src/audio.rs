use super::*;
use core::ops::Range;

mod wave;
mod flac;

#[derive(Clone,Copy,PartialEq)]
struct Pcm { bytes: usize, big: bool, float: bool, unsigned: bool }

const S16: Pcm = Pcm { bytes: 2, big: false, float: false, unsigned: false };
const U8: Pcm = Pcm { bytes: 1, unsigned: true, ..S16 };

pub fn pcm(s: &str) -> bool { Pcm::parse(s).is_some() }

impl Pcm {
    fn parse(s: &str) -> Option<Self> {
        let bytes = match s {
            "s8" => 1, "u8" => return Some(U8),
            "s16le" | "s16be" => 2,
            "s24le" | "s24be" => 3,
            "s32le" | "s32be" | "f32le" | "f32be" => 4,
            _ => return None,
        };
        Some(Self { bytes, big: s.ends_with("be"), float: s.starts_with('f'), unsigned: false })
    }
    // Integer samples are left-aligned, so changing depth only moves the byte boundary.
    fn unpack(self, b: &[u8]) -> i32 {
        let v = match self.bytes {
            1 => return ((b[0] ^ if self.unsigned { 128 } else { 0 }) as i32) << 24,
            2 => [0,0,b[0],b[1]],
            3 => [0,b[0],b[1],b[2]],
            _ => [b[0],b[1],b[2],b[3]],
        };
        if self.big { i32::from_be_bytes(v) << (32-8*self.bytes) } else { i32::from_le_bytes(v) }
    }

    fn pack(self, b: &mut [u8], x: i32) {
        if self.unsigned { b[0] = ((x >> 24) as u8) ^ 128; }
        else if self.big { b.copy_from_slice(&x.to_be_bytes()[..self.bytes]); }
        else { b.copy_from_slice(&x.to_le_bytes()[4-self.bytes..]); }
    }

    fn normalized(self, x: i32) -> f32 {
        if self.float { f32::from_bits(x as u32) } else { x as f32 * (1.0 / 2147483648.0) }
    }

    fn quantize(self, x: f32) -> i32 {
        if self.float { return x.to_bits() as i32; }
        if x >= 1.0 { return i32::MAX; }
        if x <= -1.0 { return i32::MIN; }
        let bits = if self.bytes <= 2 { self.bytes * 8 } else { 32 };
        let scale = 1u32 << (bits-1);
        // A double has unit spacing here. Adding the bias rounds ties to even.
        const BIAS: f64 = (3u64 << 51) as f64;
        let v = (f64::from(x) * f64::from(scale) + BIAS).to_bits() as i32;
        v.min((scale-1) as i32) << (32-bits)
    }
}

#[derive(Clone,Copy)]
struct Sound { fmt: Pcm, rate: usize, channels: usize }
impl Sound {
    fn step(self) -> usize { self.fmt.bytes * self.channels }
    fn ticks(self, us: usize) -> usize { (us * self.rate + 500_000) / 1_000_000 }
    fn valid(self) -> Option<()> {
        ((1..=2).contains(&self.channels) && (1000..=384000).contains(&self.rate)).then_some(())
    }
}

enum Data { File(Input,usize), Flac(flac::Stream), Silence }
struct Track { sound: Sound, data: Data, samples: usize, tags: bool }

impl Track {
    fn raw(input: Input, sound: Sound, at: usize, size: usize, tags: bool) -> Option<Self> {
        sound.valid()?;
        if size == 0 || !size.is_multiple_of(sound.step()) { return None; }
        Some(Self { sound, data: Data::File(input,at), samples: size / sound.step(), tags })
    }

    fn silence(name: &str) -> Option<Self> {
        let mut sound = Sound { fmt: U8, channels: 2, rate: 44100 };
        let mut duration = None;
        if name != "anullsrc" {
            for part in name.strip_prefix("anullsrc=")?.split(':') {
                let (k,v) = part.split_once('=')?;
                match k {
                    "cl" | "channel_layout" => sound.channels = match v { "mono" => 1, "stereo" => 2, _ => return None },
                    "sample_rate" | "r" => sound.rate = number(v)?,
                    "duration" | "d" => duration = Some(time(v)?),
                    _ => return None,
                }
            }
        }
        sound.valid()?;
        let samples = duration.map_or(usize::MAX, |t| sound.ticks(t));
        Some(Self { sound, data: Data::Silence, samples, tags: false })
    }

    fn open(f: &File) -> Option<Self> {
        if let Some(fmt) = Pcm::parse(f.format) {
            let input = Input::open(f.name)?;
            let size = input.size;
            let sound = Sound { fmt, rate: f.sample_rate.unwrap_or(44100), channels: f.channels.unwrap_or(1) };
            return Self::raw(input, sound, 0, size, false);
        }
        if f.sample_rate.is_some() || f.channels.is_some() { return None; }
        match f.format {
            "lavfi" if f.seek == 0 => Self::silence(f.name),
            "flac" => flac::open(Input::open(f.name)?),
            "" if matches!(f.extension(),"flac" | "FLAC") => flac::open(Input::open(f.name)?),
            "" | "wav" => wave::read(Input::open(f.name)?),
            _ => None,
        }
    }

    fn decode(&self, span: Range<usize>, mut emit: impl FnMut(&[u8]) -> Option<()>) -> Option<()> {
        if let Data::Flac(s) = &self.data { return s.decode(self.sound,self.samples,span,&mut |pcm,_| emit(pcm)); }
        let step = self.sound.step();
        let mut n = span.len();
        let mut at = span.start * step;
        let chunk = n.min((256 << 10) / step);
        let mut b = buffer(step * chunk)?;
        if matches!(self.data, Data::Silence) { b.fill(128); }
        while n != 0 {
            let count = n.min(chunk);
            let buf = &mut b[..count*step];
            if let Data::File(input,start) = &self.data { input.read(start+at,buf)?; }
            emit(buf)?;
            n -= count;
            at += buf.len();
        }
        if let Data::File(input,_) = &self.data { input.unchanged()?; }
        Some(())
    }
}

fn cut(span: &mut Range<usize>, start: usize, len: Option<usize>) -> Option<()> {
    span.start = span.start.checked_add(start)?.min(span.end);
    if let Some(n) = len {
        if n == 0 { return None; }
        span.end = span.end.min(span.start.checked_add(n)?);
    }
    Some(())
}

fn filters(job: &Job, src: Sound, span: &mut Range<usize>) -> Option<Option<f32>> {
    let mut volume = None;
    let mut trimmed = false;
    if !job.filter.is_empty() {
        for filter in job.filter.split(',') {
            if filter == "anull" { continue; }
            if filter == "asetpts=PTS-STARTPTS" { trimmed = false; continue; }
            if let Some(v) = filter.strip_prefix("volume=") {
                let (n,d) = options::decimal(v)?;
                if n > 64*d || volume.is_some() { return None; }
                volume = Some((n as f64/d as f64) as f32);
            } else {
                if trimmed { return None; }
                let (mut start, mut end, mut len) = (None,None,None);
                for opt in filter.strip_prefix("atrim=")?.split(':') {
                    let (k,v) = opt.split_once('=')?;
                    match k {
                        "start" if start.is_none() => start = Some(src.ticks(time(v)?)),
                        "start_sample" | "start_pts" if start.is_none() => start = Some(number(v)?),
                        "end" if end.is_none() => end = Some(src.ticks(time(v)?)),
                        "end_sample" | "end_pts" if end.is_none() => end = Some(number(v)?),
                        "duration" if len.is_none() => len = Some(src.ticks(time(v)?)),
                        _ => return None,
                    }
                }
                let first = start.unwrap_or(0);
                if let Some(last) = end {
                    if len.is_some() { return None; }
                    len = Some(last.checked_sub(first)?);
                }
                cut(span, first, len)?;
                trimmed = first != 0;
            }
        }
    }
    if trimmed && (job.out.seek != 0 || job.out.duration.is_some()) { return None; }
    Some(volume)
}

fn transcode(b: &[u8], src: Sound, dst: Sound, gain: Option<f32>, out: &mut [u8]) -> Option<()> {
    let (s,d) = (src.fmt,dst.fmt);
    let mix = src.channels != dst.channels;
    if mix && (d.float || src.channels == 1 && (s.bytes > 2 || d.bytes > 2 || gain.is_some())) { return None; }
    let stride = if mix { src.step() } else { s.bytes };
    let width = if mix { dst.step() } else { d.bytes };
    for (input,output) in b.chunks_exact(stride).zip(out.chunks_exact_mut(width)) {
        let l = s.unpack(input);
        let sample = if !mix && gain.is_none() && !s.float && !d.float { l }
        else if mix && gain.is_none() && s.bytes <= 2 && d.bytes <= 2 {
            let value = if src.channels == 2 {
                ((l >> 16) + (s.unpack(&input[s.bytes..]) >> 16) + 1) >> 1
            } else { ((l >> 16) * 23170 + 16384) >> 15 };
            value << 16
        } else {
            let mut x = s.normalized(l) * gain.unwrap_or(1.0);
            if mix { x = (x + s.normalized(s.unpack(&input[s.bytes..])) * gain.unwrap_or(1.0)) * 0.5; }
            if !x.is_finite() { return None; }
            d.quantize(x)
        };
        d.pack(&mut output[..d.bytes],sample);
        if width > d.bytes { output.copy_within(..d.bytes,d.bytes); }
    }
    Some(())
}

pub fn convert(job: &Job, sink: &mut Sink) -> Option<()> {
    let (f,o) = (&job.inputs[0], &job.out);
    let track = Track::open(f)?;
    let src = track.sound;
    let mut span = 0..track.samples;
    cut(&mut span,src.ticks(f.seek),f.duration.map(|t| src.ticks(t)))?;
    let gain = filters(job,src,&mut span)?;
    cut(&mut span,src.ticks(o.seek),o.duration.map(|t| src.ticks(t)))?;
    if span.is_empty() || span.len() > (1 << 30) / src.step() { return None; }
    if job.codec == "copy" {
        if !job.filter.is_empty() || f.seek != 0 || f.duration.is_some() || o.seek != 0 ||
            o.duration.is_some() || o.channels.is_some() || o.sample_rate.is_some() { return None; }
        if let Data::Flac(s) = &track.data {
            if !matches!(o.format,"null" | "crc") {
                if track.tags && !job.strip || !(o.format == "flac" || o.format.is_empty() && matches!(o.extension(),"flac" | "FLAC")) { return None; }
                s.header(o.bitexact,sink)?;
            }
            return s.decode(src,track.samples,span,&mut |_,packet| sink.write(packet));
        }
    }

    let wav = o.format == "wav" || o.format.is_empty() && matches!(o.extension(), "wav" | "WAV");
    let raw = Pcm::parse(o.format);
    if !wav && !matches!(o.format,"null" | "crc") && raw.is_none() { return None; }
    let fmt = match job.codec {
        "" => raw.unwrap_or(S16),
        "copy" if matches!(track.data, Data::File(..)) => src.fmt,
        name => Pcm::parse(name.strip_prefix("pcm_")?)?,
    };
    let dst = Sound { fmt, rate: o.sample_rate.unwrap_or(src.rate), channels: o.channels.unwrap_or(src.channels) };
    dst.valid()?;
    if dst.rate != src.rate || raw.is_some_and(|v| v != fmt) { return None; }
    let size = span.len() * dst.step();
    let file = matches!(sink.target, Target::New { .. });
    if wav {
        if track.tags && !job.strip { return None; }
        sink.write(&wave::header(dst,span.len(),file,o.bitexact)?)?;
    }
    let start = sink.size;
    if sink.checksum.is_none() && size > sink.max-start { return None; }
    let mut output = Vec::new();
    track.decode(span, |chunk| {
        if src.fmt == fmt && src.channels == dst.channels && gain.is_none() { return sink.write(chunk); }
        let len = chunk.len() / src.step() * dst.step();
        output.resize(len,0);
        transcode(chunk,src,dst,gain,&mut output)?;
        sink.write(&output)
    })?;
    if sink.size-start != size { return None; }
    if wav && file && size % 2 == 1 { sink.write(&[0])?; }
    Some(())
}
