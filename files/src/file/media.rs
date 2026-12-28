use super::*;

fn simple(d: &mut Vec<u8>, label: &str, mime: &'static str, ext: &'static str) -> Kind {
    d.extend(label.as_bytes());
    Kind(mime, ext, "UNKNUNKN")
}

pub(super) fn identify(file: &Input, b: &[u8], size: usize, o: &Opt, enc: text::Encoding, d: &mut Vec<u8>) -> Option<Kind> {
    let k = if b.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") { images::png(b, d)? }
    else if b.starts_with(b"GIF8") { images::gif(b, d) }
    else if b.starts_with(b"\xff\xd8\xff") && b.len() >= 4 { images::jpeg(b, size, o, d)? }
    else if b.starts_with(b"BM") && le32(b, 14) == Some(40) { images::bmp(b, d)? }
    else if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") { images::tiff(b, o, d)? }
    else if b.starts_with(b"\0\0\x01\0") { images::icon(b, d)? }
    else if matches!(b, [b'P', b'4'..=b'6', ..]) { images::netpbm(b, d)? }
    else if b.starts_with(b"SQLite format 3\0") {
        if b.len() == size && b.len() % 2 == 0 && b[15..].iter().all(|&c| c == 0) {
            simple(d, "data", "application/octet-stream", "???")
        } else { structured::sqlite(b, d)? }
    }
    else if b.starts_with(b"fLaC") { flac(b, d)? }
    else if b.starts_with(b"OggS") { ogg(b, d)? }
    else if b.starts_with(b"ID3") || matches!(b, [255, 0xfa | 0xfb, ..]) { mp3(b, size, d)? }
    else if b.starts_with(b"\0\0") && b.get(4..8) == Some(b"ftyp") { iso(b, d)? }
    else if matches!(b, [0, 0 | 1, 1..=3 | 9..=11, ..]) && b.len() >= 18 && matches!(b[16], 1 | 8 | 15 | 16 | 24 | 32) {
        images::tga(b, size, d)?
    }
    else if b.starts_with(b"RIFF") { riff(b, d)? }
    else if b.starts_with(b"<svg") || b.starts_with(b"<?xml version=") && b.get(19..).is_some_and(|p| rt::memmem(&p[..p.len().min(4099)], b"<svg").is_some()) {
        simple(d, "SVG Scalable Vector Graphics image", "image/svg+xml", "svg")
    }
    else if svg_doctype(b) {
        simple(d, "SVG XML document", "image/svg+xml", "???")
    }
    else if b.starts_with(b"%PDF-") || b.starts_with(b"\n%PDF-") || b.starts_with(b"\xef\xbb\xbf%PDF-") { pdf(file, b, size, o, d)? }
    else if b.starts_with(b"#![") {
        if o.format & TYPE != 0 { return None; }
        simple(d, "Rust Source file", "text/plain", "rs")
    }
    else if b.starts_with(b"#!") && rt::memmem(&b[..b.len().min(8192)], b"\n#!").is_some() { return None; }
    else if b.starts_with(b"#!") && perl(b) { simple(d, "Perl script text executable", "text/x-perl", "???") }
    else if o.format == HUMAN && (b.starts_with(b"commit ") || b.starts_with(b"tree ")) {
        let off = if b[0] == b'c' { 7 } else { 5 };
        let id = b[off..].split(|&c| !c.is_ascii_digit() && !(b'a'..=b'f').contains(&c)).next()?;
        if id.is_empty() || id.len() > 64 { return None; }
        d.extend(b"Git "); d.extend(&b[..off]); d.extend(id);
        kind("text/plain")
    }
    else if b.starts_with(b"\0asm") {
        let component = le32(b, 4) == Some(0x1000d);
        d.extend(b"WebAssembly (wasm) binary");
        if let Some(v) = le32(b, 4).filter(|&v| v > 0 && v <= i32::MAX as usize) {
            put!(d, " version {v:#x}");
            if v == 1 { d.extend(b" (MVP module)"); }
            if component { d.extend(b" (component)"); }
        }
        if component { Kind("application/wasm", "wasm", "UNKNUNKN") } else { kind("application/octet-stream") }
    }
    else if b.starts_with(b"\xca\xfe\xba\xbe") {
        let v = be16(b, 6)?;
        let minor = be16(b, 4)?;
        if !(45..=70).contains(&v) { return None; }
        put!(d, "compiled Java class data, version {v}.{minor}");
        if minor == 0 && v > 45 { put!(d, " (Java {}{})", if v > 52 { "SE " } else { "1." }, v - 44); }
        Kind("application/x-java-applet", "class", "UNKNUNKN")
    }
    else if let Some(k) = archive::identify(file, b, size, o, d)? { k }
    else { return text::plain(b, size, o, enc, d); };
    if o.keep { return None; }
    Some(k)
}

