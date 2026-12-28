use super::*;
use symbols::{Field, Symbols};

#[derive(Clone, Copy)]
struct Reloc { at: u64, info: u64, kind: usize, sym: usize, addend: Option<i64> }

impl Reloc {
    fn parse(b: &[u8], wide: bool) -> Self {
        let w = if wide { 8 } else { 4 };
        let info = addr(b, w, wide);
        let addend = (b.len() > w*2).then(|| {
            let n = addr(b, w*2, wide);
            if wide { n as i64 } else { n as i32 as i64 }
        });
        let shift = if wide { 32 } else { 8 };
        Self { at: addr(b, 0, wide), info, kind: (info as usize) & ((1 << shift)-1), sym: (info >> shift) as usize, addend }
    }
    fn print(&self, img: &Image, out: &mut Out, tab: Option<&Symbols>, got: bool) -> Option<()> {
        let wide = img.opt.wide;
        let width = if wide { 22 } else { 17 };
        if !got {
            let digits = if !img.elf.wide { 8 } else if wide { 16 } else { 12 };
            out.hex(self.at, digits); out.bytes(b"  "); out.hex(self.info, digits); out.byte(b' ');
        }
        let ty = kind(img.machine, self.kind)?.as_bytes();
        out.left(if wide { ty } else { &ty[..ty.len().min(width)] }, width);
        if self.sym != 0 {
            let table = tab?;
            let sym = table.get(self.sym)?;
            let name = table.name(&img.elf, &sym)?;
            out.byte(b' ');
            if !got {
                if sym.info & 15 == 10 && img.h[7] == 3 {
                    let start = out.buf.len();
                    let width = if img.elf.wide { 14 } else { 8 };
                    table.versioned(out, img.opt, self.sym, name, Field::Resolver(width))?;
                    let used = out.buf.len() - start;
                    out.bytes(b"()"); pad(&mut out.buf, width, used, b' '); out.byte(b' ');
                } else {
                    out.hex(sym.value, img.width*2);
                    out.bytes(if img.elf.wide { b" " } else { b"   " });
                }
            }
            table.versioned(out, img.opt, self.sym, name, if got { Field::Got } else { Field::Relocation })?;
            if let Some(n) = self.addend {
                out.bytes(if n < 0 { b" - " } else { b" + " }); out.hex(n.unsigned_abs(), 1);
            }
        } else if let Some(n) = self.addend {
            pad(&mut out.buf, if got { 1 } else if img.elf.wide { 20 } else { 12 }, 0, b' ');
            out.hex(n as u64, 1);
        }
        out.byte(b'\n');
        Some(())
    }
}

