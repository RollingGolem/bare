// FFmpeg's default B=0, C=3/5 cubic. Keep only a vertical filter's worth of rows.
#![forbid(unsafe_code)]
use super::*;
use core::arch::x86_64::*;

pub(super) const MAX_FACTOR: usize = 12;
const MAX: usize = MAX_FACTOR*4;
struct Kernel { start: usize, coefficients: [i16;MAX] }

fn filters(n: usize, factor: usize, precision: usize) -> Vec<Kernel> {
    let taps = 4*factor;
    let d = 2*factor as i64;
    let mut cumulative = 0;
    let mut weights = [0i64;MAX];
    // Distances from the sample center in units of 1/(2*factor).
    for (i,w) in weights[..taps].iter_mut().enumerate() {
        let x = (2*i as i64+1+(factor%2) as i64-2*d).abs();
        cumulative += if x < d { 5*d*d*d - 12*d*x*x + 7*x*x*x }
            else { 3*(d-x)*(2*d-x)*(2*d-x) };
        *w = cumulative;
    }
    let mut previous = 0;
    for w in &mut weights[..taps] {
        // Resolve half-unit ties toward the middle so opposite taps stay symmetric.
        let bias = cumulative/2 - i64::from(*w > cumulative/2);
        let q = ((*w << precision)+bias).div_euclid(cumulative);
        *w = q-previous;
        previous = q;
    }
    (0..n/factor).map(|i| {
        let center = i*factor;
        let offset = 3*factor/2;
        let start = center.saturating_sub(offset).min(n-taps.next_multiple_of(8));
        let mut coefficients = [0;MAX];
        for (k,&w) in weights[..taps].iter().enumerate() {
            let pos = (center+k).saturating_sub(offset).min(n-1);
            coefficients[pos-start] += w as i16;
        }
        Kernel { start, coefficients }
    }).collect()
}

pub struct Scale {
    horizontal: Vec<Kernel>,
    vertical: Vec<Kernel>,
    rows: Vec<i16>,
    gather: Vec<u8>,
    taps: usize,
    bias: i16,
    tail: usize,
}

impl Scale {
    pub fn new(p: Plane, factor: usize, tail: usize) -> Option<Self> {
        let taps = (4*factor).next_multiple_of(8);
        if p.w < 2*taps || p.h < 2*taps { return None; }
        Some(Self {
            horizontal: filters(p.w,factor,14),
            vertical: filters(p.h,factor,12),
            rows: vec![0;taps*(p.w/factor)],
            gather: Vec::new(),
            taps, tail, bias: 3+2*factor as i16,
        })
    }

    #[target_feature(enable = "avx2")]
    pub(super) fn draw(&mut self, src: &[u8], map: &Map, dst: &mut [u8]) {
        let w = self.horizontal.len();
        let taps = self.taps;
        let linear = linear(&map.x,1);
        if !linear { self.gather.resize(map.x.len(),0); }
        let mut line = 0;
        for (y,(row,kernel)) in dst.chunks_exact_mut(w).zip(&self.vertical).enumerate() {
            while line < kernel.start+taps {
                let pos = (line%taps)*w;
                let input = &src[map.start+map.y[line]..];
                let input = if linear { &input[map.x[0]..] } else {
                    for (v,&x) in self.gather.iter_mut().zip(&map.x) { *v = input[x]; }
                    &self.gather
                };
                for (val,k) in self.rows[pos..pos+w].iter_mut().zip(&self.horizontal) {
                    let s = &input[k.start..k.start+taps];
                    let mut a = _mm_setzero_si128();
                    for (v,c) in s.as_chunks::<8>().0.iter().zip(k.coefficients.as_chunks::<8>().0) {
                        let x = _mm_cvtepu8_epi16(_mm_cvtsi64_si128(i64::from_le_bytes(*v)));
                        let c = bare::simd::shorts(c);
                        a = _mm_add_epi32(a,_mm_madd_epi16(x,c));
                    }
                    let b = _mm_hadd_epi32(a,a);
                    let sum = _mm_cvtsi128_si32(_mm_hadd_epi32(b,b));
                    *val = (sum>>7).min(32767) as i16;
                }
                line += 1;
            }
            let mut rows: [&[i16];MAX] = [&[];MAX];
            for (i,slot) in rows[..taps].iter_mut().enumerate() {
                let pos = ((kernel.start+i)%taps)*w;
                *slot = &self.rows[pos..pos+w];
            }
            // x86 uses high-word products except for the bottom two luma lines.
            let last = y+self.tail >= self.vertical.len();
            let head = if last { 0 } else { w/16*16 };
            for (i,out) in row[..head].as_chunks_mut::<16>().0.iter_mut().enumerate() {
                let mut sum = _mm256_set1_epi16(self.bias);
                for (src,&coeff) in rows[..taps].iter().zip(&kernel.coefficients) {
                    let [a,b] = &src.as_chunks::<8>().0.as_chunks::<2>().0[i];
                    let x = _mm256_set_m128i(bare::simd::shorts(b), bare::simd::shorts(a));
                    sum = _mm256_add_epi16(sum,_mm256_mulhi_epi16(x,_mm256_set1_epi16(coeff)));
                }
                let v = _mm256_srai_epi16::<3>(sum);
                let packed = _mm_packus_epi16(_mm256_castsi256_si128(v),_mm256_extracti128_si256::<1>(v));
                *out = bare::simd::bytes16(packed);
            }
            for (i,pixel) in row.iter_mut().enumerate().skip(head) {
                let mut sum = 0;
                for (src,&coeff) in rows[..taps].iter().zip(&kernel.coefficients) {
                    let p = src[i] as i32 * coeff as i32;
                    sum += if last { p } else { p>>16 };
                }
                *pixel = clamp(if last { (sum+(1<<18))>>19 } else { (sum+self.bias as i32)>>3 });
            }
        }
    }
}
