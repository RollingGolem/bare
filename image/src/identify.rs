use super::*;
use png::Png;

fn bytes(n: i64) -> String {
    if n < 1_000_000 { return format!("{n}B"); }
    let s = format!("{:.*}", if n < 10_000_000 { 5 } else { 4 }, n as f64 / 1000.0 / 1000.0);
    format!("{}MB", s.trim_end_matches('0').trim_end_matches('.'))
}

fn resolution(p: Option<[u8;9]>, y: bool) -> String {
    let Some(data) = p else { return String::from("72"); };
    let i = if y { 4 } else { 0 };
    let n = u32::from_be_bytes(data[i..i+4].try_into().unwrap());
    if data[8] == 0 { return format!("{n}"); }
    let v = format!("{:.*}",18-n.ilog10() as usize,n as f64/100.0);
    String::from(v.trim_end_matches('0').trim_end_matches('.'))
}

fn format_image(out: &mut Vec<u8>, image: &Png, path: Arg, ping: bool, cmd: &[u8], mut fmt: &[u8]) -> Option<()> {
    let (w,h) = (image.w,image.h);
    let [pw,ph,x,y] = image.page;
    let (gray,alpha) = (image.gray(),image.alpha);
    let indexed = image.indexed();
    let pseudo = indexed && !(alpha && ping);
    let space = if gray { "Gray" } else { "sRGB" };
    let depth = if ping { image.bits.max(8) } else { image.bits };
    let name = cli::base(path);
    let (stem,ext) = (&name[..name.len()-4], &name[name.len()-3..]);
    let mut last = 0u8;
    while !fmt.is_empty() {
        let c = fmt[0];
        fmt = &fmt[1..];
        if c == b'\\' {
            let (&esc, tail) = fmt.split_first()?;
            fmt = tail;
            out.push(match esc { b'n' => b'\n', b'r' => b'\r', b't' | b'\\' => esc, _ => return None });
        } else if c == b'%' {
            let (&next, tail) = fmt.split_first()?;
            if last.is_ascii_digit() && next != b'%' { return None; }
            let key = if next == b'[' {
                let k = rt::memchr(tail, b']')?;
                if k < 2 { return None; }
                fmt = &tail[k+1..];
                &tail[..k]
            } else {
                let k = &fmt[..1];
                fmt = tail;
                k
            };
            let value;
            let mut digits = [0; 20];
            out.extend_from_slice(match key {
                b"%" => b"%",
                b"w" | b"width" => bare::num::digits(w as u64, &mut digits),
                b"h" | b"height" => bare::num::digits(h as u64, &mut digits),
                b"W" => bare::num::digits(pw as u64, &mut digits),
                b"H" => bare::num::digits(ph as u64, &mut digits),
                b"X" => { value = format!("+{x}"); value.as_bytes() },
                b"Y" => { value = format!("+{y}"); value.as_bytes() },
                b"O" => { value = format!("+{x}+{y}"); value.as_bytes() },
                b"P" | b"page" => { value = format!("{pw}x{ph}"); value.as_bytes() },
                b"g" => { value = format!("{pw}x{ph}+{x}+{y}"); value.as_bytes() },
                b"G" => { value = format!("{w}x{h}"); value.as_bytes() },
                b"n" => b"1",
                b"p" | b"s" | b"T" | b"scene" | b"quality" => b"0",
                b"z" | b"depth" => bare::num::digits(depth as u64, &mut digits),
                b"q" => b"16",
                b"m" | b"magick" => b"PNG",
                b"mime:type" => b"image/png",
                b"i" if cmd != b"identify" => b"",
                b"size" if cmd == b"magick" => b"0B",
                b"i" | b"M" => path,
                b"f" => name,
                b"t" | b"basename" => stem,
                b"e" | b"extension" => ext,
                b"d" | b"directory" => &path[..(path.len()-name.len()).saturating_sub(1)],
                b"b" | b"size" => { value = bytes(image.file.size); value.as_bytes() },
                b"B" => bare::num::digits(image.file.size as u64, &mut digits),
                b"colorspace" => space.as_bytes(),
                b"channels" => { value = format!("{}{} {}.0", if gray { "gray" } else { "srgb" }, if alpha { "a" } else { " " },
                    if gray { 1 } else { 3 } + alpha as u8 + pseudo as u8); value.as_bytes() },
                b"r" => { value = format!("{}Class {space} {}", if pseudo { "Pseudo" } else { "Direct" }, if alpha { "Alpha" } else { "" }); value.as_bytes() },
                b"A" => if alpha { b"Blend" } else { b"Undefined" },
                b"x" | b"y" => { value = resolution(image.phys,key == b"y"); value.as_bytes() },
                b"U" | b"units" => if image.phys.is_some_and(|p| p[8] == 1) { b"PixelsPerCentimeter" } else { b"Undefined" },
                b"opaque" if !alpha => b"True",
                b"opaque" if ping => b"False",
                b"type" if ping => if gray { b"Grayscale" } else if alpha { b"TrueColorAlpha" }
                    else if pseudo { b"Palette" } else { b"TrueColor" },
                b"orientation" => b"Undefined",
                b"compression" => b"Zip",
                b"png:IHDR.bit_depth" | b"png:IHDR.bit-depth-orig" => bare::num::digits(image.bits as u64, &mut digits),
                b"png:IHDR.color-type-orig" => bare::num::digits(image.kind as u64, &mut digits),
                b"png:IHDR.width,height" => { value = format!("{w}, {h}"); value.as_bytes() },
                _ => return None,
            });
            last = 0;
            continue;
        } else { out.push(c); }
        last = c;
    }
    Some(())
}

