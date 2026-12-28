//! pdftotext. Finish every selected page before opening the destination.
#![no_std]
extern crate alloc;
use alloc::{collections::BTreeSet, vec::Vec};
use bare::{cli, fs::{self, Fd}, path, rt, sys};
use file::Doc;
use syntax::{uint, Value};

mod file;
mod content;
mod layout;
mod font;
mod widths;
mod syntax;

#[derive(Clone, Copy, PartialEq)]
enum Mode { Text, Layout, Raw }
struct Options { mode: Mode, first: usize, last: usize, breaks: bool }
impl Options {
    fn parse(args: &[&'static [u8]]) -> Option<(Self, &'static [u8], Vec<u8>)> {
        let mut opt = Self { mode: Mode::Text, first: 1, last: usize::MAX, breaks: true };
        let mut it = args.get(1..)?.iter().copied();
        let name = loop {
            match it.next()? {
                b"-layout" if opt.mode == Mode::Text => opt.mode = Mode::Layout,
                b"-raw" if opt.mode == Mode::Text => opt.mode = Mode::Raw,
                b"-nopgbrk" => opt.breaks = false,
                b"-enc" if it.next()? == b"UTF-8" => (),
                flag @ (b"-f" | b"-l") => {
                    let page = uint(it.next()?)?;
                    if page == 0 || page > i32::MAX as usize { return None; }
                    if flag == b"-f" { opt.first = page; } else { opt.last = page; }
                }
                [b'-', ..] | [] => return None,
                path => break path,
            }
        };
        let dest = match it.next() {
            None => [name.strip_suffix(b".pdf").or_else(|| name.strip_suffix(b".PDF")).unwrap_or(name), b".txt"].concat(),
            Some(b"-") => Vec::new(),
            Some([] | [b'-', ..]) => return None,
            Some(p) => p.to_vec(),
        };
        (it.next().is_none() && opt.first <= opt.last).then_some((opt, name, dest))
    }
}

#[derive(Default, Clone, Copy)]
struct Page<'a> { media: Option<[f64; 4]>, resources: Option<&'a Value<'a>>, contents: Option<&'a Value<'a>> }

fn pages<'a>(doc: &'a Doc, node: usize, parent: Option<usize>, mut page: Page<'a>, depth: u8,
             seen: &mut BTreeSet<usize>, out: &mut Vec<Page<'a>>) -> Option<()> {
    if depth > 24 || !seen.insert(node) || out.len() >= 4096 { return None; }
    let d = doc.object(node)?;
    match (parent, d.get(b"/Parent")) {
        (None, None) => (), (Some(n), Some(p)) if p.id()? == n => (), _ => return None,
    }
    if d.get(b"/Rotate").is_some_and(|n| n.uint() != Some(0)) || d.get(b"/UserUnit").is_some() { return None; }
    if let Some(m) = d.get(b"/MediaBox") { page.media = Some(doc.rect(m)?); }
    if let Some(m) = d.get(b"/CropBox") { doc.rect(m)?; }
    if let Some(res) = d.get(b"/Resources") {
        let r = doc.resolve(res)?;
        if !matches!(r, Value::Dict(_)) { return None; }
        page.resources = Some(r);
    }
    if d.is(b"/Pages") {
        let before = out.len();
        for child in doc.resolve(d.get(b"/Kids")?)?.array()? {
            pages(doc, child.id()?, Some(node), page, depth + 1, seen, out)?;
        }
        if before == out.len() || out.len() - before != d.get(b"/Count")?.uint()? { return None; }
    } else {
        if !d.is(b"/Page") || parent.is_none() || page.media.is_none() || d.get(b"/Kids").is_some() { return None; }
        if let Some(a) = d.get(b"/Annots") {
            let links = doc.resolve(a)?.array()?;
            if links.len() > 256 { return None; }
            for reference in links {
                let annot = doc.resolve(reference)?;
                if annot.name(b"/Subtype")? != b"/Link" || annot.get(b"/AP").is_some() { return None; }
            }
        }
        page.contents = d.get(b"/Contents");
        out.push(page);
    }
    Some(())
}

