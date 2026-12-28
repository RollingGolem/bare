use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Encoding { pub name: &'static str, pub mime: &'static str }
impl Encoding {
    pub(super) fn is_text(self) -> bool { self != BINARY }
}
const BINARY: Encoding = Encoding { name: "", mime: "binary" };
const ASCII: Encoding = Encoding { name: "ASCII", mime: "us-ascii" };
const UTF8: Encoding = Encoding { name: "Unicode text, UTF-8", mime: "utf-8" };
const BOM: Encoding = Encoding { name: "Unicode text, UTF-8 (with BOM)", mime: "utf-8" };
const UTF16: [Encoding; 2] = [
    Encoding { name: "Unicode text, UTF-16, little-endian", mime: "utf-16le" },
    Encoding { name: "Unicode text, UTF-16, big-endian", mime: "utf-16be" },
];
const UTF32: [Encoding; 2] = [
    Encoding { name: "Unicode text, UTF-32, little-endian", mime: "utf-32le" },
    Encoding { name: "Unicode text, UTF-32, big-endian", mime: "utf-32be" },
];
fn control(c: u8) -> bool { matches!(c, 0..=6 | 14..=25 | 28..=31 | 127) }
fn word(pair: &[u8], be: bool) -> u16 {
    if be { u16::from_be_bytes([pair[0], pair[1]]) } else { u16::from_le_bytes([pair[0], pair[1]]) }
}
fn valid_utf8(b: &[u8]) -> Option<&str> {
    match core::str::from_utf8(b) {
        Ok(s) => Some(s),
        Err(e) if e.error_len().is_none() => core::str::from_utf8(&b[..e.valid_up_to()]).ok(),
        _ => None,
    }
}
pub(super) fn encoding(b: &[u8]) -> Option<Encoding> {
    if b.starts_with(b"\xff\xfe\0\0") || b.starts_with(b"\0\0\xfe\xff") {
        let be = b[0] == 0;
        for &a in b[4..].as_chunks::<4>().0 {
            let c = if be { u32::from_be_bytes(a) } else { u32::from_le_bytes(a) };
            if c == 0xfffe || c < 128 && control(c as u8) { return Some(BINARY); }
        }
        return Some(UTF32[be as usize]);
    }
    if b.starts_with(b"\xff\xfe") || b.starts_with(b"\xfe\xff") {
        let be = b[0] == 0xfe;
        for c in char::decode_utf16(b[2..].as_chunks::<2>().0.iter().map(|p| word(p, be))) {
            let c = c.ok()? as u32;
            if matches!(c, 0xfffe | 0xffff | 0xfdd0..=0xfdef) || c < 128 && control(c as u8) { return None; }
        }
        return Some(UTF16[be as usize]);
    }
    let (mut high, mut extended) = (false, false);
    for &c in b {
        if control(c) {
            // A few ASCII controls can be printable in EBCDIC.
            if matches!(c, 5 | 21 | 22 | 127) && !b.iter().any(|&x| x < 64 && !matches!(x, 5 | 11..=13 | 21 | 22 | 37 | 39 | 47 | 63)) { return None; }
            return Some(BINARY);
        }
        if c >= 128 && c != 0x85 { high = true; extended |= c < 160; }
    }
    if !high {
        if b.len() > 4 && b.starts_with(b"+/v") && matches!(b[3], b'8' | b'9' | b'+' | b'/') { return None; }
        return Some(ASCII);
    }
    if let Some(s) = valid_utf8(b) {
        if !s.is_ascii() { return Some(if b.len() > 3 && b.starts_with(b"\xef\xbb\xbf") { BOM } else { UTF8 }); }
    }
    Some(if extended { Encoding { name: "Non-ISO extended-ASCII", mime: "unknown-8bit" } }
        else { Encoding { name: "ISO-8859", mime: "iso-8859-1" } })
}

