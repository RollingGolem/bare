use super::*;

fn rgb(name: &str) -> Option<[u8;3]> {
    Some(match name {
        "black" => [0,0,0], "white" => [255,255,255], "red" => [255,0,0], "blue" => [0,0,255],
        "green" => [0,128,0], "lime" => [0,255,0], "yellow" => [255,255,0], "gray" => [128;3],
        "magenta" | "fuchsia" => [255,0,255], "cyan" | "aqua" => [0,255,255],
        _ => {
            let s = name.strip_prefix("0x").or_else(|| name.strip_prefix('#')).unwrap_or(name);
            if s.len() != 6 || !s.bytes().all(|c| c.is_ascii_hexdigit()) { return None; }
            let v = u32::from_str_radix(s,16).ok()?;
            [(v>>16) as u8,(v>>8) as u8,v as u8]
        }
    })
}

fn color(mut color: [u8;3],layout: Layout,frame: &mut [u8]) -> Option<()> {
    let pix = layout.pix;
    let [r,g,b] = color.map(i64::from);
    let y = 299*r + 587*g + 114*b;
    match pix {
        Pix::Y420 | Pix::Y422 | Pix::Y444 => {
            let round = |x:i64,d:i64| (x+d/2)/d;
            let samples = [16+round(219*y,255000), round(128*886*255 + 112*(1000*b-y),886*255),
                           round(128*701*255 + 112*(1000*r-y),701*255)];
            for (i,n) in samples.into_iter().enumerate() {
                let p = layout.plane(i);
                frame[p.start..p.end()].fill(n as u8);
            }
        }
        Pix::Gray => frame.fill(((y+500)/1000) as u8),
        Pix::Rgb | Pix::Rgba | Pix::Bgr | Pix::Bgra => {
            if matches!(pix,Pix::Bgr | Pix::Bgra) { color.swap(0,2); }
            for p in frame.chunks_exact_mut(pix.step()) {
                p[..3].copy_from_slice(&color);
                if p.len() == 4 { p[3] = 255; }
            }
        }
        _ => return None,
    }
    Some(())
}

pub(super) fn open(f: &File) -> Option<Source> {
    let (spec,fmt) = f.name.split_once(',').unwrap_or((f.name,""));
    if f.name.ends_with(',') || spec.ends_with('=') { return None; }
    let (name,opts) = spec.split_once('=').unwrap_or((spec,""));
    let pix = match name {
        "color" if fmt.is_empty() => Pix::Y420,
        "color" => Pix::parse(fmt.strip_prefix("format=")?)?,
        "testsrc" if fmt.is_empty() => Pix::Rgb,
        "rgbtestsrc" if fmt.is_empty() => Pix::Rgba,
        "yuvtestsrc" if fmt.is_empty() => Pix::Y444,
        _ => return None,
    };
    let (mut c,mut size,mut rate,mut t,mut units) = ([0;3],(320,240),Rate(25,1),None,1);
    for (i,part) in opts.split_terminator(':').enumerate() {
        let (k,v) = part.split_once('=').unwrap_or(("",part));
        if v.is_empty() { return None; }
        match k {
            "c" | "color" if name == "color" => c = rgb(v)?,
            "" if i == 0 && name == "color" => c = rgb(v)?,
            "s" | "size" => size = filter::size(v)?,
            "r" | "rate" => rate = Rate::parse(v)?,
            "d" | "duration" => t = Some(time(v)?),
            "n" | "decimals" if name == "testsrc" && number(v)? <= 3 => units = 10usize.pow(number(v)? as u32),
            _ => return None,
        }
    }
    if opts.ends_with(':') { return None; }
    let layout = Layout::new(size.0,size.1,pix)?;
    let mut src = Source::still(layout,rate,buffer(layout.len())?);
    match name {
        "color" => color(c,layout,&mut src.frame)?,
        "testsrc" => {
            bars(layout,&mut src.frame)?;
            src.frames = Frames::Pattern(units);
        }
        _ => ramp(layout,&mut src.frame),
    }
    src.aspect.ratio = (1,1);
    // A frame starts before the cutoff if its timestamp rounds below it in microseconds.
    let count = t.map_or(usize::MAX, |us| ((2*us).saturating_sub(1)*rate.0).div_ceil(rate.1*2_000_000));
    src.count = rate.window(f,count)?.len();
    Some(src)
}

fn ramp(Layout { w,h,pix }: Layout, frame: &mut [u8]) {
    let ramp: Vec<_> = (0..w).map(|x| (x*256/w) as u8).collect();
    if pix == Pix::Rgba {
        for (y,row) in frame.chunks_exact_mut(w*4).enumerate() {
            for (p,&v) in row.as_chunks_mut::<4>().0.iter_mut().zip(&ramp) {
                p[3*y/h] = v;
                p[3] = v;
            }
        }
    } else {
        frame.fill(128);
        for y in 0..h {
            let start = (3*y/h*h+y)*w;
            frame[start..start+w].copy_from_slice(&ramp);
        }
    }
}

fn bars(Layout { w,h,.. }: Layout, frame: &mut [u8]) -> Option<()> {
    if w < 8 || h < 4 || w%2 != 0 || h%2 != 0 || h < 13*(w/80) { return None; }
    let radius = (w+h)/4;
    for (y,row) in frame.chunks_exact_mut(w*3).enumerate() {
        let dy = y.abs_diff(h/2);
        for (x,p) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let dx = x.abs_diff(w/2);
            let mut c = 8*x/w;
            if dx*dx+dy*dy < radius*radius { c ^= 7; }
            *p = [1,2,4].map(|mask| if c&mask == 0 { 0 } else { 255 });
        }
    }
    Some(())
}

// Only the scrolling strip and the seconds display change between testsrc frames.
pub(super) fn draw(Layout { w,h,.. }: Layout, rate: Rate, n: usize, units: usize, frame: &mut [u8]) -> Option<()> {
    let band = (3*h/4)*w*3;
    let phase = n*rate.1*256/rate.0;
    for (x,p) in frame[band..band+w*3].as_chunks_mut::<3>().0.iter_mut().enumerate() {
        let hue = (phase + x*(1536/w) + x*(1536%w)/1536)%1536;
        let v = hue as u8;
        *p = [[255,v,0],[255-v,255,0],[0,255,v],[0,255-v,255],[v,0,255],[255,0,255-v]][hue/256];
    }
    for i in 1..=h/8 { frame.copy_within(band..band+3*w,band+i*3*w); }
    let scale = w/80;
    if scale == 0 { return Some(()); }
    let mut time = n*rate.1*units/rate.0;
    if time >= 100_000_000 { return None; }
    let mut right = w/2+32*scale;
    loop {
        let mask = [0x3f,0x06,0x5b,0x4f,0x66,0x6d,0x7d,0x07,0x7f,0x6f][time%10];
        right -= 8*scale;
        let top = (h-13*scale)/2;
        for y in 0..13 {
            let at = ((top+y*scale)*w+right)*3;
            for x in 0..8 {
                let bit = match (y,x) {
                    (0,1..=5) => 1, (6,1..=5) => 64, (12,1..=5) => 8,
                    (1..=5,0) => 32, (1..=5,6) => 2, (7..=11,0) => 16, (7..=11,6) => 4,
                    _ => 0,
                };
                let start = at+x*scale*3;
                frame[start..start+scale*3].fill(if mask&bit != 0 { 255 } else { 0 });
            }
            for i in 1..scale { frame.copy_within(at..at+24*scale,at+i*w*3); }
        }
        time /= 10;
        if time == 0 { return Some(()); }
    }
}
