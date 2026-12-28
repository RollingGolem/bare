use super::*;

impl Image<'_> {
    pub(super) fn tag(&self, tag: u64) -> Option<u64> { self.tags.iter().find(|t| t.0 == tag).map(|t| t.1) }
    pub(super) fn read_dynamic(&mut self) -> Option<()> {
        let mut segments = self.programs.iter().filter(|p| p.kind == 2);
        let Some(s) = self.elf.section(6) else { return segments.next().is_none().then_some(()); };
        let p = segments.next()?;
        if segments.next().is_some() || (s.off, s.size) != (p.off, p.size)
            || s.stride != self.width * 2 || !s.size.is_multiple_of(s.stride as u64) || s.size > 65536 { return None; }
        let data = self.elf.bytes(s)?;
        for b in data.chunks_exact(s.stride) {
            let tag = addr(b, 0, self.elf.wide);
            self.tags.push((tag, addr(b, self.width, self.elf.wide)));
            if tag == 0 { return Some(()); }
        }
        None
    }
    pub(super) fn dynamic(&self, out: &mut Out, tab: Option<&symbols::Symbols>) -> Option<()> {
        let Some(s) = self.elf.section(6) else {
            out.bytes(b"\nThere is no dynamic section in this file.\n"); return Some(());
        };
        let data;
        let strings = if let Some(t) = tab.filter(|t| self.elf.sections[t.index].link == s.link) { t.strings }
            else { data = self.elf.bytes(self.linked(s)?)?; &data };
        let count = self.tags.len();
        put!(out, "\nDynamic section at offset 0x{:x} contains {count} {}:\n  Tag        Type                         Name/Value\n", s.off, entries(count));
        for &(tag, n) in &self.tags {
            out.room()?;
            let name = match tag {
                0..=37 => ["NULL", "NEEDED", "PLTRELSZ", "PLTGOT", "HASH", "STRTAB", "SYMTAB", "RELA",
                    "RELASZ", "RELAENT", "STRSZ", "SYMENT", "INIT", "FINI", "SONAME", "RPATH", "SYMBOLIC",
                    "REL", "RELSZ", "RELENT", "PLTREL", "DEBUG", "TEXTREL", "JMPREL", "BIND_NOW", "INIT_ARRAY",
                    "FINI_ARRAY", "INIT_ARRAYSZ", "FINI_ARRAYSZ", "RUNPATH", "FLAGS", "", "PREINIT_ARRAY",
                    "PREINIT_ARRAYSZ", "SYMTAB_SHNDX", "RELRSZ", "RELR", "RELRENT"][tag as usize],
                0x6ffffef5 => "GNU_HASH", 0x6ffffef6 => "TLSDESC_PLT", 0x6ffffef7 => "TLSDESC_GOT",
                0x6ffffff0 => "VERSYM", 0x6ffffff9 => "RELACOUNT", 0x6ffffffa => "RELCOUNT",
                0x6ffffffb => "FLAGS_1", 0x6ffffffc => "VERDEF", 0x6ffffffd => "VERDEFNUM",
                0x6ffffffe => "VERNEED", 0x6fffffff => "VERNEEDNUM",
                0x70000000 if self.machine == 62 => "DT_X86_64_PLT",
                0x70000001 if self.machine == 62 => "DT_X86_64_PLTSZ",
                0x70000003 if self.machine == 62 => "DT_X86_64_PLTENT",
                _ => return None,
            };
            if name.is_empty() { return None; }
            out.bytes(b" 0x"); out.hex(tag, self.width*2);
            put!(out, " ({name})");
            pad(&mut out.buf, 35 - self.width*2, name.len(), b' ');
            match tag {
                1 | 14 | 15 | 29 => {
                    let text = string(strings, n as usize)?;
                    if !printable(text) { return None; }
                    out.bytes(match tag {
                        1 => b"Shared library: [", 14 => b"Library soname: [",
                        15 => b"Library rpath: [", _ => b"Library runpath: [",
                    });
                    out.bytes(text); out.byte(b']');
                }
                2 | 8..=11 | 18 | 19 | 27 | 28 | 33 | 35 | 37 => put!(out, "{n} (bytes)"),
                24 => (),
                20 => out.bytes(match n { 7 => b"RELA", 17 => b"REL", _ => return None }),
                30 => flags(out, n, &["ORIGIN", "SYMBOLIC", "TEXTREL", "BIND_NOW", "STATIC_TLS"])?,
                0x6ffffffb => {
                    out.bytes(b"Flags: ");
                    flags(out, n, &["NOW", "GLOBAL", "GROUP", "NODELETE", "LOADFLTR", "INITFIRST", "NOOPEN",
                        "ORIGIN", "DIRECT", "TRANS", "INTERPOSE", "NODEFLIB", "NODUMP", "CONFALT", "ENDFILTEE",
                        "DISPRELDNE", "DISPRELPND", "NODIRECT", "IGNMULDEF", "NOKSYMS", "NOHDR", "EDITED",
                        "NORELOC", "SYMINTPOSE", "GLOBAUDIT", "SINGLETON", "STUB", "PIE"])?;
                }
                0x6ffffff9 | 0x6ffffffa | 0x6ffffffd | 0x6fffffff => out.decimal(n, 0),
                _ => { out.bytes(b"0x"); out.hex(n, 1); }
            }
            out.byte(b'\n');
        }
        Some(())
    }
}

