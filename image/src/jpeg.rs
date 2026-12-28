// Baseline JPEG (T.81, Annexes A, B, F and K) with JFIF 1.01 density.
use super::*;
use core::arch::x86_64::*;
use alloc::collections::BinaryHeap;
use core::cmp::Reverse;
use transform::Image;

pub enum Input { File(png::Png,[usize;4]), Pixels(Image) }

const ORDER: [usize;64] = [
    0,1,8,16,9,2,3,10,17,24,32,25,18,11,4,5,12,19,26,33,40,48,41,34,27,20,13,6,7,14,21,28,
    35,42,49,56,57,50,43,36,29,22,15,23,30,37,44,51,58,59,52,45,38,31,39,46,53,60,61,54,47,55,62,63,
];
const BASE: [[u8;64];2] = [
    [16,11,10,16,24,40,51,61,12,12,14,19,26,58,60,55,14,13,16,24,40,57,69,56,14,17,22,29,51,87,80,62,
     18,22,37,56,68,109,103,77,24,35,55,64,81,104,113,92,49,64,78,87,103,121,120,101,72,92,95,98,112,100,103,99],
    [17,18,24,47,99,99,99,99,18,21,26,66,99,99,99,99,24,26,56,99,99,99,99,99,47,66,99,99,99,99,99,99,
     99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99],
];
type Block = [i32;64];

struct Quant { table: [u8;64], bias: Block, inverse: Block, shift: Block }

impl Quant {
    fn new(id: usize, q: usize) -> Self {
        let mul = if q < 50 { 5000/q } else { 200-2*q };
        let table = BASE[id].map(|v| ((v as usize*mul+50)/100).clamp(1,255) as u8);
        // Fold the Arai-Agui-Nakajima transform scale into quantization.
        let scale = [1.0,1.3870398453,1.3065629649,1.1758756024,1.0,0.7856949584,0.5411961001,0.2758993793];
        let divisor = core::array::from_fn(|i| {
            let v = table[i] as i32;
            if q > 90 { v*8 } else {
                let gain = (scale[i/8]*scale[i%8]*16384.0 + 0.5) as i32;
                (v*gain+1024)>>11
            }
        });
        let bias = divisor.map(|v| v/2);
        // Exact reciprocal division for positive 15-bit magnitudes.
        let shift = divisor.map(|v| v.ilog2() as i32 + 16);
        let inverse = core::array::from_fn(|k| (1u32<<shift[k]).div_ceil(divisor[k] as u32) as i32);
        Self { table, bias, inverse, shift }
    }

    #[inline(always)]
    fn at(&self, k: usize, x: i32) -> i32 {
        let v = x.abs() + self.bias[k];
        let n = ((v as u32*self.inverse[k] as u32) >> self.shift[k]) as i32;
        if x < 0 { -n } else { n }
    }
}

#[target_feature(enable = "avx2")]
fn dct<const FAST: bool, const SHIFT: i32>(mut p: [__m128i;8]) -> [__m128i;8] {
    // Transpose to transform the eight rows in parallel.
    for i in [0,2,4,6] {
        (p[i],p[i+1]) = (_mm_unpacklo_epi16(p[i],p[i+1]),_mm_unpackhi_epi16(p[i],p[i+1]));
    }
    for i in [0,4] {
        let (a,b,c,d) = (p[i],p[i+1],p[i+2],p[i+3]);
        p[i] = _mm_unpacklo_epi32(a,c);
        p[i+1] = _mm_unpackhi_epi32(a,c);
        p[i+2] = _mm_unpacklo_epi32(b,d);
        p[i+3] = _mm_unpackhi_epi32(b,d);
    }
    let q = p;
    for i in 0..4 {
        let (a,b) = (q[i],q[i+4]);
        p[2*i] = _mm_unpacklo_epi64(a,b);
        p[2*i+1] = _mm_unpackhi_epi64(a,b);
    }
    let [a,b,c,d,e,f,g,h] = p;
    let add = |u,v| _mm_add_epi16(u,v);
    let sub = |u,v| _mm_sub_epi16(u,v);
    let (r,s,t,u) = (add(a,h),add(b,g),add(c,f),add(d,e));
    let (a,b,c,d) = (sub(a,h),sub(b,g),sub(c,f),sub(d,e));
    let (dc,m,x,y) = (add(add(r,u),add(s,t)),sub(add(r,u),add(s,t)),sub(r,u),sub(s,t));
    if FAST {
        let scale = |v,k:i16| {
            let t = _mm_mulhi_epi16(v,_mm_set1_epi16(k.wrapping_mul(256)));
            if k > 127 { add(v,t) } else { t }
        };
        let z = scale(add(x,y),181);
        let rot = scale(sub(add(c,d),add(a,b)),98);
        let p = add(scale(add(c,d),139),rot);
        let q = add(scale(add(a,b),334),rot);
        let f = scale(add(b,c),181);
        [dc,add(add(a,f),q),add(x,z),sub(sub(a,f),p),m,add(sub(a,f),p),sub(x,z),sub(add(a,f),q)]
    } else {
        // Q13 cosine matrix measured from single-axis Q100 blocks.
        let pair = |u,v| _mm256_set_m128i(_mm_unpackhi_epi16(u,v),_mm_unpacklo_epi16(u,v));
        let mul = |v,k:i16,l:i16| _mm256_madd_epi16(v,_mm256_set1_epi32(k as u16 as i32 | (l as i32)<<16));
        let round = |v| {
            let s = _mm256_srai_epi32::<SHIFT>(_mm256_add_epi32(v,_mm256_set1_epi32(1<<(SHIFT-1))));
            _mm_packs_epi32(_mm256_castsi256_si128(s),_mm256_extracti128_si256::<1>(s))
        };
        let even = |v| if SHIFT == 11 { _mm_slli_epi16::<2>(v) } else { _mm_srai_epi16::<2>(add(v,_mm_set1_epi16(2))) };
        let odd = |j,k,l,m| round(_mm256_add_epi32(mul(pair(a,b),j,k),mul(pair(c,d),l,m)));
        [even(dc),odd(11363,9633,6437,2260),round(mul(pair(x,y),10703,4433)),odd(9633,-2259,-11362,-6436),
            even(m),odd(6437,-11362,2261,9633),round(mul(pair(x,y),4433,-10704)),odd(2260,-6436,9633,-11363)]
    }
}

