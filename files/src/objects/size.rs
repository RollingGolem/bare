use super::*;

impl Run {
    pub(super) fn size(&mut self, elf: &Elf, name: Name) -> Option<()> {
        let mut common = 0u64;
        if self.cfg.common {
            if let Some(sym) = elf.section(2) {
                for s in elf.symbols(&elf.bytes(sym)?) {
                    if s.sec == 0xfff2 { common = common.checked_add(s.size)?; }
                }
            }
        }
        if self.cfg.format == b's' { return self.sections(elf, name, common); }
        let gnu = self.cfg.format == b'g';
        let mut fields = [0u64, 0, common];
        for s in &elf.sections {
            if !s.allocated() { continue; }
            let i = if s.code() || !gnu && !s.writable() { 0 } else if s.bss() { 2 } else { 1 };
            fields[i] = fields[i].checked_add(s.size)?;
        }
        if self.out.is_empty() {
            self.out.extend_from_slice(if gnu { b"      text       data        bss      total filename\n" }
                else if self.cfg.radix == b'o' { b"   text\t   data\t    bss\t    oct\t    hex\tfilename\n" }
                else { b"   text\t   data\t    bss\t    dec\t    hex\tfilename\n" });
        }
        for (t, v) in self.total.iter_mut().zip(fields) { *t = t.checked_add(v)?; }
        self.summary(fields, name);
        Some(())
    }

    pub(super) fn summary(&mut self, fields: [u64; 3], name: Name) {
        let gnu = self.cfg.format == b'g';
        let (width, sep) = if gnu { (10, b' ') } else { (7, b'\t') };
        let radix = self.cfg.radix;
        let out = &mut self.out;
        let mut sum = 0u64;
        for v in fields {
            field(out, v, radix, width, true);
            out.push(sep);
            sum = sum.wrapping_add(v);
        }
        if gnu { field(out, sum, radix, width, true); }
        else {
            field(out, sum, if radix == b'o' { b'o' } else { b'd' }, width, false);
            out.push(sep);
            field(out, sum, b'x', width, false);
        }
        out.push(sep);
        filename(out, name, false);
        out.push(b'\n');
    }

    fn sections(&mut self, elf: &Elf, name: Name, common: u64) -> Option<()> {
        let visible = elf.sections.iter().filter(|s| match s.kind {
            0 | 2 | 18 => false,
            3 | 4 | 9 => s.allocated(),
            _ => true,
        });
        let (mut names, mut sum, mut addr) = (0, common, 0);
        for s in visible.clone() {
            names = names.max(s.name.len());
            sum = sum.checked_add(s.size)?;
            addr = addr.max(s.addr);
        }
        let radix = self.cfg.radix;
        let width = |v| 3 + 4.max(digits(v, radix, &mut [0; 24]).len() + prefix(radix).len());
        let (sizes, addrs) = (width(sum), width(addr));
        let out = &mut self.out;
        if out.len() + (names + sizes + addrs + 1) * (elf.sections.len() + 3) > LIMIT { return None; }
        filename(out, name, true);
        out.extend(b":\nsection");
        pad(out, names, 7, b' ');
        pad(out, sizes, 4, b' ');
        out.extend(b"size");
        pad(out, addrs, 4, b' ');
        out.extend(b"addr\n");
        let mut row = |label: &[u8], size, addr| {
            out.extend_from_slice(label);
            pad(out, names, label.len(), b' ');
            field(out, size, radix, sizes, true);
            if let Some(v) = addr { field(out, v, radix, addrs, true); }
            out.push(b'\n');
        };
        for s in visible { row(s.name, s.size, Some(s.addr)); }
        if self.cfg.common { row(b"*COM*", common, Some(0)); }
        row(b"Total", sum, None);
        out.extend(b"\n\n");
        Some(())
    }
}

fn filename(out: &mut Vec<u8>, name: Name, sysv: bool) {
    out.extend_from_slice(name.path);
    if sysv { out.extend(b"  "); }
    if let Some(a) = name.archive { out.extend(b" (ex "); out.extend_from_slice(a); out.push(b')'); }
}

fn prefix(radix: u8) -> &'static [u8] { match radix { b'x' => b"0x", b'o' => b"0", _ => b"" } }
fn field(out: &mut Vec<u8>, v: u64, radix: u8, width: usize, decorate: bool) {
    let mut buf = [0; 24];
    let num = digits(v, radix, &mut buf);
    let pre = if decorate { prefix(radix) } else { b"" };
    pad(out, width, pre.len() + num.len(), b' ');
    out.extend_from_slice(pre);
    out.extend_from_slice(num);
}