fn details(mut b: &[u8], utf8: bool, d: &mut Vec<u8>) {
    let (mut crlf, mut cr, mut lf, mut nel, mut esc, mut bs, mut prev) = (false, false, false, false, false, false, false);
    let (mut line, mut max) = (0, 0);
    while !b.is_empty() {
        let (c, step) = if utf8 && b[0] >= 128 { locale::decode(b, 0, true) } else { (u32::from(b[0]), 1) };
        b = &b[step..];
        if prev { if c == 10 { crlf = true; } else { cr = true; } }
        else if c == 10 { lf = true; }
        prev = c == 13;
        nel |= c == 0x85;
        esc |= c == 27;
        bs |= c == 8;
        if matches!(c, 10 | 13 | 0x85) { line = 0; }
        else { line += 1; max = max.max(line); }
    }
    cr |= prev && !crlf;
    if max > 300 { put!(d, ", with very long lines ({max})"); }
    if crlf || cr || nel || !lf {
        d.extend(b", with");
        let mut any = false;
        for (has, label) in [(crlf, " CRLF"), (cr, " CR"), (lf, " LF"), (nel, " NEL")] {
            if has { if any { d.push(b','); } any = true; d.extend(label.as_bytes()); }
        }
        if !any { d.extend(b" no"); }
        d.extend(b" line terminators");
    }
    if esc { d.extend(b", with escape sequences"); }
    if bs { d.extend(b", with overstriking"); }
}

fn data(d: &mut Vec<u8>) -> Kind { d.extend(b"data"); kind("application/octet-stream") }
fn generic_binary(b: &[u8], size: usize) -> bool {
    if size != b.len() { return false; }
    if b.iter().all(|&c| c == 0) { return true; }
    if b.len() > 256 { return false; }
    if b.len() >= 18 && b[1] < 2 && (1..=33).contains(&b[2]) && matches!(b[16], 1 | 8 | 15 | 16 | 24 | 32) { return false; }
    // Short control sequences can themselves be executable or database magic.
    if b.len() <= 16 && b[0] <= 1 && b.iter().enumerate().all(|(i, &x)| i + b[0] as usize == x as usize) { return true; }
    if b.len() <= 6 && matches!(&b[..2], [0, 255] | [255, 0] | [0, 1] | [1, 2]) &&
        b[2..].iter().all(|&c| !(8..254).contains(&c)) { return true; }
    b.contains(&0) && b.iter().all(|&c| c == 0 || matches!(c, 7..=13 | 32..=126)) &&
        (b[0].is_ascii_lowercase() || b[0] == 0 && b[1].is_ascii_alphanumeric() ||
            b[0].is_ascii_alphanumeric() && b[1] == 0)
}

