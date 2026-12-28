use super::*;
use core::arch::x86_64::*;

#[derive(Clone,Copy)]
pub struct Geometry { pub x: usize, pub y: usize, pub flag: u8 }

impl Geometry {
    pub fn parse(arg: &[u8]) -> Option<Self> {
        use transform::number;
        let (body,flag) = match arg.last()? {
            b @ (b'!' | b'>' | b'<' | b'^' | b'%') => (&arg[..arg.len()-1],*b),
            _ => (arg,0),
        };
        let (x,y) = if let Some(i) = rt::memchr(body,b'x') {
            (if i == 0 { 0 } else { number(&body[..i])? }, if i+1 == body.len() { 0 } else { number(&body[i+1..])? })
        } else { (number(body)?,0) };
        if x+y == 0 || x == 0 && body.first() != Some(&b'x') || y == 0 && body.contains(&b'x') && body.last() != Some(&b'x') { return None; }
        if flag == b'%' && body.contains(&b'x') || flag == b'!' && x*y == 0 { return None; }
        Some(Self { x,y,flag })
    }

    pub fn dimensions(self, w: usize, h: usize) -> (usize,usize) {
        let Self { x,y,flag } = self;
        if flag == b'!' { return (x,y); }
        if flag == b'%' { return ((w*x+50)/100,(h*x+50)/100); }
        let a = x as f64 / w as f64;
        let b = y as f64 / h as f64;
        let scale = match flag {
            b'^' if x*y == 0 => x.max(y) as f64/w.min(h) as f64,
            b'^' => a.max(b),
            _ if x == 0 || y == 0 => a.max(b),
            _ => a.min(b),
        };
        if flag == b'>' && scale > 1.0 || flag == b'<' && scale < 1.0 { return (w,h); }
        let round = |n: usize| ((n as f64 * scale + 0.5) as usize).max(1);
        (round(w),round(h))
    }
}

// Fit the four zeros exactly and the residual to Fedora's -define filter:verbose=1 samples.
fn sinc(x: f64) -> f64 {
    let z = x*x;
    let t = z*(2.0/9.0)-1.0;
    let coeff = [
        -7.718206738816927e-8, 1.7608743148706494e-6, -2.342802818371133e-5, 0.0002382781938291118,
        -0.0019334432551732607, 0.012236456231714566, -0.05775472315204154, 0.18966067517135438,
        -0.3831454595350162, 0.35500567675447,
    ];
    (1.0-z)*(1.0-z/4.0)*(1.0-z/9.0)*(1.0-z/16.0)*coeff.into_iter().fold(0.0,|v,c| v*t+c)
}

fn mitchell(x: f64) -> f64 {
    if x < 1.0 { ((7.0/6.0)*x-2.0)*x*x+8.0/9.0 }
    else {
        let (b,c) = (1.0/3.0,1.0/3.0);
        (((-b/6.0-c)*x+(b+5.0*c))*x-(2.0*b+8.0*c))*x+16.0/9.0
    }
}

struct Span { start: usize, weights: Vec<f64> }

#[derive(Clone,Copy)]
enum Kernel { Mitchell, Lanczos, Sharp, Box }

fn filter(src: usize, dst: usize, kernel: Kernel) -> Vec<Span> {
    let factor = dst as f64 / src as f64;
    // Both biases affect half-way float roundings, even on an unchanged axis.
    let blur = if matches!(kernel,Kernel::Sharp) { 0.9812505644269356 } else { 1.0 };
    let width = (1.0/factor+1.0e-12).max(1.0)*blur;
    let radius = match kernel { Kernel::Mitchell => 2.0, Kernel::Box => 0.5, _ => 3.0 } * width;
    let scale = 1.0/width;
    (0..dst).map(|i| {
        let center = (i as f64+0.5)/factor + 1.0e-12;
        let start = (center-radius+0.5) as usize;
        let stop = src.min((center+radius+0.5) as usize);
        let mut weights = Vec::with_capacity(stop-start);
        let mut sum = 0.0;
        for j in start..stop {
            let x = (j as f64+0.5-center).abs()*scale;
            let weight = match kernel { Kernel::Mitchell => mitchell(x), Kernel::Box => 1.0, _ => sinc(x)*sinc(x/3.0) };
            weights.push(weight);
            sum += weight;
        }
        let gain = 1.0/sum;
        for v in &mut weights { *v *= gain; }
        Span { start,weights }
    }).collect()
}

