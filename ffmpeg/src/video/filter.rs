use super::*;

const LIMIT: usize = 262144;

#[derive(Clone,Copy,PartialEq)]
pub struct Rate(pub usize, pub usize);
impl Rate {
    pub fn parse(s: &str) -> Option<Self> {
        let (n,d) = match s {
            "" | "pal" => (25,1), "ntsc" => (30000,1001), "film" => (24,1), "ntsc-film" => (24000,1001),
            _ => if let Some((a,b)) = s.split_once('/') { (number(a)?,number(b)?) } else { options::decimal(s)? },
        };
        if n == 0 || n > 1_000_000 || d > 100_000 || n > 600*d { return None; }
        let (mut x,mut y) = (n,d);
        while y > 0 { (x,y) = (y,x%y); }
        Some(Self(n/x,d/x))
    }
    pub fn ticks(self, us: usize) -> usize { (us*self.0 + 500_000*self.1)/(1_000_000*self.1) }
    pub fn window(self, f: &File, n: usize) -> Option<core::ops::Range<usize>> {
        let start = self.ticks(f.seek).min(n);
        let end = match f.duration {
            None => n,
            Some(t) => {
                let len = self.ticks(t);
                if len == 0 { return None; }
                n.min(start+len)
            }
        };
        Some(start..end)
    }
}

pub fn size(geo: &str) -> Option<(usize,usize)> {
    Some(match geo {
        "hd720" => (1280,720), "hd1080" => (1920,1080), "vga" => (640,480), "qvga" => (320,240),
        "qcif" => (176,144), "cif" => (352,288), "ntsc" => (720,480), "pal" => (720,576),
        "uhd2160" => (3840,2160), "4k" => (4096,2160),
        _ => { let (w,h) = geo.split_once('x')?; (number(w)?,number(h)?) }
    })
}

pub struct Plan {
    pub frames: Vec<Frame>,
    pub rate: Rate,
    pub pixels: Transform,
    end: usize,
}

// Selection drops frames but preserves timestamps and the stream's end time.
#[derive(Clone,Copy)]
pub struct Frame { pub index: usize, pub pts: usize }

impl Plan {
    pub fn new(src: Layout, rate: Rate, n: usize) -> Option<Self> {
        if n > LIMIT { return None; }
        let frames = (0..n).map(|index| Frame { index, pts: index }).collect();
        Some(Self { frames, rate, pixels: Transform::new(src), end: n })
    }

    fn fps(&mut self, arg: &str) -> Option<()> {
        let dst = match arg.strip_prefix("fps=").unwrap_or(arg) {
            "" | "ntsc-film" => return None,
            "ntsc_film" => Rate(24000,1001),
            "source_fps" => self.rate,
            s => Rate::parse(s)?,
        };
        let (a,b) = (self.rate.1*dst.0, self.rate.0*dst.1);
        let timestamp = |n: usize| (n*a+b/2)/b;
        self.end = timestamp(self.end);
        if self.end > LIMIT { return None; }
        let mut frames = Vec::with_capacity(self.end);
        for (i,&Frame { index,pts }) in self.frames.iter().enumerate() {
            let end = self.frames.get(i+1).map_or(self.end,|next| timestamp(next.pts));
            frames.extend((timestamp(pts)..end).map(|pts| Frame { index,pts }));
        }
        self.frames = frames;
        self.rate = dst;
        Some(())
    }

    fn select(&mut self, arg: &str) -> Option<()> {
        let s = arg.strip_prefix("expr=").unwrap_or(arg);
        let s = s.strip_prefix('\'').map_or(Some(s), |rest| rest.strip_suffix('\''))?.replace("\\,",",");
        let mut tests = Vec::new();
        for part in s.split('+') {
            if tests.len() == 32 { return None; }
            let (lo,hi,step) = if let Some(n) = part.strip_prefix("not(mod(n,") {
                (0,usize::MAX,number(n.strip_suffix("))")?)?)
            } else if let Some(args) = part.strip_prefix("between(n,") {
                let (a,b) = args.strip_suffix(')')?.split_once(',')?;
                (number(a)?,number(b)?,1)
            } else if let Some(args) = part.strip_prefix("eq(mod(n,") {
                let (k,r) = args.strip_suffix(')')?.split_once("),")?;
                let (k,r) = (number(k)?,number(r)?);
                if r >= k { return None; }
                (r,usize::MAX,k)
            } else if part == "0" { (1,0,1) }
            else if part == "1" { (0,usize::MAX,1) }
            else {
                let (op,n) = part.strip_suffix(')')?.split_once("(n,")?;
                let v = number(n)?;
                match op {
                    "eq" => (v,v,1), "gte" => (v,usize::MAX,1), "gt" => (v+1,usize::MAX,1),
                    "lte" => (0,v,1), "lt" => (0,v.checked_sub(1)?,1), _ => return None,
                }
            };
            if step == 0 { return None; }
            tests.push((lo,hi,step));
        }
        let mut n = 0;
        self.frames.retain(|_| {
            let yes = tests.iter().any(|&(a,b,k)| n >= a && n <= b && (n-a)%k == 0);
            n += 1;
            yes
        });
        Some(())
    }