#[target_feature(enable = "avx2")]
fn transform<const FAST: bool>(src: &[i16;64], q: &Quant) -> Block {
    let rows = core::array::from_fn(|i| bare::simd::shorts(&src.as_chunks::<8>().0[i]));
    let values = dct::<FAST,15>(dct::<FAST,11>(rows));
    let mut block = [0;64];
    for (i,row) in values.into_iter().enumerate() {
        let v = _mm256_cvtepi16_epi32(row);
        let load = |data: &[i32;64]| {
            let [a,b,c,d,e,f,g,h] = data.as_chunks::<8>().0[i];
            _mm256_setr_epi32(a,b,c,d,e,f,g,h)
        };
        let num = _mm256_add_epi32(_mm256_abs_epi32(v),load(&q.bias));
        let product = _mm256_mullo_epi32(num,load(&q.inverse));
        let n = _mm256_sign_epi32(_mm256_srlv_epi32(product,load(&q.shift)),v);
        block.as_chunks_mut::<8>().0[i] = [
            _mm256_extract_epi32::<0>(n), _mm256_extract_epi32::<1>(n),
            _mm256_extract_epi32::<2>(n), _mm256_extract_epi32::<3>(n),
            _mm256_extract_epi32::<4>(n), _mm256_extract_epi32::<5>(n),
            _mm256_extract_epi32::<6>(n), _mm256_extract_epi32::<7>(n),
        ];
    }
    block
}

struct Scan {
    freq: [[u32;257];4],
    tokens: Vec<u32>,
    prev: [i32;3],
}

impl Scan {
    #[inline]
    fn symbol(&mut self, table: usize, run: usize, value: i32) {
        let bits = 32-value.unsigned_abs().leading_zeros();
        let id = (run<<4) + bits as usize;
        self.freq[table][id] += 1;
        let payload = (value-(value<0) as i32) as u32 & ((1<<bits)-1);
        self.tokens.push(((table*256+id) as u32)<<16 | payload);
    }
    fn dc(&mut self, channel: usize, value: i32) {
        let table = if channel == 0 { 0 } else { 2 };
        self.symbol(table,0,value-self.prev[channel]);
        self.prev[channel] = value;
    }
    fn emit(&mut self, channel: usize, block: &Block) {
        let table = if channel == 0 { 0 } else { 2 };
        self.dc(channel,block[0]);
        let mut run = 0;
        for &k in &ORDER[1..] {
            if block[k] == 0 { run += 1; continue; }
            while run >= 16 { self.symbol(table+1,15,0); run -= 16; }
            self.symbol(table+1,run,block[k]);
            run = 0;
        }
        if run != 0 { self.symbol(table+1,0,0); }
    }
}

