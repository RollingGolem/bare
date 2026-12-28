use super::*;
use bare::crc;

#[derive(Clone,Copy,PartialEq)]
pub enum Use { Verify, Pixels, Packet }

impl Use {
    pub fn for_job(j: &Job) -> Self {
        if j.inputs.len() == 1 && j.complex.is_empty() && j.filter.is_empty() &&
            j.out.pix.is_empty() && j.out.size.is_empty() {
            if j.out.format == "null" && matches!(j.codec,"" | "copy" | "wrapped_avframe") { return Self::Verify; }
            if j.codec == "copy" { return Self::Packet; }
        }
        Self::Pixels
    }
}

pub struct Series {
    prefix: Word,
    suffix: Word,
    width: usize,
    first: usize,
    dir: fs::Fd,
    stamp: sys::Stat,
    mode: Use,
    bytes: usize,
}

impl Series {
    fn filename(&self, i: usize) -> String {
        format!("{}{:0width$}{}",self.prefix,self.first+i,self.suffix,width=self.width)
    }

    fn open(f: &File, rate: Rate, mode: Use) -> Option<(Self,usize)> {
        if f.format == "png_pipe" { return None; }
        let (prefix,rest) = f.name.split_once('%')?;
        let (pad,suffix) = rest.split_once('d')?;
        let width = match pad.as_bytes() { [] => 0, [b'0',b'1'..=b'9'] => number(pad)?, _ => return None };
        if suffix.contains('/') || !local(&format!("{prefix}0{suffix}")) { return None; }
        let dir = fs::open(fs::CWD,path::dir(f.name.as_bytes()),fs::DIRECTORY,0).ok()?;
        let stamp = dir.stat().ok()?;
        let mut seq = Self { prefix,suffix,width,first: usize::MAX,dir,stamp,mode,bytes: 0 };
        let leaf = cli::base(prefix.as_bytes());
        let start = f.start.unwrap_or(0);
        let (mut count,mut last) = (0,0);
        for (_,_,name) in sys::entries(&seq.dir.entries(2 << 20)?) {
            let Some(digits) = name.strip_suffix(&[0])?.strip_prefix(leaf).and_then(|s| s.strip_suffix(suffix.as_bytes())) else { continue };
            if digits.len() < width || digits.len() > width.max(1) && digits[0] == b'0' { continue; }
            let Some(n) = core::str::from_utf8(digits).ok().and_then(number) else { continue };
            if n < start { continue; }
            seq.first = seq.first.min(n);
            last = last.max(n);
            count += 1;
        }
        if count == 0 || count > 4096 || seq.first > start+4 || seq.first+count != last+1 { return None; }
        let range = rate.window(f,count)?;
        if range.is_empty() { return None; }
        seq.first += range.start;
        Some((seq,range.len()))
    }

    pub fn read(&mut self, i: usize, frame: &mut Vec<u8>) -> Option<(Layout,Aspect,bool)> {
        let name = self.filename(i);
        let p = image::Png::frame(name.as_bytes(),crc::Mode::new(false,true))?;
        self.bytes += p.file.size as usize;
        if self.bytes > 1 << 30 { return None; }
        let info = metadata(&p,self.mode)?;
        if self.mode == Use::Pixels { pixels(&p,info.0,[0,0,p.w,p.h],frame)?; }
        else { verify(&p,&name,self.mode,frame)?; }
        Some(info)
    }
    pub fn check(&self) -> Option<()> {
        let stamp = |s: sys::Stat| (s.mtime,s.mtimensec,s.ctime,s.ctimensec);
        (stamp(self.stamp) == stamp(self.dir.stat().ok()?)).then_some(())
    }
}

pub fn open(f: &File, mode: Use) -> Option<Source> {
    if !f.pix.is_empty() || !f.size.is_empty() { return None; }
    let rate = Rate::parse(f.fps)?;
    let mut frame = Vec::new();
    Some(if f.name.contains('%') {
        let (mut seq,count) = Series::open(f,rate,mode)?;
        let (layout,aspect,unusual) = seq.read(0,&mut frame)?;
        Source { layout,aspect,rate,count,unusual,frames: Frames::Series(Box::new(seq)),frame }
    } else {
        if f.start.is_some() || f.seek != 0 || f.duration.is_some() || !local(f.name) { return None; }
        let p = image::Png::frame(f.name.as_bytes(),crc::Mode::new(false,true))?;
        let (layout,aspect,unusual) = metadata(&p,mode)?;
        let frames = if mode == Use::Pixels { Frames::Png(Box::new(p)) } else {
            verify(&p,f.name,mode,&mut frame)?;
            Frames::Still
        };
        Source { layout,aspect,rate,count: 1,unusual,frames,frame }
    })
}

