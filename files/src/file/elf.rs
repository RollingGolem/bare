use super::*;

// Small executables often fit the program headers, notes and interpreter
// in the first page. Larger ones only need a few extra table reads.
struct Elf<'a> { file: &'a Input, page: &'a [u8], wide: bool }
impl Elf<'_> {
    fn word(&self, b: &[u8], off: usize) -> Option<usize> {
        if self.wide { Some(u64::from_le_bytes(bytes(b, off)?) as usize) } else { le32(b, off) }
    }
    fn block<'a>(&'a self, off: usize, len: usize, scratch: &'a mut Vec<u8>) -> Option<&'a [u8]> {
        if let Some(b) = self.page.get(off..).and_then(|p| p.get(..len)) { return Some(b); }
        if len > 256 << 10 { return None; }
        self.file.read(off, len, scratch)?;
        Some(scratch)
    }
    fn programs(&self, sections: usize, d: &mut Vec<u8>) -> Option<bool> {
        let (stride, word, base) = if self.wide { (56, 8, 54) } else { (32, 4, 42) };
        let count = le16(self.page, base + 2)?;
        if count == 0 { d.extend(b", no program header"); return Some(self.file.mode & 0o111 != 0); }
        if count > 2048 || le16(self.page, base)? != stride { return None; }
        let off = self.word(self.page, 24 + word)?;
        let mut table = Vec::new();
        let mut scratch = Vec::new();
        let entries = self.block(off, count * stride, &mut table)?;
        let (mut pie, mut needed, mut dynamic, mut interp) = (false, false, false, Vec::new());
        for p in entries.chunks_exact(stride) {
            let ty = le32(p, 0)?;
            if ty == 4 && sections == 0 { return None; }
            if !matches!(ty, 2 | 3) { continue; }
            let start = self.word(p, word)?;
            let size = self.word(p, if self.wide { 32 } else { 16 })?;
            if size > 2024 { return None; }
            let b = self.block(start, size, &mut scratch)?;
            if ty == 3 {
                if b.last() != Some(&0) || !interp.is_empty() || b.len() < 2 || !b[..b.len()-1].iter().all(|&c| matches!(c, 32..=126)) { return None; }
                interp.extend_from_slice(&b[..b.len()-1]);
                continue;
            }
            if dynamic || !size.is_multiple_of(word * 2) { return None; }
            dynamic = true;
            for pair in b.chunks_exact(word * 2) {
                match self.word(pair, 0)? {
                    1 => needed = true, // DT_NEEDED
                    0x6ffffffb => pie = self.word(pair, word)? & 0x08000000 != 0, // DT_FLAGS_1
                    _ => (),
                }
            }
        }
        d.extend(if !dynamic { b", statically linked".as_slice() }
            else if pie && !needed && interp.is_empty() { b", static-pie linked".as_slice() }
            else { b", dynamically linked" });
        if !interp.is_empty() { d.extend(b", interpreter "); d.extend(interp); }
        Some(if dynamic { pie } else { self.file.mode & 0o111 != 0 })
    }
    fn sections(&self, count: usize, d: &mut Vec<u8>) -> Option<()> {
        if count == 0 { d.extend(b", no section header"); return Some(()); }
        let (stride, base, pos) = if self.wide { (64, 58, 24) } else { (40, 46, 16) };
        if count > 32768 || le16(self.page, base)? != stride { return None; }
        let mut table = Vec::new();
        let mut strings = Vec::new();
        let mut scratch = Vec::new();
        let off = self.word(self.page, if self.wide { 40 } else { 32 })?;
        let entries = self.block(off, count * stride, &mut table)?;
        let names = entries.get(le16(self.page, base + 4)? * stride..)?;
        let size = |s: &[u8]| self.word(s, if self.wide { 32 } else { 20 });
        let names = self.block(self.word(names, pos)?, size(names)?, &mut strings)?;
        let mut notes = Notes::default();
        let (mut symbols, mut debug) = (false, false);
        for sh in entries.chunks_exact(stride) {
            debug |= names.get(le32(sh, 0)?..)?.starts_with(b".debug_info\0");
            match le32(sh, 4)? {
                2 => symbols = true, // SHT_SYMTAB
                7 => notes.add(self.block(self.word(sh, pos)?, size(sh)?, &mut scratch)?, d)?,
                0x6ffffff5 => return None, // Solaris capabilities
                _ => (),
            }
        }
        if debug { d.extend(b", with debug_info"); }
        if symbols || debug { d.extend(b", not stripped"); } else { d.extend(b", stripped"); }
        if notes.count == 256 { d.extend(b", too many notes (256)"); }
        Some(())
    }
}