fn flags(out: &mut Out, mut bits: u64, names: &[&str]) -> Option<()> {
    while bits != 0 {
        out.bytes(names.get(bits.trailing_zeros() as usize)?.as_bytes());
        bits &= bits - 1;
        if bits != 0 { out.byte(b' '); }
    }
    Some(())
}

impl Image<'_> {
    pub(super) fn histogram(&self, out: &mut Out) -> Option<()> {
        for (kind, tag) in [(5,4), (0x6ffffff6,0x6ffffef5)] {
            let Some(s) = self.elf.section(kind) else { continue; };
            if self.tag(tag) != Some(s.addr) { return None; }
            let data = self.elf.bytes(s)?;
            let gnu = kind != 5;
            let head = data.get(..if gnu { 16 } else { 8 })?;
            let buckets = word(head,0);
            let base = word(head,4);
            let start = if gnu { 16 + self.width*word(head,8) } else { 8 };
            let heads = data.get(start..start+buckets*4)?;
            let chain = data.get(start+buckets*4..)?;
            if !chain.len().is_multiple_of(4) || !gnu && chain.len() != base*4 { return None; }
            let mut counts = vec![0usize];
            let mut total = 0usize;
            for b in heads.as_chunks::<4>().0 {
                let mut index = word(b,0);
                let mut length = 0;
                while index != 0 {
                    let slot = if gnu { index.checked_sub(base)? } else { index };
                    let next = word(chain.get(slot*4..slot*4+4)?,0);
                    index = if !gnu { next } else if next & 1 != 0 { 0 } else { index+1 };
                    length += 1;
                    total += 1;
                    if total > chain.len()/4 || length > 65536 { return None; }
                }
                if counts.len() <= length { counts.resize(length+1,0); }
                counts[length] += 1;
            }
            if total == 0 || buckets == 0 { continue; }
            out.bytes(b"\nHistogram for ");
            if gnu { out.bytes(b"`.gnu.hash' "); }
            put!(out, "bucket list length (total of {buckets} bucket{}):\n Length  Number     % of total  Coverage\n",
                if buckets == 1 { "" } else { "s" });
            let mut seen = 0;
            for (i,count) in counts.into_iter().enumerate() {
                put!(out, "{i:7}  {count:<10} (");
                percent(out,count,buckets);
                out.byte(b')');
                if i != 0 { seen += count*i; out.bytes(b"    "); percent(out,seen,total); }
                out.byte(b'\n');
            }
        }
        Some(())
    }

    pub(super) fn versions(&self, out: &mut Out, dynamic: Option<&symbols::Symbols>) -> Option<()> {
        let mut found = false;
        for s in &self.elf.sections {
            let (label, n) = match s.kind {
                0x6fffffff => ("symbols", s.size as usize / 2),
                0x6ffffffd => ("definition", s.info),
                0x6ffffffe => ("needs", s.info), _ => continue,
            };
            found = true;
            let tab = dynamic?;
            put!(out, "\nVersion {label} section '");
            out.bytes(s.name);
            put!(out, "' contains {n} {}:\n Addr: 0x{:016x}  Offset: 0x{:08x}  Link: {} (", entries(n), s.addr, s.off, s.link);
            out.bytes(self.linked(s)?.name); out.bytes(b")\n");
            if s.kind == 0x6fffffff {
                if s.link != tab.index { return None; }
                out.reserve(n*18)?;
                for (i,line) in tab.versions.indices.chunks(8).enumerate() {
                    out.room()?;
                    put!(out, "  {:03x}:", i*4);
                    for b in line.as_chunks::<2>().0 {
                        let raw = half(b,0);
                        let id = (raw & 0x7fff) as usize;
                        if raw == 0x8001 { out.bytes(b"   1h             "); continue; }
                        let label = match id { 0 => b"*local*".as_slice(), 1 => b"*global*", _ => tab.versions.names.get(id)?.0 };
                        if label.is_empty() || !printable(label) { return None; }
                        put!(out, "{id:4x}");
                        out.bytes(if raw & 0x8000 != 0 { b"h(" } else { b" (" });
                        out.bytes(label); out.byte(b')');
                        pad(&mut out.buf, 12usize.abs_diff(label.len()), 1, b' ');
                    }
                    out.byte(b'\n');
                }
            } else {
                let data = self.elf.bytes(s)?;
                let imported = s.kind == 0x6ffffffe;
                let len = if imported { 16 } else { 20 };
                let mut at = 0;
                for i in 0..n {
                    out.room()?;
                    let head = data.get(at..at+len)?;
                    if half(head,0) != 1 { return None; }
                    if at == 0 { out.bytes(b"  000000: "); } else { put!(out, "  0x{at:04x}: "); }
                    let count = half(head, if imported { 2 } else { 6 });
                    let mut aux = at+word(head,len-8);
                    if imported {
                        out.bytes(b"Version: 1  File: "); out.bytes(string(tab.strings,word(head,4))?);
                        put!(out, "  Cnt: {count}\n");
                    } else {
                        put!(out, "Rev: 1  Flags: {}  Index: {}  Cnt: {count}  Name: ", version_flags(half(head,2))?,half(head,4));
                    }
                    for j in 0..count {
                        out.room()?;
                        let a = data.get(aux..aux+if imported { 16 } else { 8 })?;
                        if imported {
                            put!(out, "  0x{aux:04x}:   Name: "); out.bytes(string(tab.strings,word(a,8))?);
                            put!(out, "  Flags: {}  Version: {}\n", version_flags(half(a,4))?, half(a,6));
                        } else {
                            if j != 0 { put!(out, "  0x{aux:04x}: Parent {j}: "); }
                            out.bytes(string(tab.strings, word(a,0))?); out.byte(b'\n');
                        }
                        let step = word(a,a.len()-4);
                        if j+1 < count && step < a.len() { return None; }
                        aux += step;
                    }
                    let step = word(head,len-4);
                    if i+1 < n && step < len { return None; }
                    at += step;
                }
            }
        }
        if !found { out.bytes(b"\nNo version information found in this file.\n"); }
        Some(())
    }
}

fn version_flags(flags: u16) -> Option<&'static str> {
    Some(match flags { 0 => "none", 1 => "BASE", 2 => "WEAK", _ => return None })
}

fn percent(out: &mut Out, n: usize, d: usize) {
    let t = n*1000/d;
    let r = n*1000%d;
    let tenth = t + (2*r > d || 2*r == d && t&1 == 1) as usize;
    out.decimal((tenth/10) as u64,3); out.byte(b'.'); out.byte(b'0'+(tenth%10) as u8); out.byte(b'%');
}
