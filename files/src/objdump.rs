// GNU objdump for little-endian x86-64 ELF.
use crate::objects::{elf::{addr, half, string, word, Elf, Raw, Section, Versions}, pad, File};
use bare::{cli, prelude::*, rt, sys};

mod headers;
mod options;
mod symbols;
mod disassemble;
mod x86;
use symbols::Table;

const ARCHIVE: u16 = 1;
const FILE: u16 = 2;
const PRIVATE: u16 = 4;
const SECTIONS: u16 = 8;
const SYMS: u16 = 16;
const DYNSYMS: u16 = 32;
const RELOC: u16 = 64;
const DYNRELOC: u16 = 128;
const CONTENTS: u16 = 256;
const DISASSEMBLE: u16 = 512;
const DWARF_OPTION: u16 = 1024;
const ALL: u16 = ARCHIVE | FILE | PRIVATE | SECTIONS | SYMS | RELOC;

#[derive(Default)]
struct Options {
    show: u16, start: u64, stop: u64, wide: bool, offsets: bool, intel: bool,
    raw: Option<bool>, width: usize, zeroes: bool, no_addr: bool, prefix: bool,
    demangle: bool, no_links: bool, offline: bool, all_sections: bool,
    files: Vec<&'static [u8]>, sections: Vec<&'static [u8]>, function: Option<&'static [u8]>,
}
impl Options {
    fn has(&self, flags: u16) -> bool { self.show & flags != 0 }
    fn selected(&self, name: &[u8], out: &mut Out) -> bool {
        if self.sections.is_empty() { return true; }
        let hit = self.sections.contains(&name);
        out.matched |= hit;
        hit
    }
    fn range(&self, s: &Section) -> Option<(usize, usize)> {
        let begin = self.start.saturating_sub(s.addr);
        let end = s.size.min(self.stop.saturating_sub(s.addr));
        (begin < end).then_some((begin as usize, end as usize))
    }
}

// A late unsupported instruction or input hands the entire command back, without partial output.
const LIMIT: usize = 128 << 20;
#[derive(Default)]
struct Out {
    buf: Vec<u8>, errors: Vec<(usize, Vec<u8>)>, failed: bool, matched: bool,
}

const HEX: &[u8; 16] = b"0123456789abcdef";
const PAIR: [[u8; 2]; 256] = {
    let mut p = [[0; 2]; 256];
    let mut i = 0;
    while i < p.len() { p[i] = [HEX[i / 16], HEX[i % 16]]; i += 1; }
    p
};
fn width(n: u64) -> usize { (64 - n.leading_zeros() as usize).div_ceil(4).max(1) }
fn printable(name: &[u8]) -> bool { name.len() <= 4096 && name.iter().all(|b| matches!(b, 32..=126)) }
fn compressed(s: &Section) -> bool { s.flags & 0x800 != 0 || s.name.starts_with(b".zdebug") }
fn qword(b: &[u8], i: usize) -> u64 { addr(b, i, true) }

impl Out {
    fn room(&self) -> Option<()> { (self.buf.len() < LIMIT).then_some(()) }
    fn reserve(&mut self, n: usize) -> Option<()> {
        if n > LIMIT.checked_sub(self.buf.len())? { return None; }
        self.buf.try_reserve(n).ok()
    }
    fn byte(&mut self, c: u8) { self.buf.push(c); }
    fn put(&mut self, s: &[u8]) { self.buf.extend_from_slice(s); }
    fn left(&mut self, s: &[u8], w: usize) { self.put(s); pad(&mut self.buf, w, s.len(), b' '); }
    fn hex(&mut self, mut n: u64, w: usize) {
        let len = width(n).max(w);
        let mut d = [b'0'; 16];
        for pair in d.as_chunks_mut::<2>().0.iter_mut().rev() {
            *pair = PAIR[n as u8 as usize];
            n >>= 8;
            if n == 0 { break; }
        }
        self.put(&d[16-len..]);
    }
    fn number(&mut self, n: u64) { self.put(b"0x"); self.hex(n, 1); }
    fn decimal(&mut self, n: usize, w: usize, fill: u8) {
        let mut buf = [0; 20];
        let d = bare::num::digits(n as u64, &mut buf);
        pad(&mut self.buf, w, d.len(), fill);
        self.put(d);
    }
    fn flag(&mut self, first: usize, name: &[u8]) {
        if self.buf.len() > first { self.put(b", "); }
        self.put(name);
    }
    fn error(&mut self, msg: &[&[u8]]) -> Option<()> {
        if self.errors.len() >= 4096 { return None; }
        self.errors.push((self.buf.len(), cli::message(msg)));
        self.failed = true;
        Some(())
    }
    fn finish(self) -> i32 {
        let mut at = 0;
        for (i, msg) in self.errors {
            let _ = sys::write_all(1, &self.buf[at..i]);
            let _ = sys::write_all(2, &msg);
            at = i;
        }
        let _ = sys::write_all(1, &self.buf[at..]);
        self.failed as i32
    }
}