fn perl(b: &[u8]) -> bool {
    let line = b[2..].split(|&c| c == b'\n').next().unwrap_or_default().trim_ascii_start();
    b.starts_with(b"#!/usr/bin/env perl") || b.starts_with(b"#! /usr/bin/env perl") || b[..b.len() - 1].ends_with(b"/bin/perl") ||
        line.split(u8::is_ascii_whitespace).next().is_some_and(|p| p.ends_with(b"/bin/perl") && b.len() > p.len() + 2)
}

fn svg_doctype(b: &[u8]) -> bool {
    let mut s = &b[..b.len().min(4109)];
    while let Some(i) = rt::memmem(s, b"<!") {
        s = &s[i + 2..];
        if s.get(..7).is_some_and(|p| p.eq_ignore_ascii_case(b"doctype")) && s.get(7).is_some_and(u8::is_ascii_whitespace) &&
            s[7..].trim_ascii_start().get(..3).is_some_and(|p| p.eq_ignore_ascii_case(b"svg")) { return true; }
    }
    false
}

fn pdf(file: &Input, b: &[u8], size: usize, o: &Opt, d: &mut Vec<u8>) -> Option<Kind> {
    let bom = b[0] == 0xef;
    let k = simple(d, "PDF document", "application/pdf", "pdf");
    if o.format != HUMAN { return Some(k); }
    if bom { d.extend(b" (UTF-8)"); }
    let at = if b[0] == b'%' { 5 } else { 6 };
    if let Some(&c) = b.get(at) {
        d.extend(b", version ");
        if c != 0 { d.push(c); }
        if let Some(&v) = b.get(at + 2) { d.push(b'.'); if v != 0 { d.push(v); } }
    }
    let mut block = Vec::new();
    let mut off = 8;
    while off + 6 <= size {
        let tail = if off == 8 { &b[8..] } else {
            file.read(off, (size - off).min(SAMPLE), &mut block)?;
            &block
        };
        if let Some(i) = rt::memmem(tail, b"/Count") {
            let from = &tail[i + 6..];
            let first = from[..from.len().min(8192)].iter().position(|c| matches!(c, b'1'..=b'9'))?;
            let n = from[first..].iter().take_while(|c| c.is_ascii_digit()).count();
            if n >= 100 || first + n == from.len() && off + tail.len() < size { return None; }
            d.extend(b", "); d.extend(&from[first..first+n]); d.extend(b" page(s)");
            break;
        }
        off += tail.len() - 5;
    }
    if let Some(tail) = b.get(8..) {
        if rt::memmem(&tail[..tail.len().min(531)], b"/Filter/FlateDecode/").is_some_and(|i| i < 512) { d.extend(b" (zip deflate encoded)"); }
    }
    Some(k)
}