pub(super) fn plain(b: &[u8], size: usize, o: &Opt, mut enc: Encoding, d: &mut Vec<u8>) -> Option<Kind> {
    if b.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") || !o.no_soft && prefix::ambiguous(b) { return None; }
    if !o.no_soft && b.starts_with(b"#!") && b.len() > 2 && (!enc.is_text() || o.no_encoding) {
        if o.keep { return None; }
        let (k, _) = script(b, true, d)?;
        if o.format & TYPE != 0 && k.0 == "application/octet-stream" && (o.no_encoding || b.last() == Some(&0)) { return None; }
        return Some(k);
    }
    if !o.no_soft && starts(b, &[b"\xff\xfe\0\0", b"\0\0\xfe\xff"]) {
        if o.keep { return None; }
        d.extend(UTF32[(b[0] == 0) as usize].name.as_bytes());
        if !enc.is_text() && o.format & TYPE != 0 { return None; }
        return Some(kind(if o.no_text { "application/octet-stream" } else { "text/plain" }));
    }
    let was_text = enc.is_text();
    let mut n = size;
    if size == b.len() && b.last() == Some(&0) {
        let len = b.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
        if len <= 1 { n = 0; } else { n = len + usize::from(len % 2 == 1 && size % 2 == 0); }
        if n > 1 && n < size { enc = encoding(&b[..n.min(o.encoding)])?; }
    }
    if n < 2 || !enc.is_text() {
        if !o.no_soft && !generic_binary(b, size) { return None; }
        return Some(data(d));
    }
    let mut sample = &b[..n.min(o.encoding)];
    let mut converted = Vec::new();
    if UTF16.contains(&enc) {
        for p in sample[2..].as_chunks::<2>().0 {
            let c = word(p, enc == UTF16[1]);
            if (0xd800..=0xdfff).contains(&c) { return None; }
            locale::push_utf8(&mut converted, c as u32);
        }
        sample = &converted;
    } else if UTF32.contains(&enc) { return None; }
    else if enc.mime == "utf-8" {
        if enc == BOM { sample = &sample[3..]; }
        sample = valid_utf8(sample)?.as_bytes();
    }
    let (k, executable) = if o.no_soft { (kind("text/plain"), false) }
        else if matches!(sample, [b'P', b'1'..=b'3', ..]) { (images::netpbm(sample, d)?, false) }
        else if enc == BOM && sample.starts_with(b"<svg") {
            d.extend(b"SVG Scalable Vector Graphics image");
            (Kind("image/svg+xml", "svg", "UNKNUNKN"), false)
        }
        else { language(sample, was_text && !o.no_encoding, d)? };
    if o.no_text { d.clear(); return Some(data(d)); }
    if o.keep && !d.is_empty() { return None; }
    if !d.is_empty() { d.extend(b", "); }
    d.extend(enc.name.as_bytes()); d.extend(b" text");
    if executable { d.extend(b" executable"); }
    if o.format == HUMAN { details(sample, enc.mime == "utf-8" || UTF16.contains(&enc), d); }
    Some(k)
}

fn has(s: &[u8], part: &[u8]) -> bool { rt::memmem(s, part).is_some() }

