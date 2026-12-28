use super::*;
mod bicubic;

#[derive(Clone,Copy,PartialEq,Eq)]
pub enum Pix {
    Gray, Ya, Rgb, Bgr, Rgba, Bgra, Gray16, Ya16, Rgb48, Rgba64,
    Y420, Y422, Y444, Nv12, Nv21,
}

impl Pix {
    pub fn parse(s: &str) -> Option<Self> {
        use Pix::*;
        Some(match s {
            "gray" | "gray8" => Gray, "ya8" => Ya,
            "rgb24" => Rgb, "bgr24" => Bgr, "rgba" => Rgba, "bgra" => Bgra,
            "gray16be" => Gray16, "ya16be" => Ya16, "rgb48be" => Rgb48, "rgba64be" => Rgba64,
            "yuv420p" => Y420, "yuv422p" => Y422, "yuv444p" => Y444, "nv12" => Nv12, "nv21" => Nv21,
            _ => return None,
        })
    }
    pub fn planes(self) -> usize {
        match self { Self::Y420 | Self::Y422 | Self::Y444 => 3, Self::Nv12 | Self::Nv21 => 2, _ => 1 }
    }
    pub fn step(self) -> usize {
        use Pix::*;
        match self { Ya | Gray16 => 2, Rgb | Bgr => 3, Rgba | Bgra | Ya16 => 4, Rgb48 => 6, Rgba64 => 8, _ => 1 }
    }
    pub fn sub(self) -> (usize,usize) {
        use Pix::*;
        match self { Y420 | Nv12 | Nv21 => (2,2), Y422 => (2,1), _ => (1,1) }
    }
    pub fn packed8(self) -> bool {
        matches!(self, Self::Gray | Self::Ya | Self::Rgb | Self::Bgr | Self::Rgba | Self::Bgra)
    }
}

#[derive(Clone,Copy,PartialEq)]
pub struct Layout { pub w: usize, pub h: usize, pub pix: Pix }

#[derive(Clone,Copy)]
pub struct Plane { pub start: usize, pub w: usize, pub h: usize, pub step: usize }
impl Plane {
    pub fn stride(self) -> usize { self.w * self.step }
    pub fn end(self) -> usize { self.start + self.stride() * self.h }
}

impl Layout {
    pub fn new(w: usize, h: usize, pix: Pix) -> Option<Self> {
        let (x,y) = pix.sub();
        if !(1..=32768).contains(&w) || !(1..=32768).contains(&h) || w*h > 16 << 20 || !w.is_multiple_of(x) || !h.is_multiple_of(y) { return None; }
        let layout = Self { w,h,pix };
        (layout.len() <= 64 << 20).then_some(layout)
    }
    pub fn plane(self, i: usize) -> Plane {
        let Self { w,h,pix } = self;
        if i == 0 { return Plane { start: 0, w,h,step: pix.step() }; }
        let (x,y) = pix.sub();
        Plane { start: w*h + (i-1)*(w/x)*(h/y), w: w/x, h: h/y, step: if pix.planes() == 2 { 2 } else { 1 } }
    }
    pub fn len(self) -> usize { self.plane(self.pix.planes()-1).end() }
}

fn coords(n: usize, step: usize) -> Vec<usize> { (0..n).map(|i| i*step).collect() }

struct Map { start: usize, x: Vec<usize>, y: Vec<usize> }

fn linear(axis: &[usize], step: usize) -> bool {
    axis.iter().enumerate().all(|(i,&v)| v == axis[0]+i*step)
}

// Fold crops, flips, transposes and point resampling into one gather per output pixel.
pub struct Transform {
    pub src: Layout,
    pub dst: Layout,
    maps: Vec<Map>,
    pub(super) cubic: Vec<bicubic::Scale>,
    pub scaled: bool,
}

impl Transform {
    pub fn new(src: Layout) -> Self { Self { src, dst: src, maps: Vec::new(), cubic: Vec::new(), scaled: false } }
    fn maps(&mut self) -> &mut [Map] {
        if self.maps.is_empty() {
            for i in 0..self.dst.pix.planes() {
                let p = self.src.plane(i);
                self.maps.push(Map { start: p.start, x: coords(p.w,p.step), y: coords(p.h,p.stride()) });
            }
        }
        &mut self.maps
    }

    pub fn crop(&mut self, x: usize, y: usize, w: usize, h: usize) -> Option<()> {
        let (sx,sy) = self.dst.pix.sub();
        let dst = Layout::new(w/sx*sx,h/sy*sy,self.dst.pix)?;
        if dst.w > self.dst.w || dst.h > self.dst.h { return None; }
        let x = x.min(self.dst.w-dst.w)/sx*sx;
        let y = y.min(self.dst.h-dst.h)/sy*sy;
        for (i,m) in self.maps().iter_mut().enumerate() {
            let p = dst.plane(i);
            let x = if i == 0 { x } else { x/sx };
            let y = if i == 0 { y } else { y/sy };
            m.x.copy_within(x..x+p.w,0);
            m.y.copy_within(y..y+p.h,0);
            m.x.truncate(p.w);
            m.y.truncate(p.h);
        }
        self.dst = dst;
        Some(())
    }