    fn geometry(&mut self, filter: &str, args: &str) -> Option<()> {
        let p = &mut self.pixels;
        let Layout { w,h,pix } = p.dst;
        if args.split(':').skip_while(|s| !s.contains('=')).any(|s| !s.contains('=')) { return None; }
        let mut words = args.split(':');
        let a = words.next()?;
        let b = words.next()?;
        let a = a.strip_prefix("w=").unwrap_or(a);
        let b = b.strip_prefix("h=").unwrap_or(b);
        let dim = |s: &str| match s {
            "iw" | "in_w" => Some(w), "ih" | "in_h" => Some(h),
            "iw/2" if w%2 == 0 => Some(w/2), "ih/2" if h%2 == 0 => Some(h/2),
            "iw*2" => Some(2*w), "ih*2" => Some(2*h),
            _ => number(s),
        };
        if filter == "crop" {
            let (sx,sy) = pix.sub();
            let (cw,ch) = (dim(a)?/sx*sx,dim(b)?/sy*sy);
            let mid = |delta: usize| delta/2 + usize::from(delta%4 == 3);
            let x = match words.next().map(|s| s.strip_prefix("x=").unwrap_or(s)) {
                None | Some("(iw-ow)/2") => mid(w.checked_sub(cw)?), Some(s) => number(s)?,
            };
            let y = match words.next().map(|s| s.strip_prefix("y=").unwrap_or(s)) {
                None | Some("(ih-oh)/2") => mid(h.checked_sub(ch)?), Some(s) => number(s)?,
            };
            p.crop(x,y,cw,ch)?;
        } else {
            let factor = |s: &str| match s { "-1" => 1, "-2" => 2, _ => 0 };
            let (fx,fy) = (factor(a),factor(b));
            let x = if a == "0" || fx != 0 { w } else { dim(a)? };
            let y = if b == "0" || fy != 0 { h } else { dim(b)? };
            let nw = if fx != 0 && fy == 0 { ((y*w + h*fx/2)/(h*fx))*fx } else { x };
            let nh = if fy != 0 && fx == 0 { ((x*h + w*fy/2)/(w*fy))*fy } else { y };
            let point = match words.next() {
                None | Some("flags=bicubic") => false,
                Some("flags=neighbor" | "scaler=point" | "scaler=neighbor") => true,
                _ => return None,
            };
            p.scale(nw,nh,point)?;
        }
        words.next().is_none().then_some(())
    }

    pub fn filters(&mut self, mut text: &str) -> Option<()> {
        let mut count = 0;
        while !text.is_empty() {
            count += 1;
            if count > 24 || text.ends_with(',') { return None; }
            let mut quote = false;
            let mut end = text.len();
            for (i,c) in text.bytes().enumerate() {
                match c {
                    b'\'' => quote = !quote,
                    b',' if !quote && text.as_bytes().get(i.wrapping_sub(1)) != Some(&b'\\') => { end = i; break; }
                    _ => {}
                }
            }
            if quote { return None; }
            let filter = &text[..end];
            text = text.get(end+1..).unwrap_or("");
            if !self.pixels.cubic.is_empty() && !matches!(filter.split('=').next()?, "null" | "fps" | "select" | "setpts" | "format") { return None; }
            match filter {
                "null" | "select" => {}
                "setpts=PTS-STARTPTS" => if let Some(&first) = self.frames.first() {
                    for frame in &mut self.frames { frame.pts -= first.pts; }
                    self.end -= first.pts;
                },
                "setpts=N/FRAME_RATE/TB" => {
                    let rate = self.rate.0 as f64 / self.rate.1 as f64;
                    let tb = self.rate.1 as f64 / self.rate.0 as f64;
                    if (0..=self.frames.len()).any(|n| (n as f64 / rate / tb) as usize != n) { return None; }
                    for (pts,frame) in self.frames.iter_mut().enumerate() { frame.pts = pts; }
                    self.end = self.frames.len();
                }
                "hflip" => self.pixels.flip(true),
                "vflip" => self.pixels.flip(false),
                "transpose=1" | "transpose=clock" => self.pixels.transpose(true)?,
                "transpose=2" | "transpose=cclock" => self.pixels.transpose(false)?,
                "extractplanes=y" => self.pixels.luma()?,
                "fps" => self.fps("25")?,
                _ => {
                    let (key,arg) = filter.split_once('=')?;
                    if arg.is_empty() { return None; }
                    match key {
                        "select" => self.select(arg)?,
                        "fps" => self.fps(arg)?,
                        "scale" | "crop" => self.geometry(key,arg)?,
                        "format" if text.is_empty() => self.pixels.format(Pix::parse(arg.strip_prefix("pix_fmts=").unwrap_or(arg))?)?,
                        _ => return None,
                    }
                }
            }
        }
        Some(())
    }

    pub fn finish(&mut self, j: &Job) -> Option<()> {
        let f = &j.out;
        let sparse = self.frames.windows(2).any(|p| p[0].pts+1 != p[1].pts);
        if !f.fps.is_empty() && (j.pass || sparse || j.codec == "copy" || Rate::parse(f.fps)? != self.rate) { return None; }
        if f.duration.is_some() && (sparse || self.frames.first().is_some_and(|v| v.pts != 0) ||
            (f.seek*self.rate.0) % (1_000_000*self.rate.1) == 500_000*self.rate.1) { return None; }
        if sparse && !j.pass && !matches!(f.format,"null" | "framecrc") && !matches!(j.frames, Some(0 | 1)) { return None; }
        let range = self.rate.window(f,self.end)?;
        if range.end < self.end { self.frames.truncate(self.frames.partition_point(|f| f.pts < range.end)); }
        if range.start != 0 {
            let skip = self.frames.partition_point(|f| f.pts < range.start);
            self.frames.drain(..skip);
            for frame in &mut self.frames { frame.pts -= range.start; }
        }
        if let Some(n) = j.frames { self.frames.truncate(n); }
        if !f.size.is_empty() {
            let (w,h) = size(f.size)?;
            self.pixels.scale(w,h,false)?;
        }
        if !f.pix.is_empty() { self.pixels.format(Pix::parse(f.pix)?)?; }
        Some(())
    }
}
