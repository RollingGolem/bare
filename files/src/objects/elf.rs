use super::*;

// Callers slice out a complete ELF record before indexing its fields.
pub fn half(b: &[u8], i: usize) -> u16 { u16::from_le_bytes(b[i..i + 2].try_into().unwrap()) }
pub fn word(b: &[u8], i: usize) -> usize { u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize }
pub fn addr(b: &[u8], i: usize, wide: bool) -> u64 {
    if wide { u64::from_le_bytes(b[i..i + 8].try_into().unwrap()) } else { word(b, i) as u64 }
}
pub fn string(b: &[u8], at: usize) -> Option<&[u8]> {
    let s = b.get(at..)?;
    Some(&s[..rt::memchr(&s[..s.len().min(1 << 20)], 0)?])
}

pub struct Section<'a> {
    pub name: &'a [u8], pub kind: usize, pub flags: u64, pub addr: u64, pub size: u64,
    pub off: usize, pub align: u64, pub link: usize, pub info: usize, pub stride: usize,
}
impl Section<'_> {
    pub fn allocated(&self) -> bool { self.flags & 2 != 0 }
    pub fn code(&self) -> bool { self.flags & 4 != 0 }
    pub fn writable(&self) -> bool { self.flags & 1 != 0 }
    pub fn bss(&self) -> bool { self.kind == 8 }
}
pub struct Elf<'a> {
    pub file: File, pub wide: bool, pub relocatable: bool, pub sections: Vec<Section<'a>>,
}
pub struct Raw { pub name: usize, pub info: u8, pub other: u8, pub sec: u16, pub value: u64, pub size: u64 }
impl Raw {
    pub fn parse(b: &[u8], wide: bool) -> Self {
        let i = if wide { 4 } else { 12 };
        Self { name: word(b, 0), info: b[i], other: b[i + 1], sec: half(b, i + 2),
            value: addr(b, if wide { 8 } else { 4 }, wide), size: addr(b, if wide { 16 } else { 8 }, wide) }
    }
}

impl<'a> Elf<'a> {
    pub fn bytes(&self, s: &Section) -> Option<Vec<u8>> { self.file.read(s.off, s.size as usize) }
    pub fn section(&self, kind: usize) -> Option<&Section<'_>> { self.sections.iter().find(|s| s.kind == kind) }
    pub fn symbols<'b>(&self, table: &'b [u8]) -> impl Iterator<Item = Raw> + 'b {
        let wide = self.wide;
        table.chunks_exact(if wide { 24 } else { 16 }).skip(1).map(move |b| Raw::parse(b, wide))
    }
    pub fn read(file: File, h: &[u8], strings: &'a mut Vec<u8>) -> Option<Self> {
        let wide = match *h.get(4)? { 1 => false, 2 => true, _ => return None };
        let h = h.get(..if wide { 64 } else { 52 })?;
        if !h.starts_with(b"\x7fELF") || h[5] != 1 || h[6] != 1 || !matches!(half(h, 16), 1..=3) { return None; }
        let off = addr(h, if wide { 40 } else { 32 }, wide) as usize;
        let last = h.len() - 6;
        let stride = half(h, last) as usize;
        let n = half(h, last + 2) as usize;
        let names = half(h, last + 4) as usize;
        if off == 0 || stride != if wide { 64 } else { 40 } || n == 0 || names == 0 || names >= n { return None; }
        let headers = file.read(off, n * stride)?;
        let parse = |b: &[u8]| Section { name: &[][..], kind: word(b, 4), flags: addr(b, 8, wide),
            addr: addr(b, if wide { 16 } else { 12 }, wide), off: addr(b, if wide { 24 } else { 16 }, wide) as usize,
            size: addr(b, if wide { 32 } else { 20 }, wide), link: word(b, if wide { 40 } else { 24 }),
            info: word(b, if wide { 44 } else { 28 }), align: addr(b, if wide { 48 } else { 32 }, wide),
            stride: addr(b, if wide { 56 } else { 36 }, wide) as usize };
        let names = parse(&headers[names * stride..]);
        if names.kind != 3 { return None; }
        *strings = file.read(names.off, names.size as usize)?;
        let mut name_bytes = 0;
        let mut sections = Vec::with_capacity(n);
        for b in headers.chunks_exact(stride) {
            let mut s = parse(b);
            s.name = string(strings, word(b, 0))?;
            name_bytes += s.name.len();
            if name_bytes > LIMIT || s.align != 0 && !s.align.is_power_of_two() { return None; }
            if !s.bss() { file.part(s.off, s.size as usize)?; }
            if matches!(s.kind, 2 | 11) && (s.stride != if wide { 24 } else { 16 }
                || s.size % s.stride as u64 != 0 || s.link >= n || s.size / s.stride as u64 > 2_000_000) { return None; }
            sections.push(s);
        }
        Some(Self { file, wide, relocatable: half(h, 16) == 1, sections })
    }
}