#[target_feature(enable = "avx2")]
fn planes<const N: usize>(band: &[Pixel], w: usize, h: usize, x: usize, gray: bool) -> [[i16;64];6] {
    let mut blocks = [[0;64];6];
    let last = N/8*(N/8);
    for j in 0..N {
        let start = j.min(h-1)*w+x;
        let row = &band[start..start+(w-x).min(N)];
        let mut short;
        let values = if row.len() == N { row } else {
            short = [row[row.len()-1];N];
            short[..row.len()].copy_from_slice(row);
            &short
        };
        let values: &[Pixel;N] = values.try_into().unwrap();
        for i in 0..N {
            let [r,g,b,_] = values[i].map(|v| ((v as u32+128)/257) as i32);
            let at = j%8*8+i%8;
            if gray { blocks[0][at] = r as i16-128; continue; }
            blocks[j/8*(N/8)+i/8][at] = ((19595*r+38470*g+7471*b+32768)>>16) as i16-128;
            let offset = if N == 8 { at } else { j/2*8+i/2 };
            blocks[last][offset] += ((-11059*r-21709*g+32768*b+32767)>>16) as i16;
            blocks[last+1][offset] += ((32768*r-27439*g-5329*b+32767)>>16) as i16;
        }
    }
    if N == 16 {
        let rows = h.div_ceil(2);
        for plane in &mut blocks[4..] {
            for (i,v) in plane.iter_mut().enumerate() { *v = (*v+1+(i&1) as i16)>>2; }
            for j in rows..8 { plane.copy_within((j-1)*8..j*8,j*8); }
        }
    }
    blocks
}

fn scan<const N: usize, const FAST: bool>(input: &Input, w: usize, h: usize, gray: bool, q: &[Quant;2]) -> Option<(Scan,bool)> {
    if !rt::has(1) { return None; }
    #[expect(unsafe_code, reason = "AVX2 checked before dispatch")]
    unsafe { scan_avx::<N,FAST>(input,w,h,gray,q) }
}

#[target_feature(enable = "avx2")]
fn scan_avx<const N: usize, const FAST: bool>(input: &Input, w: usize, h: usize, gray: bool, q: &[Quant;2]) -> Option<(Scan,bool)> {
    let count = if gray { 1 } else if N == 8 { 3 } else { 6 };
    let mut scan = Scan { freq: [[0;257];4], tokens: Vec::new(), prev: [0;3] };
    scan.tokens.try_reserve_exact(w.div_ceil(N)*h.div_ceil(N)*count*64).ok()?;
    let mut color = matches!(input,Input::Pixels(_));
    let mut feed = |band: &[Pixel]| {
        let rows = band.len()/w;
        if !gray && !color { color = !band.iter().all(encode::gray); }
        for x in (0..w).step_by(N) {
            let blocks = planes::<N>(band,w,rows,x,gray);
            for (k,src) in blocks[..count].iter().enumerate() {
                let c = k.saturating_sub(if N == 16 { 3 } else { 0 });
                if c == 0 && (x+8*(k%2) >= w || 8*(k/2) >= rows) {
                    scan.symbol(0,0,0);
                    scan.symbol(1,0,0);
                } else if src.iter().all(|p| *p == src[0]) {
                    scan.dc(c,q[c.min(1)].at(0,src[0] as i32*64));
                    scan.symbol(if c == 0 { 1 } else { 3 },0,0);
                } else {
                    scan.emit(c,&transform::<FAST>(src,&q[c.min(1)]));
                }
            }
        }
    };
    match input {
        Input::Pixels(image) => for band in image.pixels.chunks(w*N) { feed(band); },
        Input::File(p,area) => {
            let mut buf = transform::allocate(w,N,[0;4])?;
            p.bands(*area,&mut buf,w,&mut feed)?;
        }
    }
    Some((scan,color))
}

fn segment(out: &mut Vec<u8>, marker: u8, data: &[u8]) {
    out.extend([255,marker]);
    out.extend(((data.len()+2) as u16).to_be_bytes());
    out.extend_from_slice(data);
}

type Code = (u32,u32);

