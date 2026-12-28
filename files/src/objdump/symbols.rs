use super::*;

const ABS: u16 = 0xfff1;
pub(super) const COMMON: u16 = 0xfff2;
const RELOC_HEADER: &[u8] = b"OFFSET           TYPE              VALUE\n";

#[derive(Clone, Copy, Default)]
pub(super) struct Name<'a> {
    pub base: &'a [u8], pub version: &'a [u8], pub hidden: bool, pub undefined: bool, pub resolver: u64,
}

impl Name<'_> {
    pub fn write(self, out: &mut Out) {
        out.put(self.base);
        if self.resolver != 0 { out.byte(b'+'); out.number(self.resolver); }
        if !self.version.is_empty() { out.put(if self.hidden || self.undefined { b"@" } else { b"@@" }); out.put(self.version); }
    }
}

#[derive(Default)]
pub(super) struct Table<'a> {
    data: Vec<u8>, names: &'a [u8], versions: Versions<'a>,
}
impl<'a> Table<'a> {
    pub fn read(img: &Image, kind: usize, names: &'a mut Vec<u8>) -> Option<Self> {
        let elf = &img.elf;
        let Some(sym) = elf.section(kind) else { return Some(Self::default()); };
        let data = elf.bytes(sym)?;
        if data.get(..24)? != [0; 24] || sym.info > data.len()/24 { return None; }
        *names = elf.bytes(&elf.sections[sym.link])?;
        if names.first() != Some(&0) || names.last() != Some(&0) { return None; }
        let versions = if kind == 11 { Versions::read(elf, sym, names)? } else { Versions::default() };
        if !versions.names.iter().all(|(s, _)| printable(s)) { return None; }
        Some(Self { data, names, versions })
    }
    pub fn len(&self) -> usize { self.data.len()/24 }
    pub fn symbol<'b>(&'b self, img: &'b Image, i: usize) -> Option<(Raw, &'b [u8], Name<'b>)> {
        let at = i.checked_mul(24)?;
        let mut sym = Raw::parse(self.data.get(at..)?.get(..24)?, true);
        let section = match sym.sec {
            0 => &b"*UND*"[..], ABS => b"*ABS*", COMMON => b"*COM*",
            n => {
                let section = img.elf.sections.get(n as usize)?;
                if img.elf.relocatable { sym.value = sym.value.checked_add(section.addr)?; }
                section.name
            }
        };
        let kind = sym.info & 15;
        if !matches!(kind, 0..=6 | 10) || !matches!(sym.info >> 4, 0..=2 | 10) || sym.other > 3 { return None; }
        let base = if kind == 3 && sym.name == 0 { section } else { string(self.names, sym.name)? };
        if !printable(base) || img.opt.demangle && (base.starts_with(b"_Z") || base.starts_with(b"_R")
            || matches!(base, [b'_', b'D', b'0'..=b'9', ..]) || base.starts_with(b"_GLOBAL__")) { return None; }
        let mut name = Name { base, undefined: sym.sec == 0, ..Name::default() };
        if !self.versions.indices.is_empty() {
            let v = half(&self.versions.indices, i*2);
            let id = (v & 0x7fff) as usize;
            name.hidden = v & 0x8000 != 0;
            if id == 1 { name.version = b"Base"; }
            if id > 1 {
                let &(version, import) = self.versions.names.get(id)?;
                if version.is_empty() { return None; }
                name.version = version;
                name.hidden |= import;
            }
        }
        Some((sym, section, name))
    }
    pub fn dump(&self, img: &Image, out: &mut Out, dynamic: bool) -> Option<()> {
        if dynamic { out.put(b"DYNAMIC "); }
        out.put(b"SYMBOL TABLE:\n");
        if self.len() <= 1 { out.put(b"no symbols\n"); }
        let versioned = img.elf.section(0x6fffffff).is_some();
        for i in 1..self.len() {
            let (sym, section, name) = self.symbol(img, i)?;
            if !img.opt.selected(section, out) { continue; }
            out.room()?;
            let kind = sym.info & 15;
            let mut flags = *b"         ";
            match sym.info >> 4 {
                0 => flags[1] = b'l',
                1 if !matches!(sym.sec, 0 | COMMON) => flags[1] = b'g',
                2 => flags[2] = b'w', 10 => flags[1] = b'u', _ => (),
            }
            if kind == 10 { flags[5] = b'i'; }
            if dynamic { flags[6] = b'D'; } else if matches!(kind, 3 | 4) { flags[6] = b'd'; }
            flags[7] = match kind { 1 => b'O', 2 => b'F', 4 => b'f', _ => b' ' };
            let (value, size) = if sym.sec == COMMON { (sym.size, sym.value) } else { (sym.value, sym.size) };
            out.hex(value, 16); out.put(&flags); out.put(section); out.byte(b'\t'); out.hex(size, 16);
            if versioned {
                out.byte(b' ');
                let start = out.buf.len();
                if !name.version.is_empty() {
                    out.byte(if name.hidden { b'(' } else { b' ' }); out.put(name.version);
                    if name.hidden { out.byte(b')'); }
                }
                let used = out.buf.len()-start;
                pad(&mut out.buf, 12, used, b' ');
            }
            out.byte(b' ');
            match sym.other {
                1 => out.put(b".internal "), 2 => out.put(b".hidden "), 3 => out.put(b".protected "), _ => (),
            }
            out.put(name.base); out.byte(b'\n');
        }
        out.put(b"\n\n");
        Some(())
    }
    pub fn relocation(&self, img: &Image, row: &[u8], out: &mut Out, at: u64, inline: bool) -> Option<()> {
        let symbol = word(row, 12);
        let addend = qword(row, 16) as i64;
        let kind = reloc_name(word(row, 8))?;
        out.room()?;
        if inline {
            if !img.opt.no_addr { out.hex(at, 1); out.put(b": "); }
        } else { out.hex(at, 16); out.byte(b' '); }
        out.put(b"R_X86_64_");
        if inline { out.put(kind); out.byte(b'\t'); }
        else { out.left(kind, 7); out.put(b"  "); }
        if symbol == 0 { out.put(b"*ABS*"); }
        else { self.symbol(img, symbol)?.2.write(out); }
        if addend != 0 {
            out.put(if addend < 0 { b"-0x" } else { b"+0x" });
            out.hex(addend.unsigned_abs(), if inline { 1 } else { 16 });
        }
        Some(())
    }
}

