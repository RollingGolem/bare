use super::*;
use png::Png;
use bare::path;

pub struct Image {
    pub w: usize, pub h: usize, pub pixels: Vec<Pixel>,
    pub hdri: resize::Hdri,
    pub alpha: bool, pub bg: Pixel, pub chrm: bool,
    pub page: [usize; 4], pub phys: Option<[u8;9]>, pub dates: Option<(i64,i64)>,
    pub wide: bool, pub time: bool, pub strip: bool,
}

pub fn number(s: &[u8]) -> Option<usize> {
    if s.is_empty() || s.len() > 5 || !s.iter().all(u8::is_ascii_digit) { return None; }
    let n = s.iter().fold(0, |n,&c| n*10 + (c-b'0') as usize);
    (n <= 32768).then_some(n)
}

pub fn background(s: &[u8]) -> Option<Pixel> {
    let mut c = [0;4];
    c[3] = 65535;
    match s {
        b"black" => {}
        b"white" => c = WHITE,
        b"none" | b"transparent" => c[3] = 0,
        b"gray" => c[..3].fill(126*257),
        b"grey" => c[..3].fill(190*257),
        b"gray50" | b"grey50" => c[..3].fill(127*257),
        b"red" => c[0] = 65535,
        b"blue" => c[2] = 65535,
        [b'#', rgb @ ..] if matches!(rgb.len(),3|6) => {
            let n = rgb.len()/3;
            for (v,b) in c.iter_mut().zip(rgb.chunks_exact(n)) {
                if !b.iter().all(u8::is_ascii_hexdigit) { return None; }
                let value = u8::from_str_radix(core::str::from_utf8(b).ok()?,16).ok()?;
                *v = value as u16 * if n == 1 { 4369 } else { 257 };
            }
        }
        _ => return None,
    }
    Some(c)
}

fn crop(geo: &[u8]) -> Option<[usize;4]> {
    let mut words = geo.split(|&c| c == b'+');
    let size = words.next()?;
    let i = rt::memchr(size, b'x')?;
    let (w,h) = (number(&size[..i])?,number(&size[i+1..])?);
    let (x,y) = (number(words.next()?)?,number(words.next()?)?);
    (words.next().is_none() && w > 0 && h > 0).then_some([x,y,w,h])
}

pub fn allocate(w: usize, h: usize, bg: Pixel) -> Option<Vec<Pixel>> {
    let len = w.checked_mul(h)?;
    if len == 0 || len > MAX_PIXELS || w > 32768 || h > 32768 { return None; }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, bg);
    Some(pixels)
}

pub fn read(files: Args, crc: crc::Mode) -> Option<Vec<Png>> {
    let (mut total,mut size) = (0,0);
    if files.is_empty() { return None; }
    let mut inputs = Vec::new();
    for &path in files {
        let p = Png::read(path, false, crc)?;
        total += p.w * p.h;
        size += p.file.size;
        if size > 96 << 20 || total > MAX_PIXELS || p.page != [p.w,p.h,0,0] { return None; }
        inputs.push(p);
    }
    Some(inputs)
}