impl Image<'_> {
    fn relocation_data(&self, s: &Section) -> Option<Vec<u8>> {
        let fields = match s.kind { 4 => 3, 9 => 2, 19 => 1, _ => return None };
        if s.stride != self.width*fields || !s.size.is_multiple_of(s.stride as u64) || s.info >= self.elf.sections.len() { return None; }
        self.elf.bytes(s)
    }
    fn dynamic_stride(&self, s: &Section, out: &mut Out, print: bool) -> Option<bool> {
        let (tag, name) = match s.kind {
            4 => (9, "RELAENT"), 9 => (19, "RELENT"), 19 => (37, "RELRENT"), _ => return None,
        };
        if self.tag(tag) == Some(s.stride as u64) { return Some(true); }
        if print { put!(out, "<missing or corrupt dynamic tag: DT_{name}>\n"); }
        Some(false)
    }
    pub(super) fn relocations(&self, out: &mut Out, regular: Option<&Symbols>, dynamic: Option<&Symbols>) -> Option<()> {
        let mut found = false;
        let mut emit = |s: &Section, source: Option<&str>| {
            let is_relr = s.kind == 19;
            found = true;
            let data = self.relocation_data(s)?;
            let count = data.len() / s.stride;
            out.reserve(count*48)?;
            if let Some(tag) = source {
                put!(out, "\n'{tag}' relocation section at offset 0x{:x} contains {} bytes", s.addr, data.len());
            } else {
                out.bytes(b"\nRelocation section '"); out.bytes(s.name);
                put!(out, "' at offset 0x{:x} contains {count} {}", s.off, entries(count));
                if is_relr {
                    let n: usize = data.chunks_exact(self.width).map(|b| {
                        let v = addr(b, 0, self.elf.wide);
                        if v & 1 == 0 { 1 } else { (v >> 1).count_ones() as usize }
                    }).sum();
                    put!(out, " which relocate {n} locations");
                }
            }
            out.bytes(b":\n");
            if source.is_some() && !self.dynamic_stride(s, out, true)? { return Some(()); }
            if is_relr {
                return self.relr(out, &data, if source.is_some() { dynamic } else { regular });
            }
            out.bytes(match (self.elf.wide, self.opt.wide) {
                (true, true) => b"    Offset             Info             Type               Symbol's Value  Symbol's Name",
                (true, false) => b"  Offset          Info           Type           Sym. Value    Sym. Name",
                (false, true) => b" Offset     Info    Type                Sym. Value  Symbol's Name",
                (false, false) => b" Offset     Info    Type            Sym.Value  Sym. Name",
            });
            if s.kind == 4 { out.bytes(b" + Addend"); }
            out.byte(b'\n');
            let tab = if source.is_some() { dynamic }
                else { regular.filter(|t| t.index == s.link).or_else(|| dynamic.filter(|t| t.index == s.link)) };
            if s.link != 0 && tab.is_none() { return None; }
            for b in data.chunks_exact(s.stride) {
                out.room()?;
                Reloc::parse(b, self.elf.wide).print(self, out, tab, false)?;
            }
            Some(())
        };
        if self.opt.dynamic {
            for (tag, size, name) in [(17,18,"REL"), (7,8,"RELA"), (36,35,"RELR"), (23,2,"PLT")] {
                if let Some(at) = self.tag(tag) {
                    let len = self.tag(size)?;
                    if len == 0 { continue; }
                    let s = self.elf.sections.iter().find(|s| s.addr == at && s.size == len)?;
                    emit(s, Some(name))?;
                }
            }
        } else {
            for s in &self.elf.sections {
                if matches!(s.kind, 4 | 9 | 19) && s.size != 0 { emit(s, None)?; }
            }
        }
        if !found {
            out.bytes(if self.opt.dynamic { b"\nThere are no dynamic relocations in this file.\n" }
                else { b"\nThere are no relocations in this file.\n" });
        }
        Some(())
    }

    fn relr(&self, out: &mut Out, data: &[u8], tab: Option<&Symbols>) -> Option<()> {
        let wide = self.elf.wide;
        out.bytes(if wide { b"Index: Entry            Address           Symbolic Address\n" }
            else { b"Index: Entry    Address   Symbolic Address\n" });
        let first = addr(data.get(..self.width)?, 0, wide);
        if first & 1 != 0 { return None; }
        let mut sections: Vec<_> = self.elf.sections.iter().filter(|s| s.allocated() && s.size != 0).collect();
        sections.sort_by_key(|s| s.addr);
        let mut section = sections.iter().position(|s| s.addr <= first && first < s.addr+s.size)?;
        let minimum = sections[section].addr;
        let mut names = vec![];
        if let Some(t) = tab {
            for b in t.data.chunks_exact(t.stride) {
                let s = Raw::parse(b, wide);
                if s.value < minimum || s.sec == 0 || s.sec >= 0xff00 || s.name == 0 { continue; }
                names.push((s.value, s.info >> 4 == 1, core::cmp::Reverse(t.name(&self.elf, &s)?)));
            }
            names.sort_unstable();
        }
        let mut n = 0;
        packed(data, self.width, |i, value, at, lead| {
            out.room()?;
            if lead {
                put!(out, "{i:04}:  "); out.hex(value, self.width*2); out.byte(b' ');
            } else { pad(&mut out.buf, self.width*2+8, 0, b' '); }
            out.hex(at, self.width*2); out.bytes(b"  ");
            while section < sections.len() && sections[section].addr + sections[section].size <= at { section += 1; }
            let sec = *sections.get(section)?;
            if sec.addr > at { return None; }
            while n < names.len() && names[n].0 <= at { n += 1; }
            let (start, label) = if n > 0 && names[n-1].0 >= sec.addr {
                (names[n-1].0, names[n-1].2.0)
            } else { (sec.addr, sec.name) };
            if at - start > 0xfffff { out.bytes(b"<no sym>\n"); return Some(()); }
            out.name(label, if self.opt.wide || self.opt.extra { usize::MAX } else if start < at { 28 } else { 38 }, self.opt.silent);
            if start < at { out.bytes(b" + 0x"); out.hex(at-start, 1); }
            out.byte(b'\n');
            Some(())
        })
    }

    pub(super) fn got(&self, out: &mut Out, dynamic: Option<&Symbols>) -> Option<()> {
        let sections = &self.elf.sections;
        if self.opt.dynamic {
            if self.tag(36).is_some() { return None; }
            if ![7,17,23].iter().any(|&tag| self.tag(tag).is_some()) { return Some(()); }
            for s in sections.iter().filter(|s| matches!(s.kind, 4 | 9) && s.allocated() && s.size != 0) {
                if !self.dynamic_stride(s, out, !self.opt.has(RELOCS))? { return Some(()); }
            }
        } else if !sections.iter().any(|s| matches!(s.kind, 4 | 9 | 19) && s.size != 0) { return Some(()); }
        let mut found = false;
        let w = self.width;
        for s in sections.iter().filter(|s| matches!(s.name,b".got" | b".got.plt")) {
            if !matches!(self.machine,3|62) || s.kind != 1 || self.elf.relocatable { return None; }
            found = true;
            let count = s.size as usize / w;
            if count > 1 << 19 || count*w != s.size as usize { return None; }
            let mut relocs = vec![None;count];
            let mut any = false;
            let mut add = |r: Reloc| {
                if r.at >= s.addr && r.at < s.addr+s.size {
                    let off = (r.at - s.addr) as usize;
                    if !off.is_multiple_of(w) || relocs[off/w].replace(r).is_some() { return None; }
                }
                Some(())
            };
            for rel in sections.iter().filter(|r| matches!(r.kind,4 | 9 | 19) && r.allocated() && r.size != 0) {
                any = true;
                let data = self.relocation_data(rel)?;
                if rel.kind == 19 {
                    packed(&data, w, |_,_,at,_| add(Reloc { at, info: 0, sym: 0, kind: 8, addend: None }))?;
                } else {
                    for b in data.chunks_exact(rel.stride) { add(Reloc::parse(b,self.elf.wide))?; }
                }
            }
            if !any { continue; }
            let wide = self.opt.wide;
            out.bytes(b"\nGlobal Offset Table '"); out.bytes(s.name);
            put!(out, "' contains {count} {}:\n",entries(count));
            out.bytes(match (self.elf.wide,wide) {
                (true,true) => b"   Index:      Address          Reloc             Sym. Name + Addend/Value\n",
                (true,false) => b" Index:    Address       Reloc         Sym. Name + Addend/Value\n",
                (false,true) => b"   Index:  Address      Reloc             Sym. Name + Addend/Value\n",
                (false,false) => b" Index:  Address      Reloc        Sym. Name + Addend/Value\n",
            });
            let data = self.elf.bytes(s)?;
            for (i, slot) in relocs.into_iter().enumerate() {
                out.room()?;
                // GNU uses 32-bit words for implicit GOT values even on ELF64.
                let value = word(&data, i*4) as u64;
                out.decimal(i as u64, if wide {8} else {6}); out.bytes(b": ");
                out.hex(s.addr+(i*w) as u64, if !self.elf.wide {8} else if wide {16} else {12}); out.byte(b' ');
                if let Some(mut r) = slot {
                    if r.addend.is_none() { r.addend = Some(value as i64); }
                    r.print(self,out,dynamic,true)?;
                } else {
                    pad(&mut out.buf,if wide {23} else {18},0,b' ');
                    out.hex(value,1); out.byte(b'\n');
                }
            }
        }
        if !found { out.bytes(b"\nThere is no GOT section in this file.\n"); }
        Some(())
    }
}