fn script(b: &[u8], binary: bool, d: &mut Vec<u8>) -> Option<(Kind, bool)> {
    let raw = b[2..].split(|&c| matches!(c, 0 | 10 | 13)).next()?;
    if raw.len() > 125 || !raw.iter().all(|&c| c == b'\t' || matches!(c, 32..=126)) { return None; }
    let line = raw.trim_ascii_start();
    let env = line.strip_prefix(b"/usr/bin/env").filter(|s| !s.is_empty()).map(<[u8]>::trim_ascii_start);
    if line == b"/usr/bin/env" && b.len() > raw.len() + 2 || env == Some(b"") ||
        env.is_some() && raw != line && raw.strip_prefix(b" ") != Some(line) ||
        b.starts_with(b"#!/bin/sh\n# This script was generated using Makeself") { return None; }
    let command = env.or_else(|| line.strip_prefix(b"/bin/env ").map(<[u8]>::trim_ascii_start)).unwrap_or(line);
    let name = command.split(u8::is_ascii_whitespace).next()?;
    let ends = command.len() != name.len() || b.len() > raw.len() + 2 || raw.len() != line.len();
    let via_env = command.len() != line.len();
    let (dir, base) = name.split_at(if via_env { 0 } else { rt::memrchr(name, b'/').map_or(0, |i| i + 1) });
    let bin = dir == b"/bin/";
    let usr = dir == b"/usr/bin/";
    let standard = bin || usr || dir == b"/usr/local/bin/";
    let shell = match base {
        b"sh" if bin => "POSIX shell",
        b"ksh" if bin => "Korn shell",
        b"bash" if standard || dir == b"/usr/local/" || via_env && !binary => "Bourne-Again shell",
        _ if binary => "",
        b"ash" if standard => "Neil Brown's ash",
        b"dash" if bin || usr => "Dash shell",
        b"csh" if bin => "C shell",
        b"tcsh" if standard || dir == b"/usr/local/" => "Tenex C shell",
        b"zsh" if standard || env.is_some() => "Paul Falstad's zsh",
        b"fish" if standard && !bin || env.is_some() => "fish shell",
        _ => "",
    };
    let (label, mime) = if !shell.is_empty() && ends { (shell, "text/x-shellscript") }
    else if binary { ("", "application/octet-stream") }
    else if (starts(line, &[b"/usr/bin/python", b"/usr/local/bin/python"]) ||
        env.is_some() && command.starts_with(b"python")) && (ends || !line.ends_with(b"python")) { ("Python", "text/x-script.python") }
    else if starts(raw, &[b"/bin/node", b"/usr/bin/node", b"/usr/bin/env node"]) {
        d.extend(b"Node.js script executable");
        return Some((kind("text/javascript"), false));
    } else if starts(line, &[b"/usr/bin/ruby", b"/usr/local/bin/ruby"]) && (ends || !line.ends_with(b"ruby")) ||
        line.starts_with(b"/usr/bin/env ruby") { ("Ruby", "text/x-ruby") }
    else if starts(line, &[b"/usr/bin/php", b"/usr/local/bin/php"]) && (ends || !line.ends_with(b"php")) { ("PHP", "text/x-php") }
    else if line.starts_with(b"/usr/bin/env lua") { ("Lua", "text/x-lua") }
    else if starts(line, &[b"/usr/bin/wish", b"/usr/local/bin/wish", b"/usr/bin/env wish"]) && ends { ("Tcl/Tk", "text/x-tcl") }
    else if line.starts_with(b"/usr/bin/env tcl") || starts(line, &[b"/usr/bin/tcl", b"/usr/local/bin/tcl"]) &&
        (ends || !line.ends_with(b"tcl")) && !(ends && name == b"/usr/bin/tclsh") { ("Tcl", "text/x-tcl") }
    else if ends {
        match base {
            b"awk" if bin || usr => ("awk", "text/x-awk"),
            b"gawk" if standard => ("GNU awk", "text/x-gawk"),
            b"nawk" if standard => ("new awk", "text/x-nawk"),
            b"lua" if standard || via_env => ("Lua", "text/x-lua"),
            b"tclsh" if usr => ("Tcl/Tk", "text/x-tcl"),
            b"julia" if env.is_some() => { d.extend(b"Julia script executable"); return Some((kind("text/plain"), false)); }
            _ => ("", "text/plain"),
        }
    } else { ("", "text/plain") };
    if label.is_empty() {
        if starts(name, &[b"/nix/", b"/usr/libexec/", b"/command/"]) || starts(base, &[b"clj", b"clojure", b"pdmenu"]) ||
            matches!(cli::base(name), b"perl" | b"execlineb" | b"stap" | b"texlua" | b"luatex" | b"runghc" | b"runhaskell" | b"openrc-run" | b"rc" | b"Rscript" | b"raku" | b"wish" | b"ae") { return None; }
        let mut arg = env.unwrap_or(line);
        if env.is_some() && starts(arg, &[b"-S", b"-i", b"-0"]) { arg = &arg[2..]; }
        d.extend(b"a "); d.extend(arg.trim_ascii());
    } else { d.extend(label.as_bytes()); }
    d.extend(b" script");
    if binary { d.extend(b" executable (binary data)"); }
    Some((kind(mime), true))
}