fn render(mut args: Args, quality: Option<usize>, crc: crc::Mode) -> Option<Vec<u8>> {
    let strip = args.last().copied() == Some(b"-strip");
    if strip { args = &args[..args.len()-1]; }
    let reset = args.last().copied() == Some(b"+repage");
    if reset { args = &args[..args.len()-1]; }
    let (mut resize,mut color) = (None,None);
    let (files, rect, side) = match args {
        [path] if filename(path) => (args,None,false),
        [path, b"-resize", geo] if filename(path) => { resize = Some(*geo); (&args[..1], None, false) }
        [path, b"-crop", geo, b"+repage", b"-resize", size] if filename(path) => {
            resize = Some(*size);
            (&args[..1],Some(crop(geo)?),false)
        }
        [path, b"-crop", geo] if filename(path) => (&args[..1], Some(crop(geo)?), false),
        [files @ .., op @ (b"+append" | b"-append")] => {
            let files = match files {
                [b"-background", c, paths @ ..] | [paths @ .., b"-background", c] => {
                    color = Some(background(c)?);
                    paths
                }
                _ => files,
            };
            if files.len() < 2 { return None; }
            (files,None,op == b"+append")
        }
        _ => return None,
    };
    let inputs = read(files,crc)?;
    let (mut w,mut h) = (0,0);
    for p in &inputs {
        if side { w += p.w; h = h.max(p.h); } else { w = w.max(p.w); h += p.h; }
    }
    let first = &inputs[0];
    let mut page = first.page;
    if let Some([x,y,cw,ch]) = rect {
        w = cw.min(w.checked_sub(x)?);
        h = ch.min(h.checked_sub(y)?);
        page = [first.w,first.h,x,y];
    }
    if w*h == 0 { return None; }
    let area = [page[2],page[3],w,h];
    if let Some(size) = resize { (w,h) = resize::Geometry::parse(size)?.dimensions(w,h); }
    let changed = (w,h) != (area[2],area[3]);
    if let Some(q) = quality.filter(|_| inputs.len() == 1 && !changed) {
        return jpeg::encode(jpeg::Input::File(inputs.into_iter().next()?,area),q);
    }
    if reset || resize.is_some() { page = [w,h,0,0]; }
    let bg = color.unwrap_or(first.bg);
    let wide = inputs.iter().any(|p| p.bits == 16);
    let fill = if wide { bg } else { bg.map(|v| encode::scale(v) as u16*257) };
    let mut image = Image {
        w,h, pixels: allocate(w,h,fill)?, hdri: Default::default(), alpha: bg[3] != 65535 || inputs.iter().any(|p| p.alpha),
        bg, chrm: first.chrm || !encode::gray(&bg) || inputs.iter().any(|p| !p.gray()), page, phys: first.phys,
        dates: Some((first.file.ctime,first.file.mtime)), wide, time: first.time || changed || rect.is_some() || files.len()>1, strip,
    };
    if changed {
        resize::apply(first,area,&mut image)?;
        drop(inputs);
    } else {
        let mut at = 0;
        for p in inputs {
            let rect = if rect.is_some() { area } else { [0,0,p.w,p.h] };
            p.decode(rect,&mut image.pixels[at..],w)?;
            at += if side { p.w } else { p.h*w };
        }
    }
    if let Some(q) = quality { jpeg::encode(jpeg::Input::Pixels(image),q) } else { encode::png(&mut image,crc) }
}

// Keep output unnamed until the complete operation succeeds. Never replace a name.
pub fn run(words: Args, montage: bool, crc: crc::Mode) -> Option<()> {
    let (&dest,args) = words.split_last()?;
    if !filename(dest) { return None; }
    let ext = &dest[dest.iter().rposition(|&c| c == b'.')?..];
    let jpeg = ext.eq_ignore_ascii_case(b".jpg") || ext.eq_ignore_ascii_case(b".jpeg");
    if !jpeg && !ext.eq_ignore_ascii_case(b".png") || jpeg && montage { return None; }
    let (args,quality) = match args {
        [a @ .., b"-quality", n] if jpeg => (a,number(n)?),
        [b"-quality", n, a @ ..] if jpeg => (a,number(n)?),
        _ => (args,92),
    };
    if !(1..=100).contains(&quality) { return None; }
    let (dir,leaf) = (path::dir(dest),cli::base(dest));
    let base = fs::root(&[if dir.starts_with(b"/") { b"/" } else { b"." }]).ok()?;
    let dir = if matches!(dir,b"/" | b".") { base } else { base.source_dir(dir.strip_prefix(b"/").unwrap_or(dir),fs::PATH).ok()? };
    if !matches!(sys::stat_at(dir.0,&sys::cstr(leaf),false), Err(sys::ENOENT)) { return None; }
    let data = if montage { encode::png(&mut montage::render(args,crc)?,crc)? }
        else { render(args,jpeg.then_some(quality),crc)? };
    if !limits(1, data.len() as u64) { return None; }
    let tmp = fs::open(dir.0, b".", 0o20000000 | fs::DIRECTORY | sys::O_RDWR, 0o666).ok()?;
    sys::write_all(tmp.0,&data).ok()?;
    tmp.link(&dir,leaf).ok()?;
    if let Err(e) = tmp.finish() { cli::write_error(e); }
    Some(())
}