fn extract(data: &[u8], opt: &Options) -> Option<Vec<u8>> {
    let mut packs = Vec::new();
    let doc = Doc::open(data, &mut packs)?;
    let root = doc.object(doc.root)?;
    if !root.is(b"/Catalog") || root.get(b"/OCProperties").is_some() || root.get(b"/AcroForm").is_some() { return None; }
    let mut all = Vec::new();
    pages(&doc, root.get(b"/Pages")?.id()?, None, Page::default(), 0, &mut BTreeSet::new(), &mut all)?;
    let selected = all.get(opt.first - 1..opt.last.min(all.len()))?;
    if selected.is_empty() { return None; }
    let mut out = Vec::new();
    let mut fonts = font::Fonts::default();
    let mut letters = Vec::new();
    for p in selected {
        letters.clear();
        content::page(&doc, *p, &mut fonts, &mut letters)?;
        layout::render(opt.mode, &mut letters, &fonts, &mut out)?;
        if opt.breaks { out.push(12); }
        if out.len() > 32 << 20 { return None; }
    }
    Some(out)
}

fn parent(name: &[u8]) -> Option<Fd> {
    if name.len() > 4095 || matches!(cli::base(name), b"" | b"." | b"..") || name.contains(&b':') { return None; }
    let base = if name.starts_with(b"/") { fs::root(&[b"/"]).ok()? } else { Fd(fs::CWD) };
    let p = path::dir(name);
    let p = p.strip_prefix(b"/").unwrap_or(p);
    base.source_dir(if p.is_empty() { b"." } else { p }, fs::PATH).ok()
}

// Keep pseudo-files and network filesystems on the system path.
fn local(fd: i32) -> bool {
    let mut st = sys::Fs::default();
    let rc = unsafe { rt::call(138, fd as usize, &mut st as *mut _ as usize, 0, 0, 0, 0) };
    rc == 0 && matches!(st.kind, 0x9123683e | 0xef53 | 0x58465342 | 0x01021994 | 0x794c7630)
}

fn run(args: &[&'static [u8]]) -> Option<i32> {
    let (opt, name, dest) = Options::parse(args)?;
    if fs::privileged() || [b"POPPLER_DATADIR".as_slice(), b"FONTCONFIG_FILE", b"FONTCONFIG_PATH", b"FONTCONFIG_SYSROOT", b"FC_DEBUG"].iter().any(|k| rt::getenv(k).is_some()) ||
        (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) } < 0) { return None; }
    let source = parent(name)?;
    if !local(source.0) { return None; }
    let file = fs::regular(source.0, cli::base(name), true).ok()?;
    drop(source);
    let st = file.stat().ok()?;
    if !(32..=64 << 20).contains(&st.size) || fs::kind(&st) != sys::S_IFREG || !local(file.0) { return None; }
    let mut limit = [0; 2];
    if unsafe { sys::getrlimit(1, &mut limit) } != 0 { return None; } // RLIMIT_FSIZE
    let leaf = cli::base(&dest);
    let dir = if dest.is_empty() {
        let flags = unsafe { sys::fcntl(1, 3, 0) };
        let stdout = sys::do_fstat(1)?;
        if flags < 0 || flags & 3 == 0 || flags & 0o44000 != 0 || fs::id(&stdout) == fs::id(&st) { return None; }
        match fs::kind(&stdout) {
            sys::S_IFREG if local(1) => {
                let at = if flags & sys::O_APPEND != 0 { stdout.size } else { unsafe { sys::lseek(1, 0, 1) } };
                if at < 0 { return None; }
                limit[0] = limit[0].checked_sub(at as u64)?;
            }
            sys::S_IFIFO => limit[0] = u64::MAX,
            0o020000 if stdout.rdev == 0x103 || unsafe { sys::isatty(1) } != 0 => limit[0] = u64::MAX,
            _ => return None,
        }
        None
    } else {
        let dir = parent(&dest)?;
        if !local(dir.0) || !matches!(sys::stat_at(dir.0, &sys::cstr(leaf), false), Err(sys::ENOENT)) { return None; }
        dir.plain()?;
        Some(dir)
    };
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(st.size as usize).ok()?;
    bytes.resize(st.size as usize, 0);
    fs::pread(file.0, 0, &mut bytes).ok()?;
    let out = extract(&bytes, &opt)?;
    let now = file.stat().ok()?;
    if (now.size, now.ctime, now.ctimensec) != (st.size, st.ctime, st.ctimensec) { return None; }
    if out.len() as u64 > limit[0] { return None; }
    let Some(dir) = dir else { cli::write(&out); return Some(0); };
    // O_TMPFILE and linkat publish the entire result at once and cannot replace another file.
    let fd = fs::open(dir.0, b".", 0o20200000 | sys::O_WRONLY, 0o666).ok()?;
    sys::write_all(fd.0, &out).ok()?;
    fd.link(&dir, leaf).ok()?;
    Some(if fd.finish().is_ok() { 0 } else { 2 })
}

pub fn main(args: &[&'static [u8]]) -> i32 { run(args).unwrap_or_else(|| cli::original(args)) }