fn riff(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    d.extend(b"RIFF (little-endian) data");
    match b.get(8..12)? {
        b"WEBP" => {
            let k = simple(d, ", WebP image", "image/webp", "webp");
            match b.get(12..16) {
                Some(b"VP8 ") if b.get(23..26) == Some(b"\x9d\x01\x2a") => {
                    let (w, h) = (le16(b, 26)?, le16(b, 28)?);
                    if w >= 16384 || h >= 16384 { return None; }
                    put!(d, ", VP8 encoding, {w}x{h}, Scaling: [none]x[none], YUV color, decoders should clamp");
                }
                Some(b"VP8L") if b.get(20) == Some(&47) => {
                    d.extend(b", lossless");
                    if b.get(23)? & 1 != 0 { d.extend(b", with alpha"); }
                }
                Some(b"VP8X") if le32(b, 16)? == 10 => {
                    for (bit, name) in [(2, "animated"), (4, "XMP metadata"), (8, "EXIF metadata"), (16, "with alpha"), (32, "ICC profile")] {
                        if b.get(20)? & bit != 0 { d.extend(b", "); d.extend(name.as_bytes()); }
                    }
                    if b.get(26)? == &0 && b.get(29)? == &0 {
                        put!(d, ", {}x{} ", le16(b, 24)? + 1, le16(b, 27)? + 1);
                    }
                }
                Some(_) => return None,
                _ => (),
            }
            Some(k)
        }
        b"WAVE" => {
            let k = simple(d, ", WAVE audio", "audio/x-wav", "wav/wave");
            if b.len() == 12 { return Some(k); }
            if b.get(12..16)? != b"fmt " || le32(b, 16)? != 16 || le16(b, 20)? != 1 { return None; }
            let (channels, hz, bits) = (le16(b, 22)?, le32(b, 24)?, le16(b, 34)?);
            if !(1..128).contains(&channels) || !(1..1000000).contains(&hz) || !(1..1024).contains(&bits) { return None; }
            put!(d, ", Microsoft PCM, {bits} bit, ");
            match channels { 1 => d.extend(b"mono"), 2 => d.extend(b"stereo"), n => put!(d, "{n} channels") }
            put!(d, " {hz} Hz");
            Some(k)
        }
        b"AVI " if b.len() == 12 => Some(simple(d, ", AVI", "video/x-msvideo", "avi/divx")),
        _ => None,
    }
}

fn iso(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    let brand = b.get(8..12)?;
    let (name, mime) = match brand {
        b"isom" => ("MP4 Base Media v1 [ISO 14496-12:2003]", "video/mp4"),
        b"iso2" => ("MP4 Base Media v2 [ISO 14496-12:2005]", "video/mp4"),
        b"iso4" => ("MP4 Base Media v4", "video/mp4"),
        b"mp41" => ("MP4 v1 [ISO 14496-1:ch13]", "video/mp4"),
        b"mp42" => ("MP4 v2 [ISO 14496-14]", "video/mp4"),
        b"qt  " => ("Apple QuickTime movie, Apple QuickTime (.MOV/QT)", "video/quicktime"),
        b"M4A " => ("Apple iTunes ALAC/AAC-LC (.M4A) Audio", "audio/x-m4a"),
        b"M4V " => ("Apple iTunes Video (.M4V) Video", "video/x-m4v"),
        b"heic" => ("HEIF Image HEVC Main or Main Still Picture Profile", "image/heic"),
        b"heix" => ("HEIF Image HEVC Main 10 Profile", "image/heic"),
        b"mif1" => ("HEIF Image", "image/heif"),
        b"avif" => ("AVIF Image", "image/avif"),
        b"avis" => ("AVIF Image Sequence", "image/avif"),
        _ => return None,
    };
    d.extend(b"ISO Media, ");
    Some(simple(d, name, mime, if brand.starts_with(b"iso") { "mp4" } else { "???" }))
}

fn flac(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    let k = simple(d, "FLAC audio bitstream data", "audio/flac", "???");
    let Some(&flags) = b.get(4) else { return Some(k) };
    if flags & 127 != 0 { d.extend(b", unknown version"); return Some(k); }
    if b.len() < 21 { return Some(k); }
    let bits = (be16(b, 20)? >> 4 & 31) + 1;
    if matches!(bits, 4 | 6 | 8 | 12 | 16 | 24) { put!(d, ", {bits} bit"); }
    match (b[20] >> 1 & 7) + 1 { 1 => d.extend(b", mono"), 2 => d.extend(b", stereo"), n => put!(d, ", {n} channels") }
    let hz = be32(b, 17)? >> 4 & 0xfffff;
    if matches!(hz, 11025 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000 | 64000 | 88200 | 96000 | 128000 | 176400 | 192000 | 256000 | 352800 | 384000) {
        put!(d, ", {}", hz / 1000);
        if hz % 1000 != 0 {
            put!(d, ".{:03}", hz % 1000);
            while d.last() == Some(&b'0') { d.pop(); }
        }
        d.extend(b" kHz");
    }
    if b[21] & 15 != 0 { d.extend(b", >4G samples"); }
    else if let Some(n) = be32(b, 22) {
        if n == 0 { d.extend(b", length unknown"); }
        else if n <= i32::MAX as usize { put!(d, ", {n} samples"); }
    }
    Some(k)
}