// HDRI stores each pass in float, accumulating in double with associated alpha.
#[target_feature(enable = "avx2")]
fn dot<const ALPHA: bool>(weights: &[f64], uncertain: &mut bool, mut sample: impl FnMut(usize) -> __m256d) -> [f32;4] {
    let mut sum = _mm256_setzero_pd();
    let mut gamma = 0.0;
    for (i,&v) in weights.iter().enumerate() {
        let p = sample(i);
        let weight = if ALPHA {
            let a = _mm256_cvtsd_f64(_mm256_permute4x64_pd::<255>(p));
            let w = v*(a*(1.0/65535.0));
            gamma += w;
            _mm256_set_pd(v,w,w,w)
        } else { _mm256_set1_pd(v) };
        sum = _mm256_add_pd(sum,_mm256_mul_pd(weight,p));
    }
    if ALPHA {
        // Sub-quantum alpha can affect both hidden colors and the PNG color type.
        if gamma != 0.0 && gamma.abs() < 1.0e-12 { *uncertain = true; }
        let gain = if gamma == 0.0 { 0.0 } else { 1.0/gamma };
        sum = _mm256_mul_pd(sum,_mm256_set_pd(1.0,gain,gain,gain));
    }
    let bytes = bare::simd::bytes16(_mm_castps_si128(_mm256_cvtpd_ps(sum)));
    bytes.as_chunks::<4>().0.first_chunk::<4>().unwrap().map(f32::from_le_bytes)
}

type Sample = [f32;4];
#[derive(Clone,Copy)]
enum Source<'a> { File(&'a png::Png,[usize;4]), Input(&'a [Pixel]), Pass(&'a [Sample]) }

#[target_feature(enable = "avx2")]
fn resample<const ALPHA: bool>(src: Source, (sw,sh): (usize,usize), (w,h): (usize,usize),
    kernel: Kernel, put: &mut dyn FnMut(usize,usize,Sample)) -> Option<()> {
    let x = filter(sw,w,kernel);
    let y = filter(sh,h,kernel);
    let horizontal = w as f64/sw as f64 > 1.15*h as f64/sh as f64;
    let (first,second,step,stride,len) = if horizontal { (x,y,1,sw,sh) } else { (y,x,sw,1,sw) };
    let mut line = vec![[0.0f32;4];len];
    let mut uncertain = false;
    let load = |[r,g,b,a]: Sample| _mm256_cvtps_pd(_mm_setr_ps(r,g,b,a));
    let mut draw = |src: Source,i: usize,a: &Span,start: usize| {
        for (j,p) in line.iter_mut().enumerate() {
            let at = start*step+j*stride;
            *p = dot::<ALPHA>(&a.weights,&mut uncertain,|k| {
                let pos = at+k*step;
                match src {
                    Source::File(..) => unreachable!(),
                    Source::Input(data) => {
                        let packed = data[pos].map(u16::to_le_bytes);
                        let raw = i64::from_le_bytes(*packed.as_flattened().first_chunk().unwrap());
                        _mm256_cvtepi32_pd(_mm_cvtepu16_epi32(_mm_cvtsi64_si128(raw)))
                    }
                    Source::Pass(data) => load(data[pos]),
                }
            });
        }
        for (j,b) in second.iter().enumerate() {
            let pixels = &line[b.start..][..b.weights.len()];
            let v = dot::<ALPHA>(&b.weights,&mut uncertain,|k| load(pixels[k]));
            if ALPHA && v[3] != 0.0 && v[3].abs() < 0.5 { uncertain = true; }
            if horizontal { put(i,j,v); } else { put(j,i,v); }
        }
    };
    let mut raw;
    let src = if let Source::File(p,area) = src {
        let n = first.iter().map(|a| a.weights.len()).max()?;
        if !horizontal && 2*n < sh {
            // Duplicate the ring so even a wrapping span is contiguous.
            let mut ring = transform::allocate(sw,n*2,[0;4])?;
            let mut row = vec![[0;4];sw];
            let (mut seen,mut next) = (0,0);
            p.bands(area,&mut row,sw,&mut |line| {
                let at = (seen%n)*sw;
                ring[at..at+sw].copy_from_slice(line);
                ring[at+n*sw..at+n*sw+sw].copy_from_slice(line);
                seen += 1;
                while let Some(a) = first.get(next) {
                    if a.start+a.weights.len() > seen { break; }
                    draw(Source::Input(&ring),next,a,a.start%n);
                    next += 1;
                }
            })?;
            return (next == first.len() && !uncertain).then_some(());
        }
        raw = transform::allocate(sw,sh,[0;4])?;
        p.decode(area,&mut raw,sw)?;
        Source::Input(&raw)
    } else { src };
    for (i,a) in first.iter().enumerate() { draw(src,i,a,a.start); }
    (!uncertain).then_some(())
}

