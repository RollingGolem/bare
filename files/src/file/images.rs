use super::*;

pub(super) fn png(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    let anim = b.get(33..).and_then(|p| rt::memmem(&p[..p.len().min(16391)], b"\0\0\0\x08acTL")).map(|i| i + 41);
    if b.get(8..16)? != b"\0\0\0\rIHDR" { return None; }
    if anim.is_some() { d.extend(b"Animated "); }
    d.extend(b"PNG image data");
    // A short IHDR is interpreted as if padded with zeros.
    let mut h = [0; 13];
    let n = (b.len() - 16).min(h.len());
    h[..n].copy_from_slice(&b[16..16 + n]);
    put!(d, ", {} x {}, {}-bit", be32(&h, 0)? as i32, be32(&h, 4)? as i32, h[8]);
    d.extend(match h[9] {
        0 => " grayscale,", 2 => "/color RGB,", 3 => " colormap,", 4 => " gray+alpha,", 6 => "/color RGBA,", _ => "",
    }.as_bytes());
    if h[10] != 0 { d.extend(b" invalid compression,"); }
    if h[11] != 0 { d.extend(b" invalid filter method,"); }
    d.extend(match h[12] { 0 => " non-interlaced", 1 => " interlaced", _ => " invalid interlace method" }.as_bytes());
    if let Some(i) = anim {
        let (frames, repeats) = (be32(b, i)?, be32(b, i + 4)?);
        if frames > 0 { put!(d, ", {frames} frame{}", if frames == 1 { "" } else { "s" }); }
        if repeats == 0 { d.extend(b", play indefinitely"); }
        else { put!(d, ", {repeats} play{}", if repeats == 1 { "" } else { "s" }); }
        return Some(Kind("image/apng", "apng/png", "UNKNUNKN"));
    }
    Some(Kind("image/png", "png", "UNKNUNKN"))
}

pub(super) fn gif(b: &[u8], d: &mut Vec<u8>) -> Kind {
    d.extend(b"GIF image data");
    if matches!(b.get(4..6), Some(b"7a" | b"9a")) {
        d.extend(b", version 8"); d.extend(&b[4..6]); d.push(b',');
    }
    if let Some(w) = le16(b, 6).filter(|&n| n != 0) { put!(d, " {w} x"); }
    if let Some(h) = le16(b, 8).filter(|&n| n != 0) { put!(d, " {h}"); }
    Kind("image/gif", "gif", "8BIMGIFf")
}

pub(super) fn jpeg(b: &[u8], size: usize, o: &Opt, d: &mut Vec<u8>) -> Option<Kind> {
    let k = Kind("image/jpeg", "jpeg/jpg/jpe/jfif", "8BIMJPEG");
    if b[3] == 0xf7 { return None; }
    if o.format != HUMAN { return Some(k); }
    d.extend(b"JPEG image data");
    if b.get(6..10) == Some(b"Exif") {
        d.extend(b", Exif standard: [");
        tiff(b.get(12..)?, o, d)?;
        d.push(b']');
    }
    if b.get(6..10) == Some(b"JFIF") {
        if [11, 12, 18, 19].iter().any(|&i| b.get(i).is_some_and(|&n| n >= 128)) { return None; }
        d.extend(b", JFIF standard");
        if let Some(&major) = b.get(11) { put!(d, " {major}."); }
        if let Some(&minor) = b.get(12) { put!(d, "{minor:02}"); }
        d.extend(match b.get(13) { Some(0) => ", aspect ratio", Some(1) => ", resolution (DPI)", Some(2) => ", resolution (DPCM)", _ => "" }.as_bytes());
        if let Some(x) = be16(b, 14) { put!(d, ", density {x}x"); }
        if let Some(y) = be16(b, 16) { put!(d, "{y}"); }
        put!(d, ", segment length {}", be16(b, 4)?);
        if b.get(18) != Some(&0) {
            put!(d, ", thumbnail {}x", b.get(18).copied().unwrap_or(0));
            if let Some(&y) = b.get(19) { put!(d, "{y}"); }
        }
    }
    let Some(first) = be16(b, 4) else { return Some(k); };
    let mut pos = first + 4;
    for _ in 0..40 {
        if pos + 2 > size { return Some(k); }
        let p = b.get(pos..)?;
        let marker = be16(p, 0)?;
        if !matches!(marker, 0xffc0..=0xffc2 | 0xffc4 | 0xffd0..=0xffff) { return Some(k); }
        let n = be16(p, 2)?;
        if n < 2 { return None; }
        if (0xffc0..=0xffc2).contains(&marker) {
            let style = ["baseline", "extended sequential", "progressive"][marker - 0xffc0];
            put!(d, ", {style}, precision {}, {}x{}, components {}", p.get(4)?, be16(p, 7)?, be16(p, 5)?, p.get(9)?);
            return Some(k);
        }
        if marker == 0xffe1 && p.get(4..8) == Some(b"Exif") {
            d.extend(b", Exif Standard: [");
            tiff(p.get(10..)?, o, d)?;
            d.push(b']');
        }
        if marker == 0xfffe {
            let comment = p.get(4..n + 2)?;
            if comment.len() > 120 || !comment.iter().all(|&c| matches!(c, 32..=126)) { return None; }
            d.extend(b", comment: \""); d.extend(comment); d.push(b'"');
        }
        pos += n + 2;
    }
    None
}