fn kind(machine: u16, id: usize) -> Option<&'static str> {
    let name = match machine {
        62 => *["R_X86_64_NONE", "R_X86_64_64", "R_X86_64_PC32", "R_X86_64_GOT32", "R_X86_64_PLT32",
            "R_X86_64_COPY", "R_X86_64_GLOB_DAT", "R_X86_64_JUMP_SLOT", "R_X86_64_RELATIVE", "R_X86_64_GOTPCREL",
            "R_X86_64_32", "R_X86_64_32S", "R_X86_64_16", "R_X86_64_PC16", "R_X86_64_8", "R_X86_64_PC8",
            "R_X86_64_DTPMOD64", "R_X86_64_DTPOFF64", "R_X86_64_TPOFF64", "R_X86_64_TLSGD", "R_X86_64_TLSLD",
            "R_X86_64_DTPOFF32", "R_X86_64_GOTTPOFF", "R_X86_64_TPOFF32", "R_X86_64_PC64", "R_X86_64_GOTOFF64",
            "R_X86_64_GOTPC32", "R_X86_64_GOT64", "R_X86_64_GOTPCREL64", "R_X86_64_GOTPC64", "R_X86_64_GOTPLT64",
            "R_X86_64_PLTOFF64", "R_X86_64_SIZE32", "R_X86_64_SIZE64", "R_X86_64_GOTPC32_TLSDESC",
            "R_X86_64_TLSDESC_CALL", "R_X86_64_TLSDESC", "R_X86_64_IRELATIVE", "R_X86_64_RELATIVE64",
            "", "", "R_X86_64_GOTPCRELX", "R_X86_64_REX_GOTPCRELX"].get(id)?,
        3 => *["R_386_NONE", "R_386_32", "R_386_PC32", "R_386_GOT32", "R_386_PLT32", "R_386_COPY",
            "R_386_GLOB_DAT", "R_386_JUMP_SLOT", "R_386_RELATIVE", "R_386_GOTOFF", "R_386_GOTPC", "R_386_32PLT",
            "", "", "R_386_TLS_TPOFF", "R_386_TLS_IE", "R_386_TLS_GOTIE", "R_386_TLS_LE", "R_386_TLS_GD",
            "R_386_TLS_LDM", "R_386_16", "R_386_PC16", "R_386_8", "R_386_PC8", "R_386_TLS_GD_32", "R_386_TLS_GD_PUSH",
            "R_386_TLS_GD_CALL", "R_386_TLS_GD_POP", "R_386_TLS_LDM_32", "R_386_TLS_LDM_PUSH", "R_386_TLS_LDM_CALL",
            "R_386_TLS_LDM_POP", "R_386_TLS_LDO_32", "R_386_TLS_IE_32", "R_386_TLS_LE_32", "R_386_TLS_DTPMOD32",
            "R_386_TLS_DTPOFF32", "R_386_TLS_TPOFF32", "R_386_SIZE32", "R_386_TLS_GOTDESC", "R_386_TLS_DESC_CALL",
            "R_386_TLS_DESC", "R_386_IRELATIVE", "R_386_GOT32X"].get(id)?,
        183 => match id {
            257 => "R_AARCH64_ABS64", 258 => "R_AARCH64_ABS32", 260 => "R_AARCH64_PREL64", 261 => "R_AARCH64_PREL32",
            275 => "R_AARCH64_ADR_PREL_PG_HI21", 277 => "R_AARCH64_ADD_ABS_LO12_NC", 282 => "R_AARCH64_JUMP26",
            283 => "R_AARCH64_CALL26", 285 => "R_AARCH64_LDST32_ABS_LO12_NC", 286 => "R_AARCH64_LDST64_ABS_LO12_NC",
            311 => "R_AARCH64_ADR_GOT_PAGE", 312 => "R_AARCH64_LD64_GOT_LO12_NC", _ => return None,
        },
        40 => match id {
            0 => "R_ARM_NONE", 2 => "R_ARM_ABS32", 3 => "R_ARM_REL32", 28 => "R_ARM_CALL", 29 => "R_ARM_JUMP24",
            42 => "R_ARM_PREL31", 43 => "R_ARM_MOVW_ABS_NC", 44 => "R_ARM_MOVT_ABS", _ => return None,
        },
        243 => match id {
            1 => "R_RISCV_32", 2 => "R_RISCV_64", 19 => "R_RISCV_CALL_PLT", 20 => "R_RISCV_GOT_HI20",
            23 => "R_RISCV_PCREL_HI20", 24 => "R_RISCV_PCREL_LO12_I", 26 => "R_RISCV_HI20", 27 => "R_RISCV_LO12_I",
            35 => "R_RISCV_ADD32", 39 => "R_RISCV_SUB32", 51 => "R_RISCV_RELAX", 52 => "R_RISCV_SUB6",
            53 => "R_RISCV_SET6", 57 => "R_RISCV_32_PCREL", _ => return None,
        },
        247 => match id { 1 => "R_BPF_64_64", 10 => "R_BPF_64_32", _ => return None },
        _ => return None,
    };
    (!name.is_empty()).then_some(name)
}

