use super::*;
use resize::Geometry;
use transform::{Image,number};

fn background(s: &[u8]) -> Option<Pixel> {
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

fn layout(n: usize, tile: Option<Arg>) -> Option<(usize,usize)> {
    let (mut cols,mut rows) = if let Some(t) = tile {
        let g = Geometry::parse(t)?;
        if g.flag != 0 { return None; }
        (g.x,g.y)
    } else { (0,n.isqrt()) };
    if cols == 0 { cols = n.div_ceil(rows); }
    if rows == 0 { rows = n.div_ceil(cols); }
    (n..=4096).contains(&(cols*rows)).then_some((cols,rows))
}

pub fn render(args: Args, crc: crc::Mode) -> Option<Image> {
    let (mut tile,mut geo,mut color) = (None,None,None);
    let mut files = Vec::new();
    let mut words = args.iter().copied();
    while let Some(a) = words.next() {
        match a {
            b"-tile" if tile.is_none() => tile = Some(words.next()?),
            b"-geometry" if geo.is_none() => geo = Some(words.next()?),
            b"-background" if color.is_none() => color = Some(background(words.next()?)?),
            _ if filename(a) => files.push(a),
            _ => return None,
        }
    }
    let bg = color.unwrap_or(WHITE);
    let geo = geo.unwrap_or(b"120x120>+4+3");
    if geo.is_empty() { return None; }
    let thumb = geo.contains(&b'+');
    let mut spec = geo.split(|&c| c == b'+');
    let size = spec.next()?;
    let (dx,dy) = match spec.next() { Some(x) => (number(x)?,number(spec.next()?)?), None => (0,0) };
    if spec.next().is_some() || thumb && !size.is_empty() && !size.contains(&b'x') { return None; }
    let inputs = transform::read(&files,crc)?;
    let (cols,rows) = layout(inputs.len(),tile)?;
    let mut dims: Vec<_> = inputs.iter().map(|p| (p.w,p.h)).collect();
    let (mut cw,mut ch) = (0,0);
    if !size.is_empty() {
        let g = Geometry::parse(size)?;
        if g.flag == b'%' { return None; }
        (cw,ch) = (g.x,g.y);
        for dim in &mut dims {
            *dim = g.dimensions(dim.0,dim.1);
            cw = cw.max(dim.0);
            ch = ch.max(dim.1);
        }
    }

    // A geometry with only spacing packs each row using the sizes seen so far.
    let (mut w,mut h,mut last) = (0,0,0);
    let mut positions = Vec::new();
    for row in 0..rows {
        let (mut x,mut height) = (0,ch);
        for col in 0..cols {
            if let Some(&(tw,th)) = dims.get(row*cols+col) {
                height = height.max(th);
                last = cw.max(tw);
                positions.push((x+dx+(last-tw)/2,h+dy+(height-th)/2));
            }
            x += last + 2*dx;
        }
        h += height + 2*dy;
        w = w.max(x);
    }
    let mut pixels = transform::allocate(w,h,bg)?;
    for ((p,(tw,th)),(x,y)) in inputs.into_iter().zip(dims).zip(positions) {
        let dest = &mut pixels[y*w+x..];
        if (tw,th) != (p.w,p.h) {
            resize::tile(&p,(tw,th),dest,w,bg,thumb)?;
        } else {
            p.decode([0,0,tw,th],dest,w)?;
            if p.alpha {
                for row in dest.chunks_mut(w).take(th) {
                    for v in &mut row[..tw] { *v = resize::over(v.map(f32::from),bg); }
                }
            }
        }
    }
    Some(Image { w,h,pixels, alpha: bg[3] != 65535, bg, chrm: true, page: [w,h,0,0], phys: None, dates: None, strip: false })
}