pub(super) fn bmp(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    if le32(b, 14)? != 40 || le16(b, 26)? != 1 { return None; }
    let (w, h, compression) = (le32(b, 18)?, le32(b, 22)?, le32(b, 30)?);
    let ext = if w == 320 && h == 400 { "bmp/sys" } else if compression == 2 { "bmp/rle" }
        else if w < 64 && h < 64 { "bmp/ico" } else { "bmp" };
    put!(d, "PC bitmap, Windows 3.x format, {} x {} x {}", w as i32, h as i32, le16(b, 28)?);
    if compression > 0 { put!(d, ", {compression} compression"); }
    let (n, x, y, colors) = (le32(b, 34)?, le32(b, 38)?, le32(b, 42)?, le32(b, 50)?);
    if n != 0 { put!(d, ", image size {n}"); }
    if x != 0 { put!(d, ", resolution {} x {} px/m", x as i32, y as i32); }
    if colors != 0 { put!(d, ", {colors} important colors"); }
    put!(d, ", cbSize {}, bits offset {}", le32(b, 2)?, le32(b, 10)?);
    Some(Kind("image/bmp", ext, "????BMPp"))
}

pub(super) fn tga(b: &[u8], size: usize, d: &mut Vec<u8>) -> Option<Kind> {
    if b.len() != size || b.len() < 18 || b[0] != 0 || b[1] > 1 || b[7] >= 64 || !matches!(b[16], 1 | 8 | 15 | 16 | 24 | 32) ||
        b[17] & 0xc0 == 0xc0 || b[17] & 15 == 11 || b[16] == 1 && b[8..16] == [1; 8] { return None; }
    if let Some(i) = rt::memmem(b, b"TRUEVISION-XFILE.\0") {
        if i < 8 || b[i - 8..i] != [0; 8] { return None; }
    }
    let alpha = b[17] & 15;
    d.extend(b"Targa image data - ");
    d.extend(match b[2] {
        1 | 9 => "Map", 2 | 10 if alpha > 0 => "RGBA", 2 | 10 => "RGB", 3 | 11 => "Mono", _ => return None,
    }.as_bytes());
    if b[1] == 1 {
        let first = le16(b, 3)?;
        d.extend(b" (");
        if first != 0 { put!(d, "{first}-"); }
        put!(d, "{})", le16(b, 5)?);
    }
    if b[2] & 8 != 0 { d.extend(b" - RLE"); }
    let dim = |n| if n == 0 { 65536 } else { n };
    put!(d, " {} x {} x {}", dim(le16(b, 12)?), dim(le16(b, 14)?), b[16]);
    for n in [le16(b, 8)?, le16(b, 10)?] { if n != 0 { put!(d, " +{n}"); } }
    if alpha != 0 { put!(d, " - {alpha}-bit alpha"); }
    if b[17] & 32 != 0 { d.extend(b" - top"); }
    if b[17] & 16 != 0 { d.extend(b" - right"); }
    d.extend(match b[17] >> 6 { 1 => " - interleave", 2 => " - four way interleave", _ => "" }.as_bytes());
    Some(Kind("image/x-tga", "tga/tpic/icb/vda/vst", "????TPIC"))
}