#[derive(Default)]
struct Notes { count: usize, build: bool, os: bool }
impl Notes {
    fn add(&mut self, mut b: &[u8], d: &mut Vec<u8>) -> Option<()> {
        while !b.is_empty() && self.count < 256 {
            self.count += 1;
            let (n, len, ty) = (le32(b, 0)?, le32(b, 4)?, le32(b, 8)?);
            if n == 0 && len == 0 { break; }
            let start = 12 + n.next_multiple_of(4);
            let owner = b.get(12..12 + n)?;
            let data = b.get(start..start + len)?;
            match (owner, ty) {
                (b"GNU\0", 3) if !self.build && (4..=20).contains(&len) => {
                    self.build = true;
                    d.extend(b", BuildID[");
                    d.extend(match len { 8 => "xxHash", 16 => "md5/uuid", 20 => "sha1", _ => "unknown" }.as_bytes());
                    d.extend(b"]=");
                    let hex = b"0123456789abcdef";
                    for &c in data { d.extend([hex[(c >> 4) as usize], hex[(c & 15) as usize]]); }
                }
                (b"GNU\0", 1) if !self.os && len == 16 => {
                    if le32(data, 0)? != 0 { return None; }
                    self.os = true;
                    put!(d, ", for GNU/Linux {}.{}.{}", le32(data, 4)?, le32(data, 8)?, le32(data, 12)?);
                }
                (b"Go\0\0", 4) if !self.build && len < 128 => {
                    if !data.iter().all(u8::is_ascii_graphic) { return None; }
                    self.build = true; d.extend(b", Go BuildID="); d.extend(data);
                }
                _ if owner.starts_with(b"GA") => (),
                (b"GNU\0" | b"FDO\0" | b"stapsdt\0" | b"Go\0\0" | b"Linux\0" | b"Xen\0" | b"qt-project!\0", _) => (),
                _ => return None,
            }
            b = b.get(start + len.next_multiple_of(4)..)?;
        }
        Some(())
    }
}

pub(super) fn identify(file: &Input, o: &Opt, b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    if o.keep || o.encoding < 16 { return None; }
    let wide = match *b.get(4)? { 1 => false, 2 => true, _ => return None };
    if o.format == HUMAN { d.extend(if wide { b"ELF 64-bit" } else { b"ELF 32-bit" }); }
    if b.len() < 18 || b[5] == 0 {
        if b.len() > 17 && b[6..].iter().any(|&c| c != 0) { return None; }
        if b.len() > 5 { d.extend(match b[5] { 0 => " invalid byte order", 1 => " LSB", 2 => " MSB", _ => return None }.as_bytes()); }
        if b.len() > 7 { d.extend(match b[7] { 0 => " (SYSV)", 3 => " (GNU/Linux)", _ => return None }.as_bytes()); }
        return Some(kind("application/octet-stream"));
    }
    if b[5] != 1 || b[6] > 1 || b[9..16] != [0; 7] { return None; }
    let abi = match b[7] { 0 => "SYSV", 3 => "GNU/Linux", _ => return None };
    let ty = le16(b, 16)?;
    let mut pie = file.mode & 0o111 != 0;
    let mut tail = Vec::new();
    if !o.no_elf && ty != 0 && b.len() > if wide { 64 } else { 52 } {
        let elf = Elf { file, page: b, wide };
        let count = le16(b, if wide { 60 } else { 48 })?;
        if matches!(ty, 2 | 3) && (ty == 3 || o.format == HUMAN) { pie = elf.programs(count, &mut tail)?; }
        if o.format == HUMAN { elf.sections(count, &mut tail)?; }
    }
    let (name, mime) = match ty {
        0 => ("no file type", "application/octet-stream"), 1 => ("relocatable", "application/x-object"),
        2 => ("executable", "application/x-executable"), 3 if pie => ("pie executable", "application/x-pie-executable"),
        3 => ("shared object", "application/x-sharedlib"), _ => return None,
    };
    if o.format == HUMAN {
        put!(d, " LSB {name},");
        if let Some(cpu) = le16(b, 18) {
            d.extend(match cpu {
                0 => " no machine,", 3 => " Intel i386,", 62 => " x86-64,", 183 => " ARM aarch64,", 247 => " eBPF,", _ => return None,
            }.as_bytes());
        }
        if let Some(v) = le32(b, 20) {
            d.extend(match v { 0 => " invalid version", 1 => " version 1", _ => return None }.as_bytes());
        }
        put!(d, " ({abi})");
        d.extend(tail);
    }
    Some(kind(mime))
}
