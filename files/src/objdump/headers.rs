use super::*;

impl Image<'_> {
    pub(super) fn header(&self, out: &mut Out) {
        let mut flags = self.relocs.iter().any(|&i| i != 0) as u64;
        if self.elf.sections.iter().any(|s| matches!(s.kind, 2 | 11)) { flags |= 0x10; }
        flags |= match half(self.h, 16) { 2 => 0x102, 3 => 0x140, _ => 0 };
        out.put(b"architecture: i386:x86-64, flags 0x"); out.hex(flags, 8); out.put(b":\n");
        let first = out.buf.len();
        for (bit, name) in [(1, &b"HAS_RELOC"[..]), (2, b"EXEC_P"), (16, b"HAS_SYMS"), (64, b"DYNAMIC"), (256, b"D_PAGED")] {
            if flags & bit != 0 { out.flag(first, name); }
        }
        out.put(b"\nstart address 0x"); out.hex(qword(self.h, 24), 16); out.byte(b'\n');
    }

    pub(super) fn sections(&self, out: &mut Out) -> Option<()> {
        let o = self.opt;
        let sections = self.elf.sections.iter().enumerate().filter(|(_, s)| self.visible(s));
        let mut w = 13;
        if o.wide {
            for (_, s) in sections.clone() {
                if o.selected(s.name, out) { w = w.max(s.name.len()); }
            }
        }
        out.put(b"Sections:\nIdx "); out.left(b"Name", w);
        out.put(b" Size      VMA               LMA               File off  Algn");
        if o.wide { out.put(b"  Flags"); }
        out.byte(b'\n');
        for (n, (i, s)) in sections.enumerate() {
            if !o.selected(s.name, out) { continue; }
            out.room()?;
            let (size, align) = if compressed(s) && !o.has(CONTENTS) {
                let file = self.elf.file.part(s.off, s.size as usize)?;
                if s.flags & 0x800 != 0 {
                    let ch = file.read(0, 24)?;
                    let align = qword(&ch, 16);
                    if !matches!(word(&ch, 0), 1 | 2) || !align.is_power_of_two() { return None; }
                    (qword(&ch, 8), align)
                } else {
                    let ch = file.read(0, 12)?;
                    if !ch.starts_with(b"ZLIB") { return None; }
                    (qword(&ch, 4).swap_bytes(), s.align)
                }
            } else { (s.size, s.align) };
            out.decimal(n, 3, b' '); out.byte(b' '); out.left(s.name, w);
            out.byte(b' '); out.hex(size, 8);
            out.put(b"  "); out.hex(s.addr, 16); out.put(b"  "); out.hex(s.addr, 16);
            out.put(b"  "); out.hex(s.off as u64, 8); out.put(b"  2**");
            out.decimal(align.max(1).trailing_zeros() as usize, 0, b' ');
            out.put(if o.wide { b"  " } else { b"\n                  " });
            let first = out.buf.len();
            let debug = s.name.starts_with(b".debug") || s.name.starts_with(b".zdebug");
            if !s.bss() { out.flag(first, b"CONTENTS"); }
            if s.allocated() {
                out.flag(first, b"ALLOC");
                if !s.bss() { out.flag(first, b"LOAD"); }
            }
            if self.relocs[i] != 0 { out.flag(first, b"RELOC"); }
            if !s.writable() { out.flag(first, b"READONLY"); }
            if s.code() { out.flag(first, b"CODE"); }
            else if s.allocated() && !s.bss() { out.flag(first, b"DATA"); }
            if s.flags & 0x400 != 0 { out.flag(first, b"THREAD_LOCAL"); }
            if debug { out.flag(first, b"DEBUGGING"); }
            if s.flags & 0x80000000 != 0 { out.flag(first, b"EXCLUDE"); }
            if s.kind == 17 {
                out.flag(first, b"GROUP");
                match word(&self.elf.file.read(s.off, 4)?, 0) {
                    0 => (), 1 => out.flag(first, b"LINK_ONCE_DISCARD"), _ => return None,
                }
            }
            if debug || s.name.starts_with(b".gnu.build.attributes") { out.flag(first, b"OCTETS"); }
            if compressed(s) { out.flag(first, b"COMPRESSED"); }
            out.byte(b'\n');
        }
        Some(())
    }

    pub(super) fn contents(&self, out: &mut Out) -> Option<()> {
        let o = self.opt;
        for s in &self.elf.sections {
            if !self.visible(s) || !o.selected(s.name, out) || s.bss() && o.sections.is_empty() { continue; }
            let Some((lo, hi)) = o.range(s) else { continue; };
            let w = width(s.addr + hi as u64 - 1).max(4);
            out.reserve((hi-lo).div_ceil(16).checked_mul(56+w)?)?;
            let data = self.bytes(s, lo, hi)?;
            out.put(b"Contents of section "); out.put(s.name); out.byte(b':');
            if o.offsets {
                out.put(b"  (Starting at file offset: "); out.number(s.off.checked_add(lo)? as u64); out.byte(b')');
            }
            out.byte(b'\n');
            if compressed(s) {
                out.put(b" NOTE: This section is compressed, but its contents have NOT been expanded for this dump.\n");
            }
            for (i, bytes) in data.chunks(16).enumerate() {
                let at = lo + i*16;
                out.byte(b' '); out.hex(s.addr + at as u64, w); out.byte(b' ');
                let mut line = [b' '; 54];
                line[53] = b'\n';
                for (j, &b) in bytes.iter().enumerate() {
                    let pos = 2*j + ((at & 3) + j) / 4;
                    line[pos..pos+2].copy_from_slice(&PAIR[b as usize]);
                    line[37+j] = if (32..=126).contains(&b) { b } else { b'.' };
                }
                out.put(&line);
            }
        }
        Some(())
    }

    pub(super) fn private(&self, out: &mut Out) -> Option<()> {
        if self.programs.is_empty() { return Some(()); }
        out.put(b"\nProgram Header:\n");
        for p in self.programs.as_chunks::<56>().0 {
            let kind = word(p, 0);
            let name: &[u8] = match kind {
                0 => b"NULL", 1 => b"LOAD", 2 => b"DYNAMIC", 3 => b"INTERP", 4 => b"NOTE",
                5 => b"SHLIB", 6 => b"PHDR", 7 => b"TLS", 0x6474e550 => b"EH_FRAME",
                0x6474e551 => b"STACK", 0x6474e552 => b"RELRO", 0x6474e553 => b"0x6474e553",
                _ => return None,
            };
            pad(&mut out.buf, 8, name.len(), b' '); out.put(name);
            out.put(b" off    0x"); out.hex(qword(p, 8), 16);
            out.put(b" vaddr 0x"); out.hex(qword(p, 16), 16);
            out.put(b" paddr 0x"); out.hex(qword(p, 24), 16);
            out.put(b" align 2**"); out.decimal(qword(p, 48).max(1).trailing_zeros() as usize, 0, b' ');
            out.put(b"\n         filesz 0x"); out.hex(qword(p, 32), 16);
            out.put(b" memsz 0x"); out.hex(qword(p, 40), 16);
            out.put(b" flags ");
            let flags = word(p, 4);
            if flags > 7 { return None; }
            for (bit, ch) in [(4,b'r'), (2,b'w'), (1,b'x')] { out.byte(if flags & bit != 0 { ch } else { b'-' }); }
            out.byte(b'\n');
        }
        let Some(s) = self.elf.section(6) else { return Some(()) };
        let names = self.elf.bytes(&self.elf.sections[s.link])?;
        let data = self.elf.bytes(s)?;
        out.put(b"\nDynamic Section:\n");
        for row in data.as_chunks::<16>().0 {
            let tag = qword(row, 0);
            if tag == 0 { return self.versions(out, &names, s.link); }
            let n = qword(row, 8);
            out.room()?;
            out.put(b"  "); out.left(tag_name(tag)?, 21);
            if matches!(tag, 1 | 14 | 15 | 29) { out.put(text(&names, n as usize)?); }
            else { out.put(b"0x"); out.hex(n, 16); }
            out.byte(b'\n');
        }
        None
    }

    fn versions(&self, out: &mut Out, names: &[u8], link: usize) -> Option<()> {
        for (kind, defs) in [(0x6ffffffd, true), (0x6ffffffe, false)] {
            let Some(s) = self.elf.section(kind) else { continue };
            if s.link != link || s.info > 32768 { return None; }
            let data = self.elf.bytes(s)?;
            let mut rows = data.as_slice();
            out.put(if defs { b"\nVersion definitions:\n" } else { b"\nVersion References:\n" });
            let mut remaining = 32768usize;
            let len = if defs { 20 } else { 16 };
            for i in 0..s.info {
                let row = rows.get(..len)?;
                if half(row, 0) != 1 { return None; }
                let count = half(row, if defs { 6 } else { 2 }) as usize;
                remaining = remaining.checked_sub(count)?;
                if count == 0 || word(row, len-8) < len { return None; }
                let mut aux = rows.get(word(row, len-8)..)?;
                if defs {
                    out.decimal(half(row, 4) as usize, 0, b' ');
                    out.put(b" 0x"); out.hex(half(row, 2) as u64, 2);
                    out.put(b" 0x"); out.hex(word(row, 8) as u64, 8); out.byte(b' ');
                } else {
                    out.put(b"  required from "); out.put(text(names, word(row, 4))?); out.put(b":\n");
                }
                for j in 0..count {
                    out.room()?;
                    let size = if defs { 8 } else { 16 };
                    let a = aux.get(..size)?;
                    if defs {
                        if j == 1 { out.byte(b'\t'); }
                        out.put(text(names, word(a, 0))?);
                        out.byte(if j == 0 { b'\n' } else { b' ' });
                    } else {
                        out.put(b"    0x"); out.hex(word(a, 0) as u64, 8);
                        out.put(b" 0x"); out.hex(half(a, 4) as u64, 2); out.byte(b' ');
                        out.decimal(half(a, 6) as usize, 2, b'0'); out.byte(b' ');
                        out.put(text(names, word(a, 8))?); out.byte(b'\n');
                    }
                    if j+1 < count {
                        let next = word(a, size-4);
                        if next < size { return None; }
                        aux = aux.get(next..)?;
                    }
                }
                if defs && count > 1 { out.byte(b'\n'); }
                if i+1 < s.info {
                    let next = word(row, len-4);
                    if next < len { return None; }
                    rows = rows.get(next..)?;
                }
            }
        }
        Some(())
    }
}

