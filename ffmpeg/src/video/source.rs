use super::*;
pub mod png;
mod lavfi;

#[derive(Clone,Copy,PartialEq)]
pub struct Aspect {
    pub ratio: (usize,usize),
    pub mpeg: bool,
    pub range: Word,
}
const UNKNOWN: Aspect = Aspect { ratio: (0,0), mpeg: false, range: "" };

enum Frames {
    Raw { input: Input, first: usize, marker: bool },
    Series(Box<png::Series>),
    Png(Box<image::Png>),
    Pattern(usize),
    Still,
}

pub struct Source {
    pub layout: Layout,
    pub aspect: Aspect,
    pub rate: Rate,
    pub count: usize,
    pub unusual: bool,
    frames: Frames,
    frame: Vec<u8>,
}

impl Source {
    pub fn open(f: &File, mode: png::Use) -> Option<Self> {
        if matches!(f.format, "" | "png_pipe" | "image2") && matches!(f.extension(),"png" | "PNG") {
            return png::open(f,mode);
        }
        if f.start.is_some() { return None; }
        if f.format == "rawvideo" {
            let (w,h) = filter::size(f.size)?;
            let pix = if f.pix.is_empty() { Pix::Y420 } else { Pix::parse(f.pix)? };
            return Self::raw(f, Input::open(f.name)?, 0, false, Layout::new(w,h,pix)?, Rate::parse(f.fps)?, UNKNOWN);
        }
        if !f.pix.is_empty() || !f.size.is_empty() { return None; }
        if f.format == "lavfi" && f.fps.is_empty() && f.seek == 0 { return lavfi::open(f); }
        if f.format == "yuv4mpegpipe" || f.format.is_empty() && f.extension() == "y4m" { return y4m(f); }
        if f.seek != 0 || f.duration.is_some() { return None; }
        let rate = Rate::parse(f.fps)?;
        match (f.format, f.extension()) {
            ("" | "image2","ppm" | "pgm") => netpbm(f,rate),
            ("" | "image2" | "bmp_pipe","bmp") => bmp(f,rate),
            _ => None,
        }
    }

    fn raw(f: &File, input: Input, offset: usize, marker: bool, layout: Layout, rate: Rate, aspect: Aspect) -> Option<Self> {
        let step = layout.len() + if marker { 6 } else { 0 };
        let size = input.size.checked_sub(offset)?;
        if size%step != 0 || size == 0 { return None; }
        let range = rate.window(f,size/step)?;
        let frames = Frames::Raw { input, first: offset + range.start*step, marker };
        Some(Self { layout,aspect,rate,count: range.len(), unusual: false, frames, frame: buffer(step)? })
    }

    fn still(layout: Layout, rate: Rate, frame: Vec<u8>) -> Self {
        Self { layout, rate, count: 1, frame, aspect: UNKNOWN, frames: Frames::Still, unusual: false }
    }

    pub fn framed(&self) -> bool { matches!(self.frames, Frames::Series(_) | Frames::Raw { marker: true,.. }) }

    pub fn read(&mut self, i: usize) -> Option<&[u8]> {
        if i >= self.count { return None; }
        match &mut self.frames {
            Frames::Raw { input,first,marker } => {
                input.read(*first+i*self.frame.len(), &mut self.frame)?;
                if *marker { return self.frame.strip_prefix(b"FRAME\n"); }
            }
            Frames::Series(seq) if i > 0 => {
                if seq.read(i,&mut self.frame)? != (self.layout,self.aspect,self.unusual) { return None; }
            }
            Frames::Pattern(units) => lavfi::draw(self.layout,self.rate,i,*units,&mut self.frame)?,
            Frames::Png(_) => return None,
            _ => {}
        }
        Some(&self.frame)
    }

    pub fn check(&self) -> Option<()> {
        match &self.frames {
            Frames::Raw { input,.. } => input.unchanged(),
            Frames::Series(seq) => seq.check(),
            _ => Some(()),
        }
    }
}