    pub fn flip(&mut self, horizontal: bool) {
        for m in self.maps() { if horizontal { m.x.reverse(); } else { m.y.reverse(); } }
    }

    pub fn transpose(&mut self, clockwise: bool) -> Option<()> {
        if self.dst.pix == Pix::Y422 { return None; }
        for m in self.maps() { core::mem::swap(&mut m.x,&mut m.y); }
        core::mem::swap(&mut self.dst.w,&mut self.dst.h);
        self.flip(clockwise);
        Some(())
    }

    pub fn scale(&mut self, w: usize, h: usize, point: bool) -> Option<()> {
        let src = self.dst;
        let dst = Layout::new(w,h,src.pix)?;
        if dst == src { return Some(()); }
        if self.src.pix != src.pix || !self.cubic.is_empty() { return None; }
        if !point {
            let k = src.w/w;
            if !rt::has(1) || !(2..=bicubic::MAX_FACTOR).contains(&k) || w*k != src.w || h*k != src.h ||
                !matches!(src.pix,Pix::Gray | Pix::Y420 | Pix::Y422 | Pix::Y444) { return None; }
            self.maps();
            for i in 0..src.pix.planes() {
                let tail = if i > 0 && src.pix == Pix::Y420 { 1 } else { 2 };
                self.cubic.push(bicubic::Scale::new(src.plane(i),k,tail)?);
            }
            self.dst = dst;
            self.scaled = true;
            return Some(());
        }
        if !matches!(src.pix, Pix::Gray | Pix::Y420 | Pix::Y422 | Pix::Y444 | Pix::Nv12 | Pix::Nv21) &&
            !(matches!(src.pix, Pix::Rgb | Pix::Bgr) && w.is_multiple_of(src.w) && h.is_multiple_of(src.h)) { return None; }
        let sample = |axis: &[usize], n: usize| -> Vec<usize> {
            let inc = ((axis.len()<<16) + n/2)/n;
            (0..n).map(|i| axis[((inc*i + inc/2)>>16).min(axis.len()-1)]).collect()
        };
        for (i,m) in self.maps().iter_mut().enumerate() {
            let p = dst.plane(i);
            if m.x.len() != p.w { m.x = sample(&m.x,p.w); }
            if m.y.len() != p.h { m.y = sample(&m.y,p.h); }
        }
        self.dst = dst;
        self.scaled = true;
        Some(())
    }

    pub fn format(&mut self, pix: Pix) -> Option<()> {
        if self.dst.pix == pix { return Some(()); }
        use Pix::*;
        let src = self.dst.pix;
        if self.src.pix != src || self.scaled { return None; }
        match (src,pix) {
            (Gray, Y420 | Y422 | Y444) | (Rgb | Rgba | Bgr | Bgra, Y444) => {}
            (Y420 | Y422 | Y444, Gray) => {}
            (Y420 | Y422, Rgb | Bgr | Rgba | Bgra) if self.dst.w >= 16 && self.dst.h%2 == 0 && rt::has(1) => {}
            _ if src.packed8() && pix.packed8() && (src.step() < 3 || pix != Ya) => {}
            _ => return None,
        }
        self.maps();
        self.dst = Layout::new(self.dst.w,self.dst.h,pix)?;
        Some(())
    }

    pub fn luma(&mut self) -> Option<()> {
        if self.dst.pix.planes() != 3 || self.src.pix != self.dst.pix { return None; }
        self.maps();
        self.maps.truncate(1);
        self.dst.pix = Pix::Gray;
        Some(())
    }

    pub fn identity(&self) -> bool { self.maps.is_empty() }
    pub fn luma_only(&self) -> bool { self.src.pix.planes() == 3 && self.maps.len() == 1 }

    pub fn rectangle(&self) -> Option<[usize;4]> {
        if self.scaled || self.src.pix != self.dst.pix || self.maps.len() != 1 { return None; }
        let m = &self.maps[0];
        let p = self.src.plane(0);
        if !linear(&m.x,p.step) || !linear(&m.y,p.stride()) { return None; }
        let start = m.x[0]+m.y[0];
        let (x,y) = (start%p.stride()/p.step,start/p.stride());
        (x+self.dst.w <= p.w && y+self.dst.h <= p.h).then_some([x,y,self.dst.w,self.dst.h])
    }