impl Image<'_> {
    pub(super) fn relocations(&self, out: &mut Out, tab: &Table, dynamic: bool, path: &[u8]) -> Option<()> {
        let mut any = false;
        if dynamic { out.put(b"DYNAMIC RELOCATION RECORDS"); }
        for (i, s) in self.elf.sections.iter().enumerate() {
            if !self.visible(s) { continue; }
            let table = if dynamic {
                if s.kind != 4 { continue; }
                s
            } else {
                if !self.opt.selected(s.name, out) || self.relocs[i] == 0 { continue; }
                &self.elf.sections[self.relocs[i]]
            };
            if table.size == 0 { continue; }
            if !dynamic { out.put(b"RELOCATION RECORDS FOR ["); out.put(s.name); out.put(b"]:\n"); }
            else if !any { out.byte(b'\n'); }
            if !dynamic || !any { out.put(RELOC_HEADER); }
            any = true;
            for row in self.elf.bytes(table)?.as_chunks::<24>().0 {
                let at = qword(row, 0).checked_sub(if dynamic || self.elf.relocatable { 0 } else { s.addr })?;
                if at < self.opt.start || at > self.opt.stop { continue; }
                tab.relocation(self, row, out, at, false)?; out.byte(b'\n');
            }
            if !dynamic { out.put(b"\n\n"); }
        }
        if dynamic {
            if !any { out.put(b" (none)"); }
            out.put(b"\n\n");
        } else if !any && self.elf.section(19).is_some() {
            out.put(path); out.put(b": This file does not contain any ordinary relocations.\n");
            out.put(path); out.put(b": It does however contain RELR relocations.  These can be displayed by the readelf program\n");
        }
        Some(())
    }
}

fn reloc_name(n: usize) -> Option<&'static [u8]> {
    Some(match n {
        0 => b"NONE", 1 => b"64", 2 => b"PC32", 3 => b"GOT32", 4 => b"PLT32", 5 => b"COPY",
        6 => b"GLOB_DAT", 7 => b"JUMP_SLOT", 8 => b"RELATIVE", 9 => b"GOTPCREL", 10 => b"32",
        11 => b"32S", 12 => b"16", 13 => b"PC16", 14 => b"8", 15 => b"PC8", 16 => b"DTPMOD64",
        17 => b"DTPOFF64", 18 => b"TPOFF64", 19 => b"TLSGD", 20 => b"TLSLD", 21 => b"DTPOFF32",
        22 => b"GOTTPOFF", 23 => b"TPOFF32", 24 => b"PC64", 25 => b"GOTOFF64", 26 => b"GOTPC32",
        27 => b"GOT64", 28 => b"GOTPCREL64", 29 => b"GOTPC64", 30 => b"GOTPLT64", 31 => b"PLTOFF64",
        32 => b"SIZE32", 33 => b"SIZE64", 34 => b"GOTPC32_TLSDESC", 35 => b"TLSDESC_CALL",
        36 => b"TLSDESC", 37 => b"IRELATIVE", 38 => b"RELATIVE64", 41 => b"GOTPCRELX",
        42 => b"REX_GOTPCRELX", _ => return None,
    })
}
