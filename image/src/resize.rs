use super::*;
use core::arch::x86_64::*;

pub fn dimensions(arg: &[u8], w: usize, h: usize) -> Option<(usize,usize)> {
    use transform::number;
    let (body,flag) = match arg.last()? {
        b @ (b'!' | b'>' | b'<' | b'^' | b'%') => (&arg[..arg.len()-1],*b),
        _ => (arg,0),
    };
    let (x,y) = if let Some(i) = rt::memchr(body,b'x') {
        (if i == 0 { 0 } else { number(&body[..i])? }, if i+1 == body.len() { 0 } else { number(&body[i+1..])? })
    } else { (number(body)?,0) };
    if x+y == 0 || x == 0 && body.first() != Some(&b'x') || y == 0 && body.contains(&b'x') && body.last() != Some(&b'x') { return None; }
    if flag == b'!' { return (x*y != 0).then_some((x,y)); }
    let a = x as f64 / w as f64;
    let b = y as f64 / h as f64;
    let scale = match flag {
        b'%' if !body.contains(&b'x') => x as f64/100.0,
        b'%' => return None,
        b'^' => a.max(b),
        _ if x == 0 || y == 0 => a.max(b),
        _ => a.min(b),
    };
    if flag == b'>' && scale > 1.0 || flag == b'<' && scale < 1.0 { return Some((w,h)); }
    let round = |n: usize| ((n as f64 * scale + 0.5) as usize).max(1);
    Some((round(w),round(h)))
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

fn filter(src: usize, dst: usize, cubic: bool) -> Vec<Span> {
    let factor = dst as f64 / src as f64;
    let scale = factor.min(1.0);
    let radius = if cubic { 2.0 } else { 3.0 } / scale;
    (0..dst).map(|i| {
        // Keep the Q16-HDRI bias at half-way float roundings.
        let center = (i as f64+0.5)/factor + 1.0e-12;
        let start = (center-radius+0.5) as usize;
        let stop = src.min((center+radius+0.5) as usize);
        let mut weights = Vec::with_capacity(stop-start);
        let mut sum = 0.0;
        for j in start..stop {
            let x = (j as f64+0.5-center).abs()*scale;
            let weight = if cubic { mitchell(x) } else { sinc(x)*sinc(x/3.0) };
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

#[target_feature(enable = "avx2")]
fn resample<const ALPHA: bool>(src: &transform::Image, out: &mut [Pixel], w: usize, h: usize, cubic: bool, wide: bool) {
    let x = filter(src.w,w,cubic);
    let y = filter(src.h,h,cubic);
    let (first,second,step,stride,to,across,len) = if w as f64/src.w as f64 > 1.15*h as f64/src.h as f64 {
        (x,y,1,src.w,1,w,src.h)
    } else { (y,x,src.w,1,w,1,src.w) };
    let mut line = vec![[0.0f32;4];len];
    for (i,a) in first.iter().enumerate() {
        for (j,p) in line.iter_mut().enumerate() {
            let at = a.start*step+j*stride;
            *p = dot::<ALPHA>(&a.weights,|k| {
                let p = &src.pixels[at+k*step];
                let raw = unsafe { _mm_loadl_epi64(p.as_ptr().cast()) };
                _mm256_cvtepi32_pd(_mm_cvtepu16_epi32(raw))
            });
        }
        for (j,b) in second.iter().enumerate() {
            let v = dot::<ALPHA>(&b.weights,|k| {
                let p = &line[b.start+k];
                _mm256_cvtps_pd(unsafe { _mm_loadu_ps(p.as_ptr()) })
            });
            out[i*to+j*across] = if wide { v.map(|x| (x as f64+0.5) as u16) }
                else { v.map(|x| (x as f64/257.0+0.5) as u8 as u16*257) };
        }
    }
}

pub fn apply(image: &mut transform::Image, geo: &[u8], indexed: bool, wide: bool) -> Option<()> {
    let (w,h) = dimensions(geo,image.w,image.h)?;
    if (w,h) == (image.w,image.h) || !rt::has(1) || (w*image.h).max(h*image.w) > MAX_PIXELS { return None; }
    let mut pixels = transform::allocate(w,h,[0;4])?;
    if image.alpha {
        unsafe { resample::<true>(image,&mut pixels,w,h,true,wide); }
    } else {
        unsafe { resample::<false>(image,&mut pixels,w,h,indexed || w*h > image.w*image.h,wide); }
    }
    image.w = w;
    image.h = h;
    image.page = [w,h,0,0];
    image.pixels = pixels;
    Some(())
}