// A generic shebang has lower priority than language-specific matches.
fn language(b: &[u8], text: bool, d: &mut Vec<u8>) -> Option<(Kind, bool)> {
    let s = &b[..b.len().min(8192)];
    let typst = || s.split(|&c| c == b'\n').any(|l| starts(l.trim_ascii_start(), &[b"#show", b"#let", b"#set"]));
    let mut shebang = None;
    if s.starts_with(b"#!") && s.len() > 2 {
        let k = script(s, false, d)?;
        if matches!(k.0.0, "text/x-script.python" | "text/x-ruby") && typst() { return None; }
        if k.0.0 != "text/plain" || !d.starts_with(b"a ") { return Some(k); }
        shebang = Some(k);
    }
    let start = &s[..s.len().min(1024)];
    if has(start, b"==") && (has(start, b"Author:") || has(start, b"Authors:") || has(start, b"\n..")) { return None; }
    if text && s.starts_with(b"\"\"\"") {
        if has(s, b"#include") || has(s, b"#define") || has(s, b"(function") || typst() || markup(s)?.is_some() { return None; }
        d.extend(b"Python script");
        return Some((kind("text/plain"), true));
    }
    if s.starts_with(b"FONT") || s.get(1..).is_some_and(|p| p.starts_with(b"FONT")) {
        d.extend(b"ASCII vfont");
        return Some((kind("text/plain"), false));
    }
    if text && starts(s, &[b"[KDE Desktop Entry]", b"# KDE Config File"]) {
        d.extend(if s[0] == b'#' { "KDE config file" } else { "KDE desktop entry" }.as_bytes());
        return Some((kind("application/x-kdelnk"), false));
    }
    let mut markup = if text || s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"<?php")) || starts(s, &[b"<?\n", b"<?\r"]) { markup(s)? } else { None };
    if markup.is_some() && starts(s, &[b"<?", b"<html", b"<HTML", b"<!DOCTYPE html", b"<!doctype html"]) {
        if typst() { return None; }
        let (name, mime) = markup.take()?;
        d.extend(name.as_bytes());
        return Some((kind(mime), false));
    }
    let (mut label, mut mime, ext) = source(b)?;
    if let Some((name, ty)) = markup {
        if !label.is_empty() { return None; }
        label = name; mime = ty;
    }
    if label.is_empty() {
        if let Some(pair) = shebang { return Some(pair); }
        if !ordinary(s) { return None; }
    }
    d.clear();
    d.extend(label.as_bytes());
    Some((Kind(mime, ext, "UNKNUNKN"), label == "Python script"))
}
fn markup(s: &[u8]) -> Option<Option<(&'static str, &'static str)>> {
    let s = &s[..s.len().min(4096)];
    if !s.contains(&b'<') { return Some(None); }
    if s.starts_with(b"<!--") && has(s, b"<!DOCTYPE html") && has(s, b"<html>") { return None; }
    if s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"<?xml")) {
        if [b"<xsl:".as_slice(), b"<urlset", b"<gnc-v2", b"<pef", b"<osm", b"<html", b"DOCTYPE html", b"DOCTYPE svg"].iter().any(|p| has(s, p)) { return None; }
        let xml = if starts(s, &[b"<?xml version=\"", b"<?xml version='"]) {
            match s.get(15..18)? { b"1.0" => "XML 1.0 document", b"1.1" => "XML 1.1 document", _ => return None }
        } else { "XML document" };
        return Some(Some((xml, "text/xml")));
    }
    if s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"<?php")) || starts(s, &[b"<?\n", b"<?\r"]) {
        return Some(Some(("PHP script", "text/x-php")));
    }
    let mut sgml = false;
    for tag in s.split(|&c| c == b'<').skip(1) {
        let head = &tag[..tag.len().min(16)];
        let prefix = |p: &[u8]| head.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
        if prefix(b"!doctype html") || prefix(b"a href=") ||
            [b"head".as_slice(), b"html", b"script", b"style", b"title", b"table"].iter().any(|p|
                prefix(p) && head.get(p.len()).is_some_and(|c| *c == b'>' || c.is_ascii_whitespace()))
        { return Some(Some(("HTML document", "text/html"))); }
        sgml |= prefix(b"!doctype") || prefix(b"!--");
    }
    Some(sgml.then_some(("exported SGML document", "text/plain")))
}
fn source(b: &[u8]) -> Option<(&'static str, &'static str, &'static str)> {
    let s = &b[..b.len().min(8192)];
    if s.iter().all(|c| c.is_ascii_digit() || c.is_ascii_whitespace()) { return Some(("", "text/plain", "???")); }
    if s.starts_with(b"--- ") && has(s, b"\n+++ ") && has(s, b"\n@@ ") {
        return Some(("unified diff output", "text/x-diff", "diff/patch/dif/pch/rej"));
    }
    if s.starts_with(b"diff ") { return Some(("diff output", "text/x-diff", "diff/patch")); }
    if s.starts_with(b"Index:") { return Some(("RCS/CVS diff output", "text/x-diff", "diff/patch")); }
    let (mut c, mut cpp, mut py, mut js, mut java, mut make, mut awk) = (false, false, false, false, false, false, false);
    let (mut cond, mut objective, mut m4, mut troff, mut bsd, mut namespace) = (false, false, false, false, false, false);
    let (mut asm, mut ruby, mut def, mut class) = (false, false, false, false);
    let pod = [b"=pod".as_slice(), b"=head1", b"=head2", b"=encoding"].iter().any(|p|
        rt::memmem(s, p).is_some_and(|i| i < 1024 && s.get(i + p.len()).is_some_and(u8::is_ascii_whitespace)));
    let first = &s[..s.len().min(4096)];
    let mut no_mime = false;
    if let Some(i) = rt::memmem(first, b"if __name__") {
        let t = &s[i..s.len().min(i + 75)];
        no_mime = has(t, b"'__main__'");
        py |= no_mime || has(t, b"\"__main__\"");
    }
    if let Some(i) = rt::memmem(first, b"def __init__") {
        if has(&s[i..s.len().min(i + 76)], b"self") { py = true; no_mime = false; }
    }
    if let Some(i) = rt::memmem(first, b"try:") {
        py |= has(&s[i..s.len().min(i + 4100)], b"finally:") ||
            s[i..].split(|&c| c == b'\n').any(|l| l.trim_ascii_start().starts_with(b"except") && l.ends_with(b":"));
    }
    if let Some(i) = rt::memmem(s, b"main(") {
        let tail = &s[i + 5..];
        java = has(&tail[..tail.len().min(64)], b"String");
        c = !java && tail.split(|&x| x == b')').skip(1).any(|p| p.trim_ascii_start().starts_with(b"{"));
    }
    let mut pos = 0;
    for (i, line) in s.split(|&c| c == b'\n').enumerate() {
        let at = pos;
        pos += line.len() + 1;
        let l = line.trim_ascii_start();
        if l.is_empty() { continue; }
        troff |= i < 20 && at < 1600 && line.len() >= 3 && line[0] == b'.' && line[1].is_ascii_alphabetic() &&
            line[2].is_ascii_alphanumeric() && matches!(line.get(3), None | Some(b' ' | b'\t'));
        asm |= l[0] == b'.' && line.len() - l.len() <= 50 && starts(l, &[b".asciiz", b".byte", b".even", b".globl", b".text", b".file", b".type"]);
        if starts(l, &[b"#show", b"#let", b"#set"]) { return Some(("Typst source", "text/vnd.typst", "typ")); }
        if line.starts_with(b"#") {
            let p = line[1..].trim_ascii_start();
            if at <= 2048 && line.starts_with(b"#define ") && has(s, b"_width ") { return None; }
            if line.starts_with(b"#include") && (has(p, b".typ\"") || has(p, b"\"@")) { return None; }
            cond |= starts(p, &[b"ifdef", b"ifndef"]);
            c |= line.starts_with(b"#include") && at + 8 < s.len() ||
                starts(p, &[b"pragma", b"define"]) && at + line.len() - p.len() + 6 < s.len() || cond && p == b"endif";
            objective |= line.strip_prefix(b"#import").is_some_and(|t| t.len() > t.trim_ascii_start().len() && starts(t.trim_ascii_start(), &[b"\"", b"<"]));
        }
        c |= starts(line, &[b"struct ", b"struct\t", b"union ", b"union\t"]) || starts(l, &[b"extern ", b"extern\t"]);
        if l.trim_ascii_end().ends_with(b";") && starts(l, &[b"char *", b"char*", b"double *", b"double*", b"float *", b"float*"]) { c = true; }
        cpp |= namespace && l.starts_with(b"{");
        namespace = false;
        if starts(line, &[b"namespace ", b"namespace\t"]) {
            let rest = line[9..].trim_ascii_start();
            let id = rest.split(|&c| c != b'_' && !c.is_ascii_alphabetic()).next()?;
            if (1..=20).contains(&id.len()) {
                let tail = rest[id.len()..].trim_ascii_start();
                cpp |= tail.starts_with(b"{");
                namespace = tail.is_empty();
            }
        }
        cpp |= starts(line, &[b"using namespace std;", b"using std::"]) && line.contains(&b';') ||
            l.starts_with(b"template") && l[8..].trim_ascii_start().starts_with(b"<") && l.trim_ascii_end().ends_with(b">") ||
            starts(l, &[b"virtual ", b"virtual\t"]) && matches!(l.trim_ascii_end().last(), Some(b'}' | b';')) ||
            matches!(l.trim_ascii_end(), b"public:" | b"private:" | b"protected:");
        if l.starts_with(b"class ") {
            cpp |= l.contains(&b'{') && (l.ends_with(b"}") || l.ends_with(b"};"));
            if let Some(def) = l.strip_suffix(b":").or_else(|| l.strip_suffix(b": pass")) {
                let name = def[6..].trim_ascii_end();
                let id = name.split(|&c| c == b'(').next()?;
                py |= l.len() == line.len() && !id.is_empty() && id.iter().all(|&c| c == b'_' || c.is_ascii_alphabetic()) &&
                    (name.len() == id.len() || name.ends_with(b")"));
            }
            if !cpp && !py && l.contains(&b'{') { return None; }
        }
        class |= starts(l, &[b"module ", b"class "]) && l.split(|&c| c == b' ').nth(1)?.first().is_some_and(u8::is_ascii_uppercase);
        if !def && line.len() - l.len() <= 50 && l.strip_prefix(b"def ").and_then(|p| p.trim_ascii_start().first()).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') {
            def = true;
            // The second regex is relative to the first function declaration.
            let off = at + line.len() - l.len() + 4;
            py |= b[off..b.len().min(off + 8192)].split(|&c| c == b'\n').any(|l| {
                let Some(head) = l.strip_suffix(b"):") else { return false };
                let Some(open) = rt::memrchr(head, b'(') else { return false };
                let args = &head[open + 1..];
                args.len() <= 255 && args.iter().all(|c| c.is_ascii_alphabetic() || b"*_, ".contains(c))
            });
        }
        ruby |= (def || class) && (l == b"end" || starts(l, &[b"end #", b"end ;"])) ||
            class && starts(l, &[b"end f", b"end i"]);
        if line.starts_with(b"import ") {
            java |= line.ends_with(b";");
            if let Some(i) = rt::memmem(line, b" as ") {
                py |= line[7..i.max(7)].iter().all(|&c| c == b'_' || c.is_ascii_alphabetic()) && line[i + 4..].trim_ascii_end().len() == 1;
            }
        }
        if let Some(p) = line.strip_prefix(b"from ") {
            py |= rt::memmem(p, b" import").is_some_and(|i| i > 0 && p[..i].iter().all(|c| c.is_ascii_alphanumeric() || b"._".contains(c)));
        }
        m4 |= starts(line, &[b"dnl ", b"AC_DEFUN(["]);
        js |= starts(line, &[b"export function ", b"export class ", b"export const ", b"export default ", b"export async ", b"export var ", b"export let "]) ||
            starts(line, &[b"import ", b"export "]) && (has(line, b" from ") || starts(&line[7..], &[b"\"./", b"'./"])) ||
            starts(line, &[b"var ", b"let ", b"const "]) && line.contains(&b'=') && has(line, b"require(") ||
            line.contains(&b'=') && has(line, b"module.exports") || has(line, b"\"use strict\"") || has(line, b"'use strict'") ||
            has(line, b"(function(") || has(line, b"(function ") || has(line, b"(async function") ||
            has(line, b"typeof") && (has(line, b"===") || has(line, b"!=="));
        let is_bsd = starts(line, &[b".BEGIN", b".endif", b".include"]);
        let is_make = starts(line, &[b"all:", b"CFLAGS", b"VPATH", b"LDFLAGS", b".PRECIOUS"]);
        if (is_bsd || is_make) && at < 8000 {
            if i >= 100 { return None; }
            make |= is_make;
            bsd |= is_bsd;
        }
        awk |= at < 4096 && l.strip_prefix(b"BEGIN").is_some_and(|p| p.trim_ascii_start().starts_with(b"{"));
    }
    if [cpp || c, py, js, java && !js, make, awk, objective, m4, pod, troff, bsd, asm, ruby].into_iter().filter(|v| *v).count() > 1 { return None; }
    Some(if objective { ("Objective-C source", "text/x-objective-c", "???") }
        else if pod { ("Perl POD document", "text/plain", "???") }
        else if m4 { ("M4 macro processor script", "text/x-m4", "???") }
        else if troff { ("troff or preprocessor input", "text/troff", "???") }
        else if bsd { ("BSD makefile script", "text/x-makefile", "/mk") }
        else if asm { ("assembler source", "text/x-asm", "???") }
        else if ruby { ("Ruby script", "text/x-ruby", "???") }
        else if cpp { ("C++ source", "text/x-c++", "???") }
        else if c { ("C source", "text/x-c", "???") }
        else if py { ("Python script", if no_mime { "text/plain" } else { "text/x-script.python" }, "???") }
        else if js { ("JavaScript source", "text/javascript", "js") }
        else if java { ("Java source", "text/x-java", "???") }
        else if make { ("makefile script", "text/x-makefile", "???") }
        else if awk { ("awk or perl script", "text/plain", "???") }
        else { ("", "text/plain", "???") })
}