fn y4m(f: &File) -> Option<Source> {
    if !f.fps.is_empty() { return None; }
    let input = Input::open(f.name)?;
    let b = input.bytes(256)?;
    let end = rt::memchr(&b,b'\n')?;
    if b.get(end+1..end+7)? != b"FRAME\n" { return None; }
    let line = core::str::from_utf8(&b[..end]).ok()?.strip_prefix("YUV4MPEG2 ")?;
    let (mut w,mut h,mut rate,mut pix) = (None,None,None,None);
    let mut aspect = UNKNOWN;
    let (mut progressive,mut sar,mut css) = (false,false,None);
    for part in line.split(' ') {
        match part.as_bytes().first()? {
            b'W' if w.is_none() => w = Some(number(&part[1..])?),
            b'H' if h.is_none() => h = Some(number(&part[1..])?),
            b'F' if rate.is_none() && part.contains(':') => rate = Some(Rate::parse(&part[1..].replace(':',"/"))?),
            b'I' if part == "Ip" && !progressive => progressive = true,
            b'A' if !sar => {
                sar = true;
                let (x,y) = part[1..].split_once(':')?;
                aspect.ratio = (number(x)?,number(y)?);
                if !matches!(aspect.ratio,(0,0) | (1,1)) { return None; }
            }
            b'C' if pix.is_none() => pix = Some(match part {
                "C420" | "C420jpeg" => Pix::Y420,
                "C420mpeg2" => { aspect.mpeg = true; Pix::Y420 }
                "C422" => Pix::Y422, "C444" => Pix::Y444, "Cmono" => Pix::Gray,
                _ => return None,
            }),
            b'X' => match part {
                "XYSCSS=420JPEG" | "XYSCSS=420MPEG2" | "XYSCSS=422" | "XYSCSS=444" if css.is_none() => css = Some(part),
                "XCOLORRANGE=LIMITED" if aspect.range.is_empty() => aspect.range = "LIMITED",
                "XCOLORRANGE=FULL" if aspect.range.is_empty() => aspect.range = "FULL",
                _ => return None,
            },
            _ => return None,
        }
    }
    if !progressive || !matches!((css,pix,aspect.mpeg),
        (None,_,_) | (Some("XYSCSS=420JPEG"),Some(Pix::Y420),false) | (Some("XYSCSS=420MPEG2"),Some(Pix::Y420),true) |
        (Some("XYSCSS=422"),Some(Pix::Y422),_) | (Some("XYSCSS=444"),Some(Pix::Y444),_)) { return None; }
    Source::raw(f,input,end+1,true,Layout::new(w?,h?,pix.unwrap_or(Pix::Y420))?,rate?,aspect)
}

fn netpbm(f: &File,rate: Rate) -> Option<Source> {
    let input = Input::open(f.name)?;
    let b = input.bytes(256)?;
    let pix = match (b.get(..2)?,f.extension()) {
        (b"P6","ppm") => Pix::Rgb, (b"P5","pgm") => Pix::Gray, _ => return None,
    };
    let mut p = 2;
    let mut value = || {
        if !b.get(p)?.is_ascii_whitespace() { return None; }
        while b.get(p)?.is_ascii_whitespace() { p += 1; }
        let start = p;
        while b.get(p)?.is_ascii_digit() { p += 1; }
        number(core::str::from_utf8(&b[start..p]).ok()?)
    };
    let layout = Layout::new(value()?,value()?,pix)?;
    if value()? != 255 || !b.get(p)?.is_ascii_whitespace() || p+1+layout.len() != input.size { return None; }
    Source::raw(f,input,p+1,false,layout,rate,UNKNOWN)
}

fn bmp(f: &File,rate: Rate) -> Option<Source> {
    let input = Input::open(f.name)?;
    let b = input.bytes(54)?;
    if b.len() != 54 || &b[..2] != b"BM" { return None; }
    let u = |i: usize| u32::from_le_bytes(b[i..i+4].try_into().unwrap()) as usize;
    if u(2) != input.size || u(6) != 0 || u(10) != 54 || u(14) != 40 || b[26..28] != [1,0] ||
        u(30) != 0 || u(46) != 0 { return None; }
    let pix = match &b[28..30] { [24,0] => Pix::Bgr, [32,0] => Pix::Bgra, _ => return None };
    let layout = Layout::new(u(18),u(22),pix)?;
    let row = layout.plane(0).stride();
    let step = (row+3)&!3;
    if input.size != 54+layout.h*step || u(34) != 0 && u(34) != layout.h*step { return None; }
    let mut pixels = buffer(layout.len())?;
    for (j,dst) in pixels.chunks_exact_mut(row).rev().enumerate() { input.read(54+j*step,dst)?; }
    input.unchanged()?;
    if pix == Pix::Bgra && pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0) { return None; }
    Some(Source::still(layout,rate,pixels))
}
