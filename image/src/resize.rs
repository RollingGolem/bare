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
        let a = x as f64 / w as f64;
        let b = y as f64 / h as f64;
        let scale = match flag {
            b'%' => x as f64/100.0,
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
    let scale = factor.min(1.0) / if matches!(kernel,Kernel::Sharp) { 0.9812505644269356 } else { 1.0 };
    let radius = match kernel { Kernel::Mitchell => 2.0, Kernel::Box => 0.5, _ => 3.0 } / scale;
    (0..dst).map(|i| {
        // Keep the Q16-HDRI bias at half-way float roundings.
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
fn dot<const ALPHA: bool>(weights: &[f64], mut sample: impl FnMut(usize) -> __m256d) -> [f32;4] {
    let one = _mm256_set1_pd(1.0);
    let mut sum = _mm256_setzero_pd();
    for (i,&v) in weights.iter().enumerate() {
        let p = sample(i);
        let mut weight = _mm256_set1_pd(v);
        let p = if ALPHA {
            weight = _mm256_mul_pd(weight,_mm256_permute4x64_pd::<255>(p));
            _mm256_blend_pd::<8>(p,one)
        } else { p };
        sum = _mm256_add_pd(sum,_mm256_mul_pd(weight,p));
    }
    if ALPHA {
        let a = _mm256_cvtsd_f64(_mm256_permute4x64_pd::<255>(sum));
        let gain = if a.abs() > 1e-7 { 1.0/a } else { 0.0 };
        sum = _mm256_mul_pd(sum,_mm256_set_pd(1.0,gain,gain,gain));
    }
    unsafe { core::mem::transmute::<__m128,[f32;4]>(_mm256_cvtpd_ps(sum)) }
}

type Sample = [f32;4];
enum Source<'a> { Input(&'a [Pixel]), Pass(&'a [Sample]) }

#[target_feature(enable = "avx2")]
fn resample<const ALPHA: bool>(src: Source, (sw,sh): (usize,usize), (w,h): (usize,usize),
    kernel: Kernel, put: &mut dyn FnMut(usize,usize,Sample)) {
    let x = filter(sw,w,kernel);
    let y = filter(sh,h,kernel);
    let horizontal = w as f64/sw as f64 > 1.15*h as f64/sh as f64;
    let (first,second,step,stride,len) = if horizontal { (x,y,1,sw,sh) } else { (y,x,sw,1,sw) };
    let mut line = vec![[0.0f32;4];len];
    for (i,a) in first.iter().enumerate() {
        for (j,p) in line.iter_mut().enumerate() {
            let at = a.start*step+j*stride;
            *p = dot::<ALPHA>(&a.weights,|k| {
                let pos = at+k*step;
                match src {
                    Source::Input(data) => {
                        let raw = unsafe { _mm_loadl_epi64(data[pos].as_ptr().cast()) };
                        _mm256_cvtepi32_pd(_mm_cvtepu16_epi32(raw))
                    }
                    Source::Pass(data) => _mm256_cvtps_pd(unsafe { _mm_loadu_ps(data[pos].as_ptr()) }),
                }
            });
        }
        for (j,b) in second.iter().enumerate() {
            let v = dot::<ALPHA>(&b.weights,|k| {
                let p = &line[b.start+k];
                _mm256_cvtps_pd(unsafe { _mm_loadu_ps(p.as_ptr()) })
            });
            if horizontal { put(i,j,v); } else { put(j,i,v); }
        }
    }
}

fn pass(src: Source, from: (usize,usize), to: (usize,usize), kernel: Kernel, alpha: bool, mut put: impl FnMut(usize,usize,Sample)) -> Option<()> {
    if !rt::has(1) || (to.0*from.1).max(to.1*from.0) > MAX_PIXELS { return None; }
    if alpha { unsafe { resample::<true>(src,from,to,kernel,&mut put); } }
    else { unsafe { resample::<false>(src,from,to,kernel,&mut put); } }
    Some(())
}

fn default_kernel(complex: bool, zoom: bool) -> Kernel {
    if complex || zoom { Kernel::Mitchell } else { Kernel::Lanczos }
}

pub fn apply(image: &mut transform::Image, geo: &[u8], indexed: bool, wide: bool) -> Option<()> {
    let (w,h) = Geometry::parse(geo)?.dimensions(image.w,image.h);
    if (w,h) == (image.w,image.h) { return Some(()); }
    image.time = true;
    let mut pixels = transform::allocate(w,h,[0;4])?;
    let kernel = default_kernel(image.alpha || indexed,w*h > image.w*image.h);
    pass(Source::Input(&image.pixels),(image.w,image.h),(w,h),kernel,image.alpha,|x,y,v| {
        pixels[y*w+x] = if wide { v.map(quantum) }
            else { v.map(|x| (x as f64/257.0+0.5) as u8 as u16*257) };
    })?;
    image.w = w;
    image.h = h;
    image.page = [w,h,0,0];
    image.pixels = pixels;
    Some(())
}

fn quantum(x: f32) -> u16 { (x as f64+0.5) as u16 }

pub fn over(px: Sample, bg: Pixel) -> Pixel {
    if px[3] == 0.0 { return bg; }
    if px[3] == 65535.0 || bg[3] == 0 { return px.map(quantum); }
    let a = px[3] as f64 / 65535.0;
    let mut p = WHITE;
    for i in 0..3 { p[i] = quantum((a*px[i] as f64 + (1.0-a)*bg[i] as f64) as f32); }
    p
}

// The thumbnail path samples at fivefold reduction, then boxes at threefold.
pub fn tile(p: &png::Png, (w,h): (usize,usize), dest: &mut [Pixel], stride: usize, bg: Pixel, thumb: bool) -> Option<()> {
    let (mut sw,mut sh) = (p.w,p.h);
    let mut pixels = transform::allocate(sw,sh,[0;4])?;
    p.decode([0,0,sw,sh],&mut pixels,sw)?;
    let kernel = if thumb { Kernel::Sharp } else { default_kernel(p.alpha || p.indexed(), w*h > sw*sh) };
    if thumb && sw >= 5*w && sh >= 5*h {
        let (nx,ny) = (4*w,4*h);
        let sample = |i,n,len| ((2*i+1)*len-1)/(2*n);
        let xs: Vec<usize> = (0..nx).map(|i| sample(i,nx,sw)).collect();
        for y in 0..ny {
            let row = sample(y,ny,sh)*sw;
            for (x,&src) in xs.iter().enumerate() { pixels[y*nx+x] = pixels[row+src]; }
        }
        (sw,sh) = (nx,ny);
    }
    let mut pass2;
    let src = if thumb && p.w >= 3*w && p.h >= 3*h {
        let (nx,ny) = (2*w,2*h);
        pass2 = Vec::new();
        pass2.try_reserve_exact(nx*ny).ok()?;
        pass2.resize(nx*ny,[0.0;4]);
        pass(Source::Input(&pixels),(sw,sh),(nx,ny),Kernel::Box,p.alpha,|x,y,v| pass2[y*nx+x] = v)?;
        drop(pixels);
        (sw,sh) = (nx,ny);
        Source::Pass(&pass2)
    } else { Source::Input(&pixels) };
    pass(src,(sw,sh),(w,h),kernel,p.alpha,|x,y,v| dest[y*stride+x] = over(v,bg))
}