fn ogg(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    if b.get(4) != Some(&0) { return None; }
    d.extend(b"Ogg data");
    if b.len() <= 28 && b.get(5) == Some(&2) { return Some(kind("application/octet-stream")); }
    let packet = b.get(28..)?;
    if packet.starts_with(b"OpusHead") && b.get(36) == Some(&1) && b.get(46) == Some(&0) {
        d.extend(b", Opus audio, version 0.1, ");
        d.extend(match b[37] { 1 => "mono", 2 => "stereo", _ => return None }.as_bytes());
        let rate = le32(b, 40)?;
        if rate > 0 { put!(d, ", {rate} Hz (Input Sample Rate)"); }
    } else if packet.starts_with(b"\x01vorbis") && le32(b, 35)? == 0 {
        if rt::memmem(&b[..b.len().min(390)], b"libVorbis I").is_some() { return None; }
        d.extend(b", Vorbis audio, ");
        d.extend(match b[39] { 1 => "mono", 2 => "stereo", _ => return None }.as_bytes());
        put!(d, ", {} Hz", le32(b, 40)?);
        if !matches!(le32(b, 44)?, 0 | 0xffffffff) || !matches!(le32(b, 52)?, 0 | 0xffffffff) { return None; }
        let rate = le32(b, 48)?;
        if rate == 0 || rate == 0xffffffff { return None; }
        put!(d, ", ~{rate} bps");
    } else if packet.starts_with(b"\x80theora") { d.extend(b", Theora video"); return Some(kind("video/ogg")); }
    else if packet.starts_with(b"\x7fFLAC") { d.extend(b", FLAC audio"); }
    else { return None; }
    Some(kind("audio/ogg"))
}

fn mp3(mut b: &[u8], size: usize, d: &mut Vec<u8>) -> Option<Kind> {
    if b.starts_with(b"ID3") {
        if !matches!(b.get(3), Some(2..=4)) || b.get(4) != Some(&0) { return None; }
        put!(d, "Audio file with ID3 version 2.{}.0", b[3]);
        let flags = b.get(5).copied().unwrap_or(0);
        for (bit, label) in [(128, "unsynchronized frames"), (64, "extended header"), (32, "experimental"), (16, "footer present")] {
            if flags & bit != 0 { d.extend(b", "); d.extend(label.as_bytes()); }
        }
        if b.len() <= 10 { return Some(kind("application/octet-stream")); }
        let mut len = 0usize;
        for &c in &b[6..10] { if c >= 128 { return None; } len = len * 128 + c as usize; }
        if len + 10 >= size { return Some(kind("application/octet-stream")); }
        b = b.get(len + 10..)?;
        d.extend(b", contains: ");
    }
    if !matches!(b, [255, 0xfa | 0xfb, _, _, ..]) { return None; }
    let rate = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320].get((b[2] >> 4) as usize)?;
    if *rate == 0 { return None; }
    d.extend(b"MPEG ADTS, layer III, v1");
    let head = &b[2..b.len().min(105)];
    if rt::memmem(head, b"Xing").is_some() || rt::memmem(head, b"VBRI").is_some() { d.extend(b", variable bitrate"); }
    else { put!(d, ", {rate} kbps"); }
    d.extend([", 44.1 kHz", ", 48 kHz", ", 32 kHz", ""][(b[2] >> 2 & 3) as usize].as_bytes());
    d.extend([", Stereo", ", JntStereo", ", 2x Monaural", ", Monaural"][(b[3] >> 6) as usize].as_bytes());
    Some(kind("audio/mpeg"))
}