struct Image<'a> {
    elf: Elf<'a>, h: &'a [u8], opt: &'a Options, programs: Vec<u8>,
    // Index of each section's static relocation table, or zero.
    relocs: Vec<usize>,
}
impl<'a> Image<'a> {
    fn read(file: File, h: &'a [u8], opt: &'a Options, names: &'a mut Vec<u8>) -> Option<Self> {
        if h[4] != 2 || !matches!(h[7], 0 | 3) || h[8..16] != [0; 8] || half(h, 18) != 62
            || word(h, 20) != 1 || qword(h, 40) < 64 || word(h, 48) != 0 || half(h, 52) != 64 { return None; }
        let elf = Elf::read(file, h, names)?;
        let count = half(h, 56) as usize;
        let programs = if count == 0 {
            if !elf.relocatable || qword(h, 32) != 0 { return None; }
            vec![]
        } else {
            if elf.relocatable || half(h, 54) != 56 || qword(h, 32) < 64 { return None; }
            let data = file.read(qword(h, 32) as usize, count * 56)?;
            for p in data.as_chunks::<56>().0 {
                let align = qword(p, 48);
                if align != 0 && !align.is_power_of_two() || qword(p, 16) != qword(p, 24)
                    || word(p, 0) == 1 && qword(p, 32) > qword(p, 40) { return None; }
                file.part(qword(p, 8) as usize, qword(p, 32) as usize)?;
            }
            data
        };
        let sections = &elf.sections;
        if sections[0].kind != 0 || sections[0].size != 0 || !sections[0].name.is_empty() { return None; }
        let mut relocs = vec![0; sections.len()];
        let mut seen = 0u32;
        for (i, s) in sections.iter().enumerate().skip(1) {
            if s.name.is_empty() || !printable(s.name) || s.addr.checked_add(s.size).is_none() || s.link >= sections.len()
                || s.flags & !0x80200ff7 != 0 || s.name.starts_with(b".gnu.lto_") || s.name.starts_with(b".llvm.lto")
                || s.name.starts_with(b".gnu.linkonce.") { return None; }
            if compressed(s) && (s.kind != 1 || s.allocated() || s.size < 12) { return None; }
            let link = sections[s.link].kind;
            match s.kind {
                2 | 6 | 11 => {
                    if link != 3 || seen & (1 << s.kind) != 0 || s.stride == 0 || s.size % s.stride as u64 != 0
                        || s.kind == 6 && s.stride != 16 || s.kind != 6 && (s.size < 24 || s.info > s.size as usize / 24) { return None; }
                    seen |= 1 << s.kind;
                }
                4 => {
                    if s.stride != 24 || s.size % 24 != 0 || s.info >= sections.len() { return None; }
                    if link == 2 {
                        if s.info == 0 || relocs[s.info] != 0 { return None; }
                        relocs[s.info] = i;
                    } else if link != 11 { return None; }
                }
                3 if matches!(s.name, b".dynstr" | b".strtab" | b".shstrtab") => (),
                17 if link == 2 && s.stride == 4 && s.size >= 8 && s.size % 4 == 0
                    && s.info < sections[s.link].size as usize / 24 => (),
                19 if s.stride == 8 && s.size % 8 == 0 => (),
                5 | 0x6ffffff6 if link == 11 => (),
                0x6ffffffd | 0x6ffffffe if link == 3 && s.info <= 32768 => (),
                0x6fffffff if link == 11 && s.stride == 2 && s.size == sections[s.link].size / 12 => (),
                1 | 7 | 8 | 14..=16 | 0x6fff4c03 | 0x70000001 => (),
                _ => return None,
            }
        }
        Some(Self { elf, h, opt, programs, relocs })
    }