impl Source {
    pub fn unpack_png(&mut self, transform: Option<&mut Transform>) -> Option<()> {
        let Frames::Png(p) = &self.frames else { return Some(()) };
        let mut area = [0,0,p.w,p.h];
        if let Some(t) = transform {
            if let Some(rect) = t.rectangle() {
                area = rect;
                self.layout = t.dst;
                *t = Transform::new(t.dst);
            }
        }
        pixels(p,self.layout,area,&mut self.frame)?;
        self.frames = Frames::Still;
        Some(())
    }
}

fn metadata(p: &image::Png, mode: Use) -> Option<(Layout,Aspect,bool)> {
    use Pix::*;
    if p.bits < 8 && p.kind == 0 && p.alpha { return None; }
    let pix = match (p.gray(),p.alpha,p.bits == 16) {
        (true,false,false) => Gray, (true,true,false) => Ya,
        (false,false,false) => Rgb, (false,true,false) => Rgba,
        (true,false,true) => Gray16, (true,true,true) => Ya16,
        (false,false,true) => Rgb48, (false,true,true) => Rgba64,
    };
    let layout = Layout::new(p.w,p.h,pix)?;
    let mut aspect = UNKNOWN;
    if let Some(d) = p.phys {
        let x = u32::from_be_bytes(*d.first_chunk()?) as usize;
        let y = u32::from_be_bytes(*d[4..].first_chunk()?) as usize;
        if p.w*x < y || p.h*y < x { return None; }
        let (mut a,mut b) = (x,y);
        while b != 0 { (a,b) = (b,a%b); }
        if a == 0 { return None; }
        aspect.ratio = (x/a,y/a);
    }
    let unusual = mode != Use::Packet && (p.kind == 3 || p.kind == 0 && p.bits == 1);
    Some((layout,aspect,unusual))
}

fn verify(p: &image::Png, name: &str, mode: Use, frame: &mut Vec<u8>) -> Option<()> {
    let mut band = vec![[0;4];p.w];
    frame.clear();
    p.bands([0,0,p.w,p.h],&mut band,p.w,&mut |_| {})?;
    if mode == Use::Packet {
        let input = Input::open(name)?;
        let id = |s: sys::Stat| (fs::id(&s),s.size,s.ctime,s.ctimensec);
        if id(input.stat) != id(p.file) { return None; }
        frame.try_reserve_exact(input.size).ok()?;
        frame.resize(input.size,0);
        input.read(0,frame)?;
        input.unchanged()?;
    }
    Some(())
}

fn pixels(p: &image::Png, layout: Layout, area: [usize;4], frame: &mut Vec<u8>) -> Option<()> {
    use Pix::*;
    let pix = layout.pix;
    let mut band = vec![[0;4];layout.w];
    frame.try_reserve_exact(layout.len().saturating_sub(frame.len())).ok()?;
    frame.resize(layout.len(),0);
    let mut rows = frame.chunks_exact_mut(layout.plane(0).stride());
    p.bands(area,&mut band,layout.w,&mut |pixels| {
        let row = rows.next().unwrap();
        match pix {
            Gray => for (v,c) in row.iter_mut().zip(pixels) { *v = c[0] as u8; },
            Ya => for (v,c) in row.as_chunks_mut::<2>().0.iter_mut().zip(pixels) { *v = [c[0] as u8,c[3] as u8]; },
            Rgb => for (v,c) in row.as_chunks_mut::<3>().0.iter_mut().zip(pixels) { *v = [c[0] as u8,c[1] as u8,c[2] as u8]; },
            Rgba => for (v,c) in row.as_chunks_mut::<4>().0.iter_mut().zip(pixels) { *v = c.map(|s| s as u8); },
            _ => for (v,c) in row.chunks_exact_mut(pix.step()).zip(pixels) {
                for (i,d) in v.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    *d = c[if pix == Ya16 && i == 1 { 3 } else { i }].to_be_bytes();
                }
            }
        }
    })?;
    if rows.len() != 0 { return None; }
    Some(())
}