fn pass(src: Source, from: (usize,usize), to: (usize,usize), kernel: Kernel, alpha: bool, mut put: impl FnMut(usize,usize,Sample)) -> Option<()> {
    if !rt::has(1) || (to.0*from.1).max(to.1*from.0) > MAX_PIXELS { return None; }
    #[expect(unsafe_code, reason = "AVX2 checked before dispatch")]
    unsafe {
        if alpha { resample::<true>(src,from,to,kernel,&mut put) }
        else { resample::<false>(src,from,to,kernel,&mut put) }
    }
}

fn default_kernel(complex: bool, zoom: bool) -> Kernel {
    if complex || zoom { Kernel::Mitchell } else { Kernel::Lanczos }
}

pub fn apply(p: &png::Png, area: [usize;4], dest: &mut transform::Image) -> Option<()> {
    let (sw,sh,w,h) = (area[2],area[3],dest.w,dest.h);
    let kernel = default_kernel(p.alpha || p.indexed(),w*h > sw*sh);
    pass(Source::File(p,area),(sw,sh),(w,h),kernel,p.alpha,|x,y,v| {
        dest.pixels[y*w+x] = dest.hdri.pack(v,dest.wide);
    })
}

// JPEG and 16-bit PNG choose channels before rounding HDRI samples.
#[derive(Default)]
pub struct Hdri { pub color: bool, pub fractional: bool, pub blend: bool }

impl Hdri {
    fn pack(&mut self, v: Sample, wide: bool) -> Pixel {
        self.color |= v[0] != v[1] || v[0] != v[2];
        if !wide { return v.map(|x| (x as f64/257.0+0.5) as u8 as u16*257); }
        let p = v.map(|x| (x as f64+0.5) as u16);
        self.blend |= v[3] != 0.0 && v[3] != 65535.0;
        if !self.fractional { self.fractional = (0..3).any(|i| v[i] != p[i] as f32); }
        p
    }

    pub fn over(&mut self, mut px: Sample, bg: Pixel) -> Pixel {
        if px[3] == 0.0 { return bg; }
        if px[3] != 65535.0 && bg[3] != 0 {
            let a = px[3] as f64 / 65535.0;
            for i in 0..3 { px[i] = (a*px[i] as f64 + (1.0-a)*bg[i] as f64) as f32; }
            px[3] = 65535.0;
        }
        self.pack(px,true)
    }
}

// The thumbnail path samples at fivefold reduction, then boxes at threefold.
pub fn tile(p: &png::Png, (w,h): (usize,usize), dest: &mut transform::Image, at: usize, thumb: bool) -> Option<()> {
    let (mut sw,mut sh) = (p.w,p.h);
    let mut src = Source::File(p,[0,0,sw,sh]);
    let kernel = if thumb { Kernel::Sharp } else { default_kernel(p.alpha || p.indexed(), w*h > sw*sh) };
    let mut pixels;
    if thumb && sw >= 5*w && sh >= 5*h {
        let (nx,ny) = (4*w,4*h);
        pixels = transform::allocate(nx,ny,[0;4])?;
        let mut line = vec![[0;4];sw];
        let sample = |i,n,len| ((2*i+1)*len-1)/(2*n);
        let xs: Vec<usize> = (0..nx).map(|i| sample(i,nx,sw)).collect();
        let (mut y,mut pos) = (0,0);
        p.bands([0,0,sw,sh],&mut line,sw,&mut |row| {
            if y < ny && pos == sample(y,ny,sh) {
                for (x,&src) in xs.iter().enumerate() { pixels[y*nx+x] = row[src]; }
                y += 1;
            }
            pos += 1;
        })?;
        src = Source::Input(&pixels);
        (sw,sh) = (nx,ny);
    }
    let mut pass2;
    if thumb && p.w >= 3*w && p.h >= 3*h {
        let (nx,ny) = (2*w,2*h);
        pass2 = Vec::new();
        pass2.try_reserve_exact(nx*ny).ok()?;
        pass2.resize(nx*ny,[0.0;4]);
        pass(src,(sw,sh),(nx,ny),Kernel::Box,p.alpha,|x,y,v| pass2[y*nx+x] = v)?;
        (sw,sh) = (nx,ny);
        src = Source::Pass(&pass2);
    }
    pass(src,(sw,sh),(w,h),kernel,p.alpha,|x,y,v| dest.pixels[at+y*dest.w+x] = dest.hdri.over(v,dest.bg))
}