    fn visible(&self, s: &Section) -> bool {
        match s.kind {
            0 | 2 => false,
            3 => s.name == b".dynstr",
            4 => self.elf.sections[s.link].kind == 11,
            _ => true,
        }
    }
    fn bytes(&self, s: &Section, begin: usize, end: usize) -> Option<Vec<u8>> {
        let n = end.checked_sub(begin)?;
        if n > 64 << 20 { return None; }
        if s.bss() { Some(vec![0; n]) } else { self.elf.file.read(s.off.checked_add(begin)?, n) }
    }
    fn external_symbols(&self, path: &[u8]) -> Option<()> {
        if self.opt.no_links || !self.opt.has(SYMS | DISASSEMBLE) { return Some(()); }
        if self.opt.has(CONTENTS) && self.elf.sections.iter().any(compressed) { return None; }
        if self.elf.sections.iter().any(|s| matches!(s.name, b".gnu_debugaltlink" | b".debug_sup")) { return None; }
        let Some(link) = self.elf.sections.iter().find(|s| s.name == b".gnu_debuglink") else { return Some(()); };
        if !self.opt.offline && rt::getenv(b"DEBUGINFOD_URLS").is_some_and(|s| !s.is_empty()) { return None; }
        let data = self.elf.bytes(link)?;
        let name = string(&data, 0)?;
        if name.is_empty() || !printable(name) || name.contains(&b'/') { return None; }
        let dir = bare::path::dir(path);
        for candidate in [[dir, b"/", name].concat(), [dir, b"/.debug/", name].concat(),
            [b"/usr/lib/debug/", dir, b"/", name].concat()] {
            if sys::do_stat(&candidate, true).is_some() { return None; }
        }
        Some(())
    }
    fn show(&self, path: &[u8], out: &mut Out) -> Option<()> {
        self.external_symbols(path)?;
        let o = self.opt;
        out.byte(b'\n'); out.put(path); out.put(b":     file format elf64-x86-64\n");
        if o.has(ARCHIVE) { out.put(path); out.byte(b'\n'); }
        if o.has(FILE) { self.header(out); }
        if o.has(PRIVATE) { self.private(out)?; }
        out.byte(b'\n');
        if o.has(SECTIONS) { self.sections(out)?; }
        let mut names = vec![];
        let mut dynnames = vec![];
        let normal = if o.has(SYMS | RELOC | DISASSEMBLE) {
            Table::read(self, 2, &mut names)?
        } else { Table::default() };
        let dynamic = if o.has(DYNSYMS | DYNRELOC | DISASSEMBLE) {
            Table::read(self, 11, &mut dynnames)?
        } else { Table::default() };
        if o.has(DYNSYMS | DYNRELOC) && dynamic.len() == 0 {
            out.error(&[path, b": not a dynamic object"])?;
        }
        if o.has(SYMS) { normal.dump(self, out, false)?; }
        if o.has(DYNSYMS) { dynamic.dump(self, out, true)?; }
        if !o.has(DISASSEMBLE) {
            if o.has(RELOC) { self.relocations(out, &normal, false, path)?; }
            if o.has(DYNRELOC) { self.relocations(out, &dynamic, true, path)?; }
        }
        if o.has(CONTENTS) { self.contents(out)?; }
        if o.has(DISASSEMBLE) { self.disassemble(out, &normal, &dynamic)?; }
        out.room()
    }
}

fn run(o: Options) -> Option<i32> {
    let mut out = Out::default();
    for &path in &o.files {
        let Some(st) = sys::do_stat(path, true) else {
            if sys::errno() != sys::ENOENT { return None; }
            out.error(&[b"'", path, b"': No such file"])?;
            continue;
        };
        let kind = st.mode & sys::S_IFMT;
        if kind != sys::S_IFREG {
            out.error(&[b"Warning: '", path, if kind == sys::S_IFDIR { b"' is a directory" } else { b"' is not an ordinary file" }])?;
            continue;
        }
        if st.size == 0 { out.failed = true; continue; }
        File::inspect(path, &st, |file| {
            let h = file.read(0, 64)?;
            Image::read(file, &h, &o, &mut vec![])?.show(path, &mut out)
        })?;
    }
    if !out.matched {
        for name in o.sections.iter().rev() {
            out.error(&[b"section '", name, b"' mentioned in a -j option, but not found in any input file"])?;
        }
    }
    Some(out.finish())
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    Options::parse(args).and_then(run).unwrap_or_else(|| cli::original(args))
}
