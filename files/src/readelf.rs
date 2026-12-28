// GNU readelf. Names, records and file bounds are shared with nm and size.
use crate::objects::{digits, elf::{addr, half, string, word, Elf, Raw, Section, Versions}, pad, File};
use bare::{cli, prelude::*, rt, sys};
use core::fmt::Write;

macro_rules! put { ($out:expr, $($arg:tt)*) => { write!($out, $($arg)*).ok()? }; }

mod headers;
mod dynamic;
mod symbols;
mod notes;
mod reloc;
mod dump;

const HEADER: u32 = 1;
const SECTIONS: u32 = 2;
const SEGMENTS: u32 = 4;
const GROUPS: u32 = 8;
const DYNAMIC: u32 = 16;
const RELOCS: u32 = 32;
const UNWIND: u32 = 64;
const SYMS: u32 = 128;
const DYNSYMS: u32 = 256;
const HISTOGRAM: u32 = 512;
const VERSIONS: u32 = 1024;
const GOT: u32 = 2048;
const NOTES: u32 = 4096;
const ARCH: u32 = 8192;
const HEADERS: u32 = HEADER | SECTIONS | SEGMENTS;
const ALL: u32 = HEADERS | GROUPS | DYNAMIC | RELOCS | UNWIND | SYMS | HISTOGRAM | VERSIONS | GOT | NOTES | ARCH;