fn text(names: &[u8], index: usize) -> Option<&[u8]> {
    let s = string(names, index)?;
    printable(s).then_some(s)
}

fn tag_name(tag: u64) -> Option<&'static [u8]> {
    Some(match tag {
        1 => b"NEEDED", 2 => b"PLTRELSZ", 3 => b"PLTGOT", 4 => b"HASH", 5 => b"STRTAB",
        6 => b"SYMTAB", 7 => b"RELA", 8 => b"RELASZ", 9 => b"RELAENT", 10 => b"STRSZ",
        11 => b"SYMENT", 12 => b"INIT", 13 => b"FINI", 14 => b"SONAME", 15 => b"RPATH",
        16 => b"SYMBOLIC", 17 => b"REL", 18 => b"RELSZ", 19 => b"RELENT", 20 => b"PLTREL",
        21 => b"DEBUG", 22 => b"TEXTREL", 23 => b"JMPREL", 24 => b"BIND_NOW", 25 => b"INIT_ARRAY",
        26 => b"FINI_ARRAY", 27 => b"INIT_ARRAYSZ", 28 => b"FINI_ARRAYSZ", 29 => b"RUNPATH",
        30 => b"FLAGS", 32 => b"PREINIT_ARRAY", 33 => b"PREINIT_ARRAYSZ", 35 => b"RELRSZ",
        36 => b"RELR", 37 => b"RELRENT", 0x6ffffef5 => b"GNU_HASH", 0x6ffffff0 => b"VERSYM",
        0x6ffffff9 => b"RELACOUNT", 0x6ffffffa => b"RELCOUNT", 0x6ffffffb => b"FLAGS_1",
        0x6ffffffc => b"VERDEF", 0x6ffffffd => b"VERDEFNUM", 0x6ffffffe => b"VERNEED",
        0x6fffffff => b"VERNEEDNUM", _ => return None,
    })
}
