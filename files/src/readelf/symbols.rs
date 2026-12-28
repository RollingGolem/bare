use super::*;

pub(super) enum Field { Symbol, Relocation, Got, Resolver(usize) }

pub(super) struct Symbols<'a> {
    pub index: usize, pub data: Vec<u8>, pub strings: &'a [u8], pub versions: Versions<'a>, pub stride: usize,
}

impl<'a> Symbols<'a> {
    pub fn get(&self, i: usize) -> Option<Raw> {
        let b = self.data.get(i.checked_mul(self.stride)?..)?.get(..self.stride)?;
        Some(Raw::parse(b, self.stride == 24))
    }
    pub fn name<'b>(&'b self, elf: &'b Elf, sym: &Raw) -> Option<&'b [u8]> {
        let s = if sym.info & 15 == 3 && sym.name == 0 { elf.sections.get(sym.sec as usize)?.name }
            else { string(self.strings, sym.name)? };
        printable(s).then_some(s)
    }
    // GNU leaves the version intact when shortening a name to fit the column.
    pub fn versioned(&self, out: &mut Out, o: &Options, i: usize, name: &[u8], field: Field) -> Option<()> {
        let symbol = matches!(field, Field::Symbol);
        let mut width = match field {
            _ if o.wide || o.extra => usize::MAX,
            Field::Symbol => 21, Field::Relocation => 22,
            Field::Resolver(w) => w, Field::Got => usize::MAX,
        };
        let raw = if self.versions.indices.is_empty() { 0 } else { half(self.versions.indices.get(i*2..i*2+2)?, 0) };
        let id = (raw & 0x7fff) as usize;
        if raw > 1 {
            let (ver, imported) = if raw == 0x8001 { (b"".as_slice(), false) }
                else { *self.versions.names.get(id)? };
            if ver.is_empty() && raw != 0x8001 || !printable(ver) { return None; }
            if imported || ver != name {
                let at = if imported || raw > 0x7fff { b"@".as_slice() } else { b"@@" };
                let mut buf = [0; 20];
                let idx = bare::num::digits(id as u64, &mut buf);
                let mut min_width = 0;
                if symbol && !o.wide {
                    let suffix = at.len() + ver.len() + if imported { idx.len() + 3 } else { 0 };
                    if !o.extra || suffix == 21 { width = 21usize.abs_diff(suffix); }
                    min_width = suffix.saturating_sub(21);
                }
                if width != 0 { out.name(name, width, o.silent); }
                pad(&mut out.buf, min_width, name.len(), b' ');
                out.bytes(at); out.bytes(ver);
                if imported && symbol { out.bytes(b" ("); out.bytes(idx); out.byte(b')'); }
                return Some(());
            }
        }
        out.name(name, width, o.silent);
        Some(())
    }
    pub(super) fn show(&self, img: &Image, out: &mut Out) -> Option<()> {
        let o = img.opt;
        let count = self.data.len() / self.stride;
        out.reserve(count*64)?;
        if o.dynamic && o.has(SYMS) && img.elf.sections[self.index].kind == 11 { out.bytes(b"\nSymbol table for image"); }
        else {
            out.bytes(b"\nSymbol table '"); out.bytes(img.elf.sections[self.index].name); out.byte(b'\'');
        }
        put!(out, " contains {count} {}:\n   Num:    Value  ", entries(count));
        if img.elf.wide { out.bytes(b"        "); }
        out.bytes(b"Size Type    Bind   Vis");
        if o.extra {
            out.bytes(b"+Other ");
            if !img.elf.wide { out.byte(b' '); }
            out.bytes(b"Ndx(SecName) Name [+ Version Info]\n");
        } else { out.bytes(b"      Ndx Name\n"); }
        for (i, b) in self.data.chunks_exact(self.stride).enumerate() {
            out.room()?;
            let s = Raw::parse(b, img.elf.wide);
            let kind: &[u8] = match s.info & 15 {
                0 => b"NOTYPE", 1 => b"OBJECT", 2 => b"FUNC", 3 => b"SECTION", 4 => b"FILE",
                5 => b"COMMON", 6 => b"TLS", 10 if img.h[7] == 3 => b"IFUNC", 10 => b"<OS specific>: 10", _ => return None,
            };
            let bind: &[u8] = match s.info >> 4 {
                0 => b"LOCAL", 1 => b"GLOBAL", 2 => b"WEAK", 10 if img.h[7] == 3 => b"UNIQUE", 10 => b"<OS specific>: 10", _ => return None,
            };
            let vis: &[u8] = match s.other {
                0 => b"DEFAULT", 1 => b"INTERNAL", 2 => b"HIDDEN", 3 => b"PROTECTED", _ => return None,
            };
            out.decimal(i as u64, 6); out.bytes(b": "); out.hex(s.value, img.width*2); out.byte(b' ');
            match o.base {
                8 => put!(out, "{:5o}", s.size),
                16 => { out.bytes(b"0x"); out.hex(s.size, 5); }
                0 if s.size >= 100000 => { out.bytes(b"0x"); out.hex(s.size, 1); }
                _ => out.decimal(s.size, 5),
            }
            out.byte(b' '); out.left(kind, 7); out.byte(b' '); out.left(bind, 6); out.byte(b' '); out.left(vis, 7); out.bytes(b"  ");
            let mut section = None;
            match s.sec {
                0 => out.bytes(b"UND"), 0xfff1 => out.bytes(b"ABS"), 0xfff2 => out.bytes(b"COM"),
                n => { section = Some(img.elf.sections.get(n as usize)?); out.decimal(n as u64, 3); }
            }
            out.byte(b' ');
            if o.extra {
                let start = out.buf.len();
                if let Some(sec) = section { out.byte(b'('); out.bytes(sec.name); out.bytes(b") "); }
                let used = out.buf.len() - start;
                pad(&mut out.buf, 10, used, b' ');
            }
            self.versioned(out, o, i, self.name(&img.elf, &s)?, Field::Symbol)?;
            out.byte(b'\n');
        }
        Some(())
    }
}

impl Image<'_> {
    pub(super) fn symbols<'a>(&self, kind: usize, strings: &'a mut Vec<u8>) -> Option<Option<Symbols<'a>>> {
        let mut matching = self.elf.sections.iter().enumerate().filter(|(_,s)| s.kind == kind);
        let Some((index, s)) = matching.next() else { return Some(None); };
        if matching.next().is_some() || s.size == 0 || s.info > s.size as usize / s.stride { return None; }
        let data = if kind == 11 && !self.opt.has(SYMS | DYNSYMS | RELOCS | GOT) { vec![] }
            else { self.elf.bytes(s)? };
        *strings = self.elf.bytes(self.linked(s)?)?;
        let versions = if kind == 11 { Versions::read(&self.elf, s, strings)? } else { Versions::default() };
        Some(Some(Symbols { index, data, strings, versions, stride: s.stride }))
    }
}
