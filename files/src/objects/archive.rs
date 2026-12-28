use super::*;

fn decimal(s: &[u8]) -> Option<usize> {
    let s = s.trim_ascii();
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) { return None; }
    s.iter().try_fold(0usize, |v, &c| v.checked_mul(10)?.checked_add((c - b'0') as usize))
}
fn member_name<'a>(field: &'a [u8], names: &'a [u8]) -> Option<&'a [u8]> {
    if let Some(i) = field.strip_prefix(b"/") {
        let b = names.get(decimal(i)?..)?;
        let s = &b[..rt::memchr(&b[..b.len().min(4096)], b'\n')?];
        if s.contains(&0) { return None; }
        return s.strip_suffix(b"/");
    }
    if field.contains(&0) || field.starts_with(b"#1/") || field.starts_with(b"__.SYMDEF") { return None; }
    field.strip_suffix(b"/")
}

impl Run {
    pub(super) fn archive(&mut self, file: File, path: &[u8], thin: bool) -> Option<()> {
        let dir = if thin { &path[..rt::memrchr(path, b'/').map_or(0, |i| i + 1)] } else { &[] };
        if self.cfg.multiple && self.cfg.format == b'b' && !self.cfg.size {
            self.out.push(b'\n');
            self.out.extend_from_slice(path);
            self.out.extend(b":\n");
        }
        let mut at = 8;
        let mut names = vec![];
        let mut index = None;
        while at < file.len {
            let h = file.read(at, 60)?;
            if &h[58..] != b"`\n" { return None; }
            let field = h[..16].trim_ascii_end();
            let len = if thin && !matches!(field, b"/" | b"/SYM64/" | b"//") { 0 } else { decimal(&h[48..58])? };
            let member = file.part(at + 60, len)?;
            match field {
                b"/" | b"/SYM64/" => if self.cfg.armap { index = Some((member, if field == b"/" { 4 } else { 8 })); },
                b"//" => names = member.read(0, len)?,
                _ => {
                    if let Some((table, width)) = index.take() { self.armap(file, &names, &table.read(0, table.len)?, width, dir)?; }
                    let mut item = Name { path: member_name(field, &names)?, archive: Some(path) };
                    if thin {
                        let full;
                        if !item.path.starts_with(b"/") { full = [dir, item.path].concat(); item.path = &full; }
                        self.file(item)?;
                    } else { self.object(member, item)?; }
                }
            }
            at += 60 + len + (len & 1);
        }
        Some(())
    }

    // GNU ar stores big-endian offsets followed by the NUL-terminated symbol names.
    fn armap(&mut self, file: File, names: &[u8], table: &[u8], width: usize, dir: &[u8]) -> Option<()> {
        let number = |s: &[u8]| s.iter().fold(0usize, |v, &b| (v << 8) | b as usize);
        let n = number(table.get(..width)?);
        if n == 0 { return Some(()); }
        let end = n.checked_add(1)?.checked_mul(width)?;
        let mut text = table.get(end..)?;
        self.out.extend(b"\nArchive index:\n");
        let (mut last, mut header) = (usize::MAX, vec![]);
        for offset in table[width..end].chunks_exact(width) {
            let at = number(offset);
            if at != last { header = file.read(at, 16)?; last = at; }
            let name = member_name(header.trim_ascii_end(), names)?;
            let sym = elf::string(text, 0)?;
            self.cfg.print_name(sym, &mut self.out)?;
            self.out.extend(b" in ");
            if !name.starts_with(b"/") { self.out.extend_from_slice(dir); }
            self.out.extend_from_slice(name);
            self.out.push(b'\n');
            if self.out.len() > LIMIT { return None; }
            text = &text[sym.len() + 1..];
        }
        Some(())
    }
}