impl Image<'_> {
    // Relocatable notes record their endpoints as references to section symbols.
    pub(super) fn apply(&self, index: usize, tab: &Symbols, data: &mut [u8]) -> Option<()> {
        for s in self.elf.sections.iter().filter(|s| matches!(s.kind,4|9) && s.info == index) {
            if s.link != tab.index || self.machine != 62 || !self.elf.wide || s.kind != 4 { return None; }
            for b in self.relocation_data(s)?.as_chunks::<24>().0 {
                let r = Reloc::parse(b, true);
                if r.kind != 1 { return None; }
                let value = tab.get(r.sym)?.value.wrapping_add_signed(r.addend?);
                data.get_mut(r.at as usize..)?.get_mut(..8)?.copy_from_slice(&value.to_le_bytes());
            }
        }
        Some(())
    }
}

fn packed(data: &[u8], width: usize, mut emit: impl FnMut(usize,u64,u64,bool) -> Option<()>) -> Option<()> {
    let mut base = 0u64;
    let mut last = None;
    // An even entry sets the address. An odd entry marks words after the previous entry.
    for (i, b) in data.chunks_exact(width).enumerate() {
        let value = addr(b, 0, width == 8);
        if i == 0 && value & 1 != 0 { return None; }
        let mut bits = if value & 1 == 0 {
            base = value;
            1
        } else { value >> 1 };
        if bits == 0 { return None; }
        let mut lead = true;
        while bits != 0 {
            let at = base.checked_add(bits.trailing_zeros() as u64 * width as u64)?;
            if last.is_some_and(|prev| prev >= at) { return None; }
            last = Some(at);
            emit(i,value,at,lead)?;
            lead = false;
            bits &= bits - 1;
        }
        let words = if value & 1 == 0 { 1 } else { width*8-1 };
        base = base.checked_add((words*width) as u64)?;
    }
    Some(())
}