// The extra symbol reserves the all-ones padding code. Prefer higher symbols on ties.
fn huffman(out: &mut Vec<u8>, table: usize, freq: &mut [u32;257], codes: &mut [Code]) -> Option<()> {
    let mut heap = BinaryHeap::new();
    let mut parent = [0;514];
    let mut node = 257;
    freq[256] = 1;
    for (i,&n) in freq.iter().enumerate() {
        if n != 0 { heap.push((Reverse(n),i,i)); }
    }
    while heap.len() > 1 {
        let (Reverse(a),id,x) = heap.pop()?;
        let (Reverse(b),_,y) = heap.pop()?;
        parent[x] = node;
        parent[y] = node;
        heap.push((Reverse(a+b),id,node));
        node += 1;
    }
    let mut count = [0u16;257];
    let mut symbols = Vec::new();
    for (i,&n) in freq.iter().enumerate() {
        if n == 0 { continue; }
        let (mut p,mut len) = (i,0);
        while parent[p] != 0 { p = parent[p]; len += 1; }
        count[len] += 1;
        if i != 256 { symbols.push((len as u8,i as u8)); }
    }
    symbols.sort_unstable();
    for i in (17..count.len()).rev() {
        while count[i] != 0 {
            let j = count[..i-1].iter().rposition(|&n| n != 0)?;
            count[i] -= 2;
            count[i-1] += 1;
            count[j] -= 1;
            count[j+1] += 2;
        }
    }
    count[count.iter().rposition(|&n| n != 0)?] -= 1;
    let mut data = vec![[0,16,1,17][table]];
    data.extend(count[1..17].iter().map(|&n| n as u8));
    let mut symbols = symbols.into_iter();
    let mut code = 0;
    for (len,&n) in count.iter().enumerate().take(17).skip(1) {
        code <<= 1;
        for _ in 0..n {
            let (_,id) = symbols.next()?;
            let bits = (id&15) as u32;
            codes[id as usize] = (code<<bits,len as u32+bits);
            data.push(id);
            code += 1;
        }
    }
    segment(out,196,&data);
    Some(())
}

fn density(phys: Option<[u8;9]>) -> [u8;5] {
    let default = [0,0,1,0,1];
    let mut data = default;
    if let Some(p) = phys {
        data[0] = p[8]*2;
        for (v,s) in data[1..].as_chunks_mut::<2>().0.iter_mut().zip(p[..8].as_chunks::<4>().0) {
            let n = u32::from_be_bytes(*s) / if p[8] == 1 { 100 } else { 1 };
            if !(1..32767).contains(&n) { return default; }
            *v = (n as u16).to_be_bytes();
        }
    }
    data
}

pub fn encode(input: Input, quality: usize) -> Option<Vec<u8>> {
    let (w,h,phys,mut gray) = match &input {
        Input::File(p,[_,_,w,h]) => (*w,*h,p.phys,p.gray()),
        Input::Pixels(p) => (p.w,p.h,p.phys,!p.hdri.color && p.pixels.iter().all(encode::gray)),
    };
    let q = [Quant::new(0,quality),Quant::new(1,quality)];
    // Only an RGB file with no colored pixels needs another pass.
    let (mut scan,sub) = loop {
        let sub = !gray && quality < 90;
        let (scan,color) = if sub { scan::<16,true>(&input,w,h,gray,&q) }
            else if quality <= 90 { scan::<8,true>(&input,w,h,gray,&q) }
            else { scan::<8,false>(&input,w,h,gray,&q) }?;
        if gray || color { break (scan,sub); }
        gray = true;
    };
    drop(input);
    let tables = if gray { 1 } else { 2 };
    let mut out = vec![255,216];
    let mut jfif = *b"JFIF\0\x01\x01\0\0\0\0\0\0\0";
    jfif[7..12].copy_from_slice(&density(phys));
    segment(&mut out,224,&jfif);
    for (i,t) in q[..tables].iter().enumerate() {
        let mut data = [0;65];
        data[0] = i as u8;
        for (v,k) in data[1..].iter_mut().zip(ORDER) { *v = t.table[k]; }
        segment(&mut out,219,&data);
    }
    let mut frame = [8,0,0,0,0,if gray { 1 } else { 3 },1,if sub { 34 } else { 17 },0,2,17,1,3,17,1];
    frame[1..3].copy_from_slice(&(h as u16).to_be_bytes());
    frame[3..5].copy_from_slice(&(w as u16).to_be_bytes());
    segment(&mut out,192,&frame[..if gray { 9 } else { 15 }]);
    let mut codes = [(0,0);1024];
    for i in 0..tables*2 { huffman(&mut out,i,&mut scan.freq[i],&mut codes[i*256..])?; }
    segment(&mut out,218,if gray { &[1,1,0,0,63,0] } else { &[3,1,0,2,17,3,17,0,63,0] });
    let (mut buf,mut used) = (0u64,0);
    out.try_reserve(scan.tokens.len()).ok()?;
    for token in scan.tokens.into_iter().chain([1024<<16]) {
        let (code,len) = if token == 1024<<16 { (127,7) } else { codes[(token>>16) as usize] };
        buf = (buf<<len) | (code | (token&65535)) as u64;
        used += len;
        while used >= 8 {
            used -= 8;
            let byte = (buf>>used) as u8;
            out.push(byte);
            if byte == 255 { out.push(0); }
        }
    }
    out.extend([255,217]);
    Some(out)
}