pub fn run(words: Args, cmd: &[u8], crc: crc::Mode) -> Option<Vec<u8>> {
    let info = cmd != b"identify";
    let (mut fmt, mut ping) = (None, None);
    let mut files = Vec::new();
    let mut args = words.iter().copied();
    while let Some(a) = args.next() {
        match a {
            b"-format" if (info || files.is_empty()) && fmt.is_none() => {
                let f = args.next()?.trim_ascii_start();
                if f.is_empty() || f.len() > 1024 || f[0] == b'@' { return None; }
                fmt = Some(f);
            }
            b"-ping" | b"+ping" if files.is_empty() && ping.is_none() => ping = Some(a == b"-ping"),
            _ if filename(a) => files.push(a),
            _ => return None,
        }
    }
    let ping = ping.unwrap_or(fmt.is_none());
    if files.is_empty() || info && (files.len() != 1 || fmt.is_none()) || !ping && fmt.is_none() { return None; }
    let mut out = Vec::new();
    for path in files {
        let start = if fmt.is_none() { sys::now(1) } else { sys::Timespec::default() };
        let png = Png::read(path, ping, crc)?;
        if !ping { png.decode([0;4], &mut [], 0)?; }
        if let Some(f) = fmt {
            format_image(&mut out, &png, path,ping,cmd,f)?;
        } else {
            let colors = match (png.kind, png.alpha, png.bits) {
                (0, false, b @ 1..=8) => 1 << b,
                (3, false, _) => png.palette.len(),
                _ => 0,
            };
            format_image(&mut out, &png, path,true,cmd,b"%i PNG %G %g %z-bit ")?;
            out.extend_from_slice(if png.gray() { b"Grayscale Gray " } else { b"sRGB " });
            if colors > 0 { out.extend(format!("{colors}c ").as_bytes()); }
            let end = sys::now(1);
            let ms = (end.sec-start.sec)*1000 + (end.nsec-start.nsec)/1_000_000;
            out.extend(format!("{} 0.000u {}:{:02}.{:03}\n", bytes(png.file.size), ms/60000, ms/1000%60, ms%1000).as_bytes());
        }
        if out.len() > 1 << 20 { return None; }
    }
    Some(out)
}