pub(super) fn tiff(b: &[u8], o: &Opt, d: &mut Vec<u8>) -> Option<Kind> {
    if !matches!(b.get(..4), Some(b"II*\0" | b"MM\0*")) || b.get(8..10) == Some(b"CR") { return None; }
    let k = Kind("image/tiff", "tif/tiff", "UNKNUNKN");
    if o.format != HUMAN { return Some(k); }
    type Read = fn(&[u8], usize) -> Option<usize>;
    let (word, long): (Read, Read) = if b[0] == b'I' {
        d.extend(b"TIFF image data, little-endian");
        (le16, le32)
    } else {
        d.extend(b"TIFF image data, big-endian");
        (be16, be32)
    };
    let dir = b.get(long(b, 4)?..)?;
    let count = word(dir, 0)?;
    if count > 256 { return None; }
    put!(d, ", direntries={count}");
    for e in dir.get(2..2 + 12 * count)?.as_chunks::<12>().0 {
        let n = word(e, 8)?;
        match word(e, 0)? {
            0xfe | 0x10a | 0x111 | 0x13e | 0x13f | 0x211 | 0x213 | 0x214 | 0x8769 => (),
            0x100 if long(e, 4)? == 1 => put!(d, ", width={n}"),
            0x101 if long(e, 4)? == 1 => put!(d, ", height={n}"),
            0x102 => put!(d, ", bps={n}"),
            0x103 if long(e, 4)? == 1 => {
                let c = match n {
                    1 => "none", 2 => "huffman", 3 => "bi-level group 3", 4 => "bi-level group 4",
                    5 => "LZW", 6 => "JPEG (old)", 7 => "JPEG", 8 => "deflate",
                    0x8005 => "PackBits (Macintosh RLE)", 0x80b2 => "Deflate (PKZIP)", _ => return None,
                };
                put!(d, ", compression={c}");
            }
            0x106 => {
                let photo = ["WhiteIsZero", "BlackIsZero", "RGB", "RGB Palette", "Transparency Mask", "CMYK", "YCbCr"].get(n)?;
                put!(d, ", PhotometricInterpretation={photo}");
            }
            0x112 => {
                let position = match n { 1 => "upper-left", 3 => "lower-right", 6 => "upper-right", 8 => "lower-left", 9 => "undefined", _ => return None };
                put!(d, ", orientation={position}");
            }
            0x11a => put!(d, ", xresolution={}", long(e, 8)?),
            0x11b => put!(d, ", yresolution={}", long(e, 8)?),
            0x128 => put!(d, ", resolutionunit={n}"),
            0x10d..=0x110 | 0x131 | 0x132 | 0x13c | 0x8298 => return None,
            0x8825 => d.extend(b", GPS-Data"),
            _ => break,
        }
    }
    Some(k)
}

pub(super) fn icon(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    let count = le16(b, 4)?;
    if !(1..=256).contains(&count) || !matches!(b.get(9)?, 0 | 255) || le32(b, 18)? != 6 + 16 * count { return None; }
    put!(d, "MS Windows icon resource - {count} icon{}", if count == 1 { "" } else { "s" });
    let dimension = |c: u8| if c == 0 { 256 } else { c as usize };
    for e in b[6..].as_chunks::<16>().0.iter().take(count.min(2)) {
        put!(d, ", {}x{}", dimension(e[0]), dimension(e[1]));
        if e[2] != 0 { put!(d, ", {} colors", e[2]); }
        let img = b.get(le32(e, 12)?..)?;
        if img.starts_with(b"\x89PNG\r\n\x1a\n") {
            d.extend(b" with  ");
            png(img, d)?;
        } else if le32(img, 0)? != 40 { return None; }
        let (planes, bits) = (le16(e, 4)?, le16(e, 6)?);
        if planes > 1 { put!(d, ", {planes} planes"); }
        if bits > 1 { put!(d, ", {bits} bits/pixel"); }
    }
    Some(Kind("image/vnd.microsoft.icon", "ico", "UNKNUNKN"))
}

pub(super) fn netpbm(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    let (what, mime, ext) = match b[1] {
        b'1' | b'4' => ("bitmap", "image/x-portable-bitmap", "pbm"),
        b'2' => ("greymap", "image/x-portable-graymap", "pgm"),
        b'5' => ("greymap", "image/x-portable-greymap", "pgm"),
        b'3' => ("pixmap", "image/x-portable-pixmap", "ppm"),
        b'6' => ("pixmap", "image/x-portable-pixmap", "ppm/pnm"),
        _ => return None,
    };
    if b.len() < 12 && b[1] == b'1' || !b.get(2)?.is_ascii_whitespace() { return None; }
    let mut rest = &b[3..];
    while rest.starts_with(b"#") {
        if b[1] == b'1' { return None; }
        rest = &rest[rt::memchr(rest, b'\n')? + 1..];
    }
    let w = rest.split(|c| !c.is_ascii_digit()).next()?;
    let h = rest[w.len()..].trim_ascii_start().split(|c| !c.is_ascii_digit()).next()?;
    if w.is_empty() || w.len() > 9 || h.is_empty() || h.len() > 9 || w == b"000000000" { return None; }
    d.extend(b"Netpbm image data, size = "); d.extend(w); d.extend(b" x "); d.extend(h);
    if b[1] > b'3' { d.extend(b", rawbits"); }
    d.extend(b", "); d.extend(what.as_bytes());
    Some(Kind(mime, ext, "UNKNUNKN"))
}