    pub fn paint(&mut self, input: &[u8], output: &mut [u8]) {
        if !self.cubic.is_empty() {
            for (i,scale) in self.cubic.iter_mut().enumerate() {
                let p = self.dst.plane(i);
                #[expect(unsafe_code, reason = "Scale construction requires AVX2")]
                unsafe { scale.draw(input,&self.maps[i],&mut output[p.start..p.end()]); }
            }
            return;
        }
        let (a,b) = (self.src.pix,self.dst.pix);
        if a != b && a.planes() == 3 && self.maps.len() == 3 { return self.unpack_yuv(input,output); }
        if a != b && b.planes() == 3 { return self.to_yuv(input,output); }
        for (i,m) in self.maps.iter().enumerate() {
            let p = self.dst.plane(i);
            let step = self.src.plane(i).step;
            let linear = linear(&m.x,step);
            let convert = a != b && a.packed8();
            for (&y,row) in m.y.iter().zip(output[p.start..p.end()].chunks_exact_mut(p.stride())) {
                let bytes = &input[m.start+y..];
                if linear && !convert {
                    row.copy_from_slice(&bytes[m.x[0]..m.x[0]+row.len()]);
                } else if !convert && step == 1 {
                    for (&x,v) in m.x.iter().zip(row) { *v = bytes[x]; }
                } else {
                    for (&x,v) in m.x.iter().zip(row.chunks_exact_mut(p.step)) {
                        let q = &bytes[x..x+step];
                        if convert { repack(a,b,q,v); } else { v.copy_from_slice(q); }
                    }
                }
            }
        }
    }

    fn unpack_yuv(&self, input: &[u8], output: &mut [u8]) {
        let (y,u,v) = (&self.maps[0],&self.maps[1],&self.maps[2]);
        let p = self.dst.plane(0);
        let sub = self.src.pix.sub().1;
        let swap = matches!(self.dst.pix,Pix::Bgr | Pix::Bgra);
        for (j,row) in output.chunks_exact_mut(p.stride()).enumerate() {
            let luma = &input[y.y[j]..];
            if p.step == 1 {
                for (dst,&x) in row.iter_mut().zip(&y.x) {
                    *dst = clamp(((luma[x] as i32-16)*255+109)/219);
                }
                continue;
            }
            let cb = &input[u.start+u.y[j/sub]..];
            let cr = &input[v.start+v.y[j/sub]..];
            for (i,dst) in row.chunks_exact_mut(p.step).enumerate() {
                // The x86 subsampled path truncates each BT.601 term separately.
                let l = ((luma[y.x[i]] as i32-16)*9539)>>13;
                let b = cb[u.x[i/2]] as i32-128;
                let r = cr[v.x[i/2]] as i32-128;
                dst[0] = clamp(l+((13075*r)>>13));
                dst[1] = clamp(l+((-3209*b)>>13)+((-6660*r)>>13));
                dst[2] = clamp(l+((16525*b)>>13));
                if swap { dst.swap(0,2); }
                if p.step == 4 { dst[3] = 255; }
            }
        }
    }

    fn to_yuv(&self, input: &[u8], output: &mut [u8]) {
        let m = &self.maps[0];
        let (y,uv) = output.split_at_mut(self.dst.w*self.dst.h);
        if self.src.pix == Pix::Gray {
            uv.fill(128);
            for (row,&j) in y.chunks_exact_mut(self.dst.w).zip(&m.y) {
                for (l,&x) in row.iter_mut().zip(&m.x) { *l = 16 + ((input[j+x] as u16*219+127)/255) as u8; }
            }
            return;
        }
        let (u,v) = uv.split_at_mut(y.len());
        let mut i = 0;
        for &j in &m.y {
            for &x in &m.x {
                let [r,g,b] = rgb(self.src.pix,&input[j+x..]);
                y[i] = 16 + ((luma(r,g,b)+16640)>>15) as u8;
                u[i] = (128 + ((-4865*r-9528*g+14392*b+16640)>>15)) as u8;
                v[i] = (128 + ((14392*r-12061*g-2332*b+16640)>>15)) as u8;
                i += 1;
            }
        }
    }
}

fn clamp(v: i32) -> u8 { v.clamp(0,255) as u8 }
fn rgb(a: Pix, src: &[u8]) -> [i32;3] {
    let mut px = [src[0] as i32,src[1] as i32,src[2] as i32];
    if matches!(a,Pix::Bgr | Pix::Bgra) { px.swap(0,2); }
    px
}
fn luma(r:i32,g:i32,b:i32) -> i32 { 8414*r+16519*g+3208*b }

fn repack(a: Pix,b: Pix, src: &[u8], dst: &mut [u8]) {
    let alpha = if src.len()%2 == 0 { src[src.len()-1] } else { 255 };
    if dst.len() == 1 && src.len() >= 3 {
        let [r,g,b] = rgb(a,src);
        // Six fractional bits are retained before expanding studio luma to full range.
        let y = (luma(r,g,b)+256)>>9;
        dst[0] = ((y*9539+259008)>>19) as u8;
    }
    else if dst.len() < 3 { dst[0] = src[0]; }
    else if src.len() < 3 { dst[..3].fill(src[0]); }
    else if matches!(a,Pix::Bgr | Pix::Bgra) == matches!(b,Pix::Bgr | Pix::Bgra) { dst[..3].copy_from_slice(&src[..3]); }
    else { dst[..3].copy_from_slice(&[src[2],src[1],src[0]]); }
    if dst.len()%2 == 0 { dst[dst.len()-1] = alpha; }
}