fn ordinary(s: &[u8]) -> bool {
    if starts(s, &[b"BEGIN ", b".TH ", b".Dd ", b".so "]) { return false; }
    if s.trim_ascii_start().starts_with(b"FONT") { return false; }
    if has(s, b"import") && has(s, b"when") && (has(s, b"proc") || has(s, b"template") || has(s, b"let")) { return false; }
    if s.starts_with(b"/* ") && (has(s, b"/* XPM */") || has(s, b"static char ") && has(s, b"[]")) { return false; }
    if s.split(|&c| c == b'\n').take(100).any(|l| matches!(l, [b'C' | b'c', b' ' | b'\t', ..])) { return false; }
    if matches!(s, [b'P', b'1'..=b'7' | b'F' | b'f', ..] | [_, _, _, _, b'f', b't', b'y', b'p', ..] |
        [0x8c | 0x94..=0x9b | 0xb8 | 0xc5 | 0xc6, ..] | [0xff, 10 | 0xf0..=0xfe, ..]) { return false; }
    if s.len() >= 18 && s[1..18].iter().step_by(2).all(|&c| c & 0xf0 == 0xc0) { return false; }
    if s.len() >= 3 && s[..3].iter().all(u8::is_ascii_uppercase) && !matches!(s[0], b'H' | b'T' | b'A' | b'U') &&
        !starts(s, &[b"GNU ", b"MIT License", b"README", b"BSD "]) { return false; }
    ![b"#!/usr/bin/env".as_slice(), b"\n%{", b"<svg", b"BEGIN CERTIFICATE", b"<![CDATA[", b"^XA", b"diff --git ",
        b"\n=pod", b"\n=head", b"\npackage ", b"\n#ifdef", b"(defun ", b"(setq ", b"try:", b"except:", b"if __name__",
        b"virtual ", b"__init__", b"@import ", b"%PDF-", b"%!PS", b"--- a/", b"-->"].iter().any(|p| has(s, p))
}
