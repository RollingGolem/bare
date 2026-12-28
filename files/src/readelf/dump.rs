use super::*;

fn index(raw: &[u8]) -> Option<usize> {
    if raw.is_empty() { return Some(0); }
    let mut s = raw.trim_ascii_start();
    let negative = s.starts_with(b"-");
    if matches!(s.first(), Some(b'-' | b'+')) { s = &s[1..]; }
    let (radix, digits) = match s {
        [b'0', b'x' | b'X', rest @ ..] => (16, rest),
        [b'0', b'b' | b'B', rest @ ..] => (2, rest),
        [b'0', ..] => (8, s), _ => (10, s),
    };
    if digits.starts_with(b"+") { return None; }
    let n = usize::from_str_radix(core::str::from_utf8(digits).ok()?, radix).ok()?;
    (!negative || n == 0).then_some(n)
}

impl Image<'_> {
    pub(super) fn dump(&self, out: &mut Out) -> Option<()> {
        let sections = &self.elf.sections;
        let mut selected = vec![0u8; sections.len()];
        let mut missing = vec![];
        let mut names = vec![];
        for &(mode, name) in self.opt.dumps.iter().rev() {
            out.room()?;
            let flag = if mode == b'x' { 1 } else { 2 };
            if let Some(i) = index(name) {
                if i > i32::MAX as usize { return None; }
                if let Some(flags) = selected.get_mut(i) { *flags |= flag; }
                else { missing.push(i); }
            } else {
                let mut found = false;
                for (i,s) in sections.iter().enumerate() {
                    if s.name == name { selected[i] |= flag; found = true; }
                }
                if !found { names.push(name); }
            }
        }
        let warn = |out: &mut Out| {
            for &name in &names {
                out.message(false, &[b"Warning: Section '", name, b"' was not dumped because it does not exist"])?;
            }
            Some(())
        };
        warn(out)?;
        for s in sections {
            if matches!(s.kind, 4 | 9) && s.size != 0 { *selected.get_mut(s.info)? |= 4; }
        }
        for (s, flags) in sections.iter().zip(selected) {
            if flags & 3 == 0 { continue; }
            let data = if s.bss() { vec![] } else { self.elf.bytes(s)? };
            for (flag, kind) in [(1, b"Hex".as_slice()), (2, b"String")] {
                if flags & flag == 0 { continue; }
                out.room()?;
                if data.is_empty() {
                    out.bytes(b"Section '"); out.bytes(s.name); out.bytes(b"' has no data to dump.\n");
                    continue;
                }
                out.byte(b'\n'); out.bytes(kind); out.bytes(b" dump of section '"); out.bytes(s.name); out.bytes(b"':\n");
                if s.flags & 0x800 != 0 || s.name.starts_with(b".zdebug") && data.starts_with(b"ZLIB") {
                    out.bytes(b" NOTE: This section is compressed, but its contents have NOT been expanded for this dump.\n");
                }
                if flags & 4 != 0 { out.bytes(b" NOTE: This section has relocations against it, but these have NOT been applied to this dump.\n"); }
                if flag == 1 { hex(out, s.addr, &data)?; } else { strings(out, &data)?; }
            }
        }
        missing.sort_unstable();
        missing.dedup();
        for i in missing {
            out.room()?;
            out.message(true, &[b"Warning: Section ", bare::num::digits(i as u64, &mut [0;20]), b" was not dumped because it does not exist!"])?;
        }
        // The GOT report resolves named dump requests a second time when processing relocations.
        if self.opt.has(GOT) && sections.iter().any(|s| s.allocated() && matches!(s.kind,4 | 9 | 19) && s.size != 0) {
            warn(out)?;
        }
        Some(())
    }
}

fn hex(out: &mut Out, addr: u64, data: &[u8]) -> Option<()> {
    const DIGITS: &[u8;16] = b"0123456789abcdef";
    for (i, line) in data.chunks(16).enumerate() {
        out.room()?;
        out.bytes(b"  0x"); out.hex(addr+(i*16) as u64,8); out.byte(b' ');
        let start = out.buf.len();
        for chunk in line.chunks(4) {
            for &b in chunk {
                out.byte(DIGITS[(b>>4) as usize]); out.byte(DIGITS[(b&15) as usize]);
            }
            out.byte(b' ');
        }
        out.buf.resize(start+36,b' ');
        for &b in line { out.byte(if matches!(b,32..=126) { b } else { b'.' }); }
        out.byte(b'\n');
    }
    out.byte(b'\n');
    Some(())
}

// GNU prints the leading byte, then advances by the locale's multibyte character length.
fn multibyte(s: &[u8]) -> usize {
    if s[0] < 0xf4 { return bare::locale::decode(s, 0, true).1; }
    // glibc also accepts the original four- through six-byte encodings above U+10FFFF.
    let n = s[0].leading_ones() as usize;
    if n > 6 || s.len() < n || !s[1..n].iter().all(|&b| b & 0xc0 == 0x80)
        || s[0] == 0xf8 && s[1] < 0x88 || s[0] == 0xfc && s[1] < 0x84 { return 1; }
    n
}

fn strings(out: &mut Out, data: &[u8]) -> Option<()> {
    let utf8 = bare::locale::cur(0).utf8;
    let mut found = false;
    let mut i = 0;
    let mut continued = false;
    while i < data.len() {
        let c = data[i];
        if !(32..=126).contains(&c) { i += 1; continue; }
        out.room()?;
        found = true;
        if continued { out.bytes(b"            "); } else { put!(out, "  [{i:6x}]  "); }
        while i < data.len() && !matches!(data[i], 0 | b'\n') {
            if out.buf.len() >= LIMIT { return None; }
            let b = data[i];
            if b < 32 || b == 127 { out.byte(b'^'); out.byte(b+64); }
            else { out.byte(b); }
            i += if utf8 && b >= 0xc2 { multibyte(&data[i..]) } else { 1 };
        }
        let newline = data.get(i) == Some(&b'\n');
        if newline { out.bytes(b"\\n"); }
        continued = newline && data.get(i+1) != Some(&0);
        out.byte(b'\n');
        i += 1;
    }
    if found { out.byte(b'\n'); } else { out.bytes(b"  No strings found in this section.\n"); }
    Some(())
}