impl Run {
    pub(super) fn elf(&mut self, file: File, name: Name, h: &[u8]) -> Option<()> {
        let mut strings = vec![];
        let elf = Elf::read(file, h, &mut strings)?;
        let wide = elf.wide;
        let machine = half(h, 18);
        let generic: &[u8] = if wide { b"elf64-little" } else { b"elf32-little" };
        let target: &[u8] = match (wide, machine) {
            (true, 62) => b"elf64-x86-64", (false, 62) => b"elf32-x86-64", (false, 3) => b"elf32-i386",
            (true, 183) | (false, 40) | (_, 243) => generic, _ => return None,
        };
        if self.cfg.target != b"default" && self.cfg.target != target && self.cfg.target != generic {
            return self.invalid(name);
        }
        if !self.cfg.size && elf.sections.iter().any(|s| s.name.starts_with(b".gnu.lto_") || s.name.starts_with(b".llvm.lto")) {
            return None;
        }
        if self.cfg.size { self.size(&elf, name) } else { self.nm(&elf, name) }
    }
}

#[derive(Default)]
pub struct Versions<'a> {
    pub indices: Vec<u8>,
    pub names: Vec<(&'a [u8], bool)>,
}

impl<'a> Versions<'a> {
    pub fn read(elf: &Elf, sym: &Section, strings: &'a [u8]) -> Option<Self> {
        let mut versions = Self::default();
        let Some(v) = elf.section(0x6fffffff) else { return Some(versions) };
        if !matches!(sym.stride, 16 | 24) || v.size as usize != sym.size as usize / sym.stride * 2 { return None; }
        versions.indices = elf.bytes(v)?;
        let mut name_bytes = 0;
        // Each definition's first auxiliary record names it. A requirement names each imported version.
        for (kind, imported) in [(0x6ffffffd, false), (0x6ffffffe, true)] {
            let Some(sec) = elf.section(kind) else { continue };
            if sec.link != sym.link || sec.info > 32768 { return None; }
            let data = elf.bytes(sec)?;
            let mut row = data.as_slice();
            let mut remaining = 32768;
            let len = if imported { 16 } else { 20 };
            for i in 0..sec.info {
                let head = row.get(..len)?;
                let next = word(head, len - 4);
                let aux = word(head, len - 8);
                let end = if i + 1 == sec.info { row.len() } else { next };
                if aux < len || end < len { return None; }
                // lld may group all auxiliary records after the last header.
                let mut list = row.get(aux..)?;
                let count = if imported { half(head, 2) } else { 1 };
                remaining -= i32::from(count);
                if remaining < 0 { return None; }
                for j in 0..count {
                    let part = list.get(..if imported { 16 } else { 8 })?;
                    let (id, off) = if imported { (half(part, 6), word(part, 8)) } else { (half(head, 4), word(part, 0)) };
                    let id = (id & 0x7fff) as usize;
                    if id >= versions.names.len() { versions.names.resize(id + 1, (b"", false)); }
                    let name = string(strings, off)?;
                    name_bytes += name.len();
                    if name_bytes > LIMIT { return None; }
                    versions.names[id] = (name, imported);
                    if j + 1 < count {
                        let step = word(part, 12);
                        if step < 16 { return None; }
                        list = list.get(step..)?;
                    }
                }
                row = row.get(end..)?;
            }
        }
        Some(versions)
    }
}