#[derive(Default)]
struct Options {
    show: u32, wide: bool, silent: bool, details: bool, extra: bool, dynamic: bool, base: u8,
    dumps: Vec<(u8, &'static [u8])>, files: Vec<&'static [u8]>,
}

impl Options {
    fn has(&self, flags: u32) -> bool { self.show & flags != 0 }
    fn parse(args: &[&'static [u8]]) -> Option<Self> {
        let mut o = Self::default();
        let mut operands = false;
        let posix = rt::getenv(b"POSIXLY_CORRECT").is_some();
        let mut it = args[1..].iter().copied();
        while let Some(arg) = it.next() {
            if arg.starts_with(b"@") { return None; }
            if operands || arg.len() < 2 || arg[0] != b'-' {
                o.files.push(arg);
                operands |= posix;
                continue;
            }
            if arg == b"--" { operands = true; continue; }
            let mut flags = &arg[1..];
            if let Some(long) = arg.strip_prefix(b"--") {
                let (name, value) = match sys::find_byte(long, b'=') {
                    Some(i) => (&long[..i], Some(&long[i + 1..])), None => (long, None),
                };
                match name {
                    b"hex-dump" | b"string-dump" => {
                        o.dumps.push((if name[0] == b'h' { b'x' } else { b'p' }, value.or_else(|| it.next())?));
                        continue;
                    }
                    b"sym-base" => {
                        o.base = match value.or_else(|| it.next())? { b"0" => 0, b"8" => 8, b"10" => 10, b"16" => 16, _ => return None };
                        continue;
                    }
                    _ if value.is_some() => return None,
                    b"dyn-syms" => { o.show |= DYNSYMS; continue; }
                    b"got-contents" => { o.show |= GOT; continue; }
                    b"no-extra-sym-info" => { o.extra = false; continue; }
                    b"no-demangle" => continue,
                    _ => (),
                }
                flags = match name {
                    b"file-header" => b"h", b"sections" | b"section-headers" => b"S",
                    b"segments" | b"program-headers" => b"l", b"headers" => b"e", b"all" => b"a",
                    b"section-groups" => b"g", b"section-details" => b"t", b"dynamic" => b"d",
                    b"relocs" => b"r", b"unwind" => b"u", b"syms" | b"symbols" => b"s",
                    b"histogram" => b"I", b"version-info" => b"V", b"notes" => b"n",
                    b"arch-specific" => b"A", b"wide" => b"W", b"silent-truncation" => b"T",
                    b"extra-sym-info" => b"X", b"use-dynamic" => b"D", _ => return None,
                };
            }
            while let Some((&flag, rest)) = flags.split_first() {
                flags = rest;
                o.show |= match flag {
                    b'h' => HEADER, b'S' => SECTIONS, b'l' => SEGMENTS, b'e' => HEADERS, b'a' => ALL,
                    b'g' => GROUPS, b't' => { o.details = true; SECTIONS }, b'd' => DYNAMIC, b'r' => RELOCS,
                    b'u' => UNWIND, b's' => SYMS, b'I' => HISTOGRAM, b'V' => VERSIONS, b'n' => NOTES, b'A' => ARCH,
                    b'W' => { o.wide = true; continue; } b'T' => { o.silent = true; continue; }
                    b'X' => { o.extra = true; continue; } b'D' => { o.dynamic = true; continue; }
                    b'x' | b'p' => { o.dumps.push((flag, if rest.is_empty() { it.next()? } else { rest })); break; }
                    _ => return None,
                };
            }
        }
        if o.files.is_empty() || o.show == 0 && o.dumps.is_empty() || o.dumps.iter().any(|(_, a)| a.starts_with(b"@")) { return None; }
        Some(o)
    }
}

const LIMIT: usize = 64 << 20;

// Stage the entire invocation. A bad link in the last record must still allow an untouched handoff.
#[derive(Default)]
struct Out { buf: Vec<u8>, errors: Vec<(usize, Vec<u8>)>, error_bytes: usize, status: i32 }

impl Write for Out {
    fn write_str(&mut self, s: &str) -> core::fmt::Result { self.bytes(s.as_bytes()); Ok(()) }
}
impl Out {
    fn room(&self) -> Option<()> { (self.buf.len() + self.error_bytes < LIMIT).then_some(()) }
    fn reserve(&mut self, n: usize) -> Option<()> {
        if n > LIMIT.checked_sub(self.buf.len() + self.error_bytes)? { return None; }
        self.buf.try_reserve(n).ok()
    }
    fn bytes(&mut self, s: &[u8]) { self.buf.extend_from_slice(s); }
    fn byte(&mut self, c: u8) { self.buf.push(c); }
    fn hex(&mut self, n: u64, width: usize) {
        let mut d = [0; 24];
        let text = digits(n, b'x', &mut d);
        pad(&mut self.buf, width, text.len(), b'0');
        self.bytes(text);
    }
    fn decimal(&mut self, n: u64, width: usize) {
        let mut d = [0; 20];
        let text = bare::num::digits(n, &mut d);
        pad(&mut self.buf, width, text.len(), b' ');
        self.bytes(text);
    }
    fn left(&mut self, text: &[u8], width: usize) {
        self.bytes(text);
        pad(&mut self.buf, width, text.len(), b' ');
    }
    fn name(&mut self, name: &[u8], width: usize, silent: bool) {
        if name.len() <= width { self.bytes(name); }
        else if silent { self.bytes(&name[..width]); }
        else { self.bytes(&name[..width.saturating_sub(5)]); self.bytes(b"[...]"); }
    }
    fn message(&mut self, failed: bool, m: &[&[u8]]) -> Option<()> {
        if self.errors.len() >= 65536 { return None; }
        self.status |= failed as i32;
        let text = [b"readelf: ".as_slice(), &m.concat(), b"\n"].concat();
        self.error_bytes += text.len();
        self.room()?;
        self.errors.push((self.buf.len(), text));
        Some(())
    }
    fn finish(self) -> i32 {
        let mut prev = 0;
        for (pos, err) in self.errors {
            let _ = sys::write_all(1, &self.buf[prev..pos]);
            let _ = sys::write_all(2, &err);
            prev = pos;
        }
        let _ = sys::write_all(1, &self.buf[prev..]);
        self.status
    }
}

struct Image<'a> {
    elf: Elf<'a>, h: &'a [u8], opt: &'a Options, machine: u16, width: usize,
    programs: Vec<headers::Program>, tags: Vec<(u64, u64)>,
}

impl<'a> Image<'a> {
    fn read(file: File, h: &'a [u8], opt: &'a Options, names: &'a mut Vec<u8>) -> Option<Self> {
        let elf = Elf::read(file, h, names)?;
        let machine = half(h, 18);
        if !matches!(machine, 3 | 40 | 62 | 183 | 243 | 247) || !matches!(h[7], 0 | 3)
            || h[9..16] != [0; 7] || word(h, 20) != 1 || half(h, h.len() - 12) as usize != h.len() { return None; }
        if opt.has(ARCH | UNWIND) && machine == 40 || opt.has(ARCH) && machine == 243 { return None; }
        if elf.sections[0].kind != 0 || elf.sections.iter().any(|s| s.link >= elf.sections.len()
            || s.addr.checked_add(s.size).is_none() || !printable(s.name)
            || matches!(s.kind, 2 | 6 | 11) && elf.sections[s.link].kind != 3) { return None; }
        let width = if elf.wide { 8 } else { 4 };
        let mut img = Self { elf, h, machine, width, opt, programs: vec![], tags: vec![] };
        img.read_programs()?;
        img.read_dynamic()?;
        Some(img)
    }
    fn run(&self, out: &mut Out) -> Option<()> {
        let o = self.opt;
        if o.has(HEADER) { self.header(out)?; }
        if o.has(SECTIONS) { self.sections(out)?; }
        let mut regular_names = vec![];
        let mut dynamic_names = vec![];
        let groups = o.has(GROUPS) && self.elf.section(17).is_some();
        let regular_syms = o.has(SYMS) && (!o.dynamic || o.has(DYNSYMS) && self.elf.section(11).is_none());
        let regular_relocs = !o.dynamic && o.has(RELOCS) && self.elf.sections.iter()
            .any(|s| s.kind == 19 || matches!(s.kind, 4 | 9) && self.elf.sections[s.link].kind == 2);
        let attributes = o.has(NOTES) && self.elf.sections.iter().any(|s| s.kind == 7 && s.name == b".gnu.build.attributes");
        let regular = if groups || regular_syms || regular_relocs || attributes {
            self.symbols(2, &mut regular_names)?
        } else { None };
        if o.has(GROUPS) { self.groups(out, regular.as_ref())?; }
        if o.has(SEGMENTS) { self.segments(out)?; }
        let dynamic = if o.has(SYMS | DYNSYMS | RELOCS | VERSIONS | GOT) {
            self.symbols(11, &mut dynamic_names)?
        } else { None };
        if o.has(DYNAMIC) { self.dynamic(out, dynamic.as_ref())?; }
        if o.has(RELOCS) { self.relocations(out, regular.as_ref(), dynamic.as_ref())?; }
        if o.has(UNWIND) {
            if matches!(self.machine, 3 | 62) { out.bytes(b"No processor specific unwind information to decode\n"); }
            else { put!(out, "\nThe decoding of unwind sections for machine type {} is not currently supported.\n", self.machine_name()?); }
        }
        if o.has(SYMS | DYNSYMS) {
            if o.has(SYMS) && !regular_syms && dynamic.is_none() {
                out.bytes(b"\nDynamic symbol information is not available for displaying symbols.\n");
            }
            for (i,s) in self.elf.sections.iter().enumerate() {
                let tab = match s.kind {
                    2 if regular_syms => regular.as_ref()?,
                    11 => dynamic.as_ref()?, _ => continue,
                };
                if tab.index != i { return None; }
                tab.show(self, out)?;
            }
        }
        if o.has(HISTOGRAM) { self.histogram(out)?; }
        if o.has(VERSIONS) { self.versions(out, dynamic.as_ref())?; }
        if !o.dumps.is_empty() { self.dump(out)?; }
        if o.has(GOT) { self.got(out, dynamic.as_ref())?; }
        if o.has(NOTES) { self.notes(out, regular.as_ref())?; }
        Some(())
    }
    fn linked(&self, s: &Section) -> Option<&Section<'_>> { self.elf.sections.get(s.link) }
}
fn printable(s: &[u8]) -> bool { s.iter().all(|c| matches!(c, 32..=126)) }
fn entries(n: usize) -> &'static str { if n == 1 { "entry" } else { "entries" } }

fn report(o: &Options, path: &[u8], file: File, out: &mut Out) -> Option<()> {
    let h = file.read(0, file.len.min(64))?;
    if h.starts_with(b"!<arch>\n") || h.starts_with(b"!<thin>\n") { return None; }
    if h.len() < 8 { return out.message(true, &[b"Error: ", path, b": Failed to read file's magic number"]); }
    let len = if h[4] == 2 { 64 } else { 52 };
    if h.len() < len { return out.message(true, &[b"Error: ", path, b": Failed to read file header"]); }
    if o.files.len() > 1 { out.bytes(b"\nFile: "); out.bytes(path); out.byte(b'\n'); }
    if !h.starts_with(b"\x7fELF") {
        return out.message(true, &[b"Error: Not an ELF file - it has the wrong magic bytes at the start"]);
    }
    Image::read(file, &h[..len], o, &mut vec![])?.run(out)
}

fn run(o: Options) -> Option<i32> {
    let mut out = Out::default();
    for &path in &o.files {
        out.room()?;
        let Some(st) = sys::do_stat(path, true) else {
            let e = sys::errno();
            if e == sys::ENOENT { out.message(true, &[b"Error: '", path, b"': No such file"])?; }
            else { out.message(true, &[b"Error: Could not locate '", path, b"'.  System error message: ", &sys::strerr(e)])?; }
            continue;
        };
        if st.mode & sys::S_IFMT != sys::S_IFREG {
            out.message(true, &[b"Error: '", path, b"' is not an ordinary file"])?;
            continue;
        }
        let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC | 0o4000, 0) };
        if fd < 0 { return None; }
        let result = report(&o, path, File { fd, start: 0, len: st.size as usize }, &mut out);
        unsafe { sys::close(fd) };
        result?;
    }
    out.room()?;
    Some(out.finish())
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    Options::parse(args).and_then(run).unwrap_or_else(|| cli::original(args))
}
