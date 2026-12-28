use super::*;

impl Image<'_> {
    pub(super) fn notes(&self, out: &mut Out, regular: Option<&symbols::Symbols>) -> Option<()> {
        let sep = if self.opt.wide { b'\t' } else { b'\n' };
        for (index, section) in self.elf.sections.iter().enumerate() {
            if section.kind != 7 || section.size == 0 { continue; }
            if !matches!(section.align, 0 | 1 | 2 | 4 | 8) { return None; }
            let mut data = self.elf.bytes(section)?;
            let mut label = None;
            if section.name == b".gnu.build.attributes" {
                if let Some(t) = regular {
                    if self.elf.relocatable { self.apply(index, t, &mut data)?; }
                    for sym in self.elf.symbols(&t.data) {
                        if sym.value != 0 || sym.name == 0 { continue; }
                        let ty = sym.info & 15;
                        if matches!(ty, 1 | 4) || ty == 0 && sym.info >> 4 == 1 {
                            label = Some((string(t.strings, sym.name)?,sym.size));
                            if ty == 1 { break; }
                        }
                    }
                }
            }
            out.room()?;
            out.bytes(b"\nDisplaying notes found in: "); out.bytes(section.name);
            out.bytes(b"\n  Owner                Data size \tDescription\n");
            let mut b = data.as_slice();
            let mut previous = 0u64;
            while !b.is_empty() {
                out.room()?;
                let header = b.get(..12)?;
                let (n, len, ty) = (word(header, 0), word(header, 4), word(header, 8));
                let start = 12 + n.next_multiple_of(4);
                let owner = b.get(12..12+n)?;
                let d = b.get(start..start+len)?;
                b = b.get(start + len.next_multiple_of(4)..)?;
                if owner == b"GA$\x013a1\0" && ty == 0x100 && len == self.width*2 {
                    out.bytes(b"  "); out.left(b"GA$<version>3a1", if self.opt.wide { 29 } else { 21 });
                    put!(out, "0x{len:08x}\tOPEN"); out.byte(sep);
                    let lo = addr(d, 0, self.elf.wide);
                    let mut hi = addr(d, self.width, self.elf.wide);
                    if hi == 0 && lo == 0 { hi = label.map_or(0, |t| t.1); }
                    if hi < lo { return None; }
                    out.bytes(b"    Applies to region from ");
                    if lo == 0 { out.byte(b'0'); } else { put!(out, "0x{lo:x}"); }
                    if hi != 0 { put!(out, " to 0x{hi:x}"); }
                    if let Some((s,_)) = label.filter(|_| lo == 0) { out.bytes(b" ("); out.bytes(s); out.byte(b')'); }
                    out.byte(b'\n');
                    if lo > (previous.saturating_add(15) & !15) && previous != 0 &&
                        self.elf.sections.iter().any(|s| s.code() && s.addr <= previous && lo < s.addr+s.size) {
                        out.message(false, &[format!("Warning: Gap in build notes detected from 0x{:x} to 0x{:x}", previous+1,lo-1).as_bytes()])?;
                    }
                    previous = hi;
                    continue;
                }
                out.bytes(b"  "); out.left(string(owner, 0)?, 21);
                put!(out, "0x{len:08x}\t");
                match (owner,ty) {
                    (b"GNU\0", 1) if len == 16 && word(d, 0) == 0 => {
                        out.bytes(b"NT_GNU_ABI_TAG (ABI version tag)"); out.byte(sep);
                        put!(out, "    OS: Linux, ABI: {}.{}.{}", word(d,4), word(d,8), word(d,12));
                    }
                    (b"GNU\0", 3) if (1..=256).contains(&len) => {
                        out.bytes(b"NT_GNU_BUILD_ID (unique build ID bitstring)"); out.byte(sep);
                        out.bytes(b"    Build ID: ");
                        for &c in d { out.hex(c as u64, 2); }
                    }
                    (b"GNU\0", 5) if matches!(self.machine, 3 | 62) => {
                        out.bytes(b"NT_GNU_PROPERTY_TYPE_0"); out.byte(sep);
                        self.properties(out, d)?;
                    }
                    (b"FDO\0", 0xcafe1a7e | 0x407c0c0a) => {
                        let package = ty == 0xcafe1a7e;
                        let text = string(d, 0)?;
                        if !printable(text) || d[text.len()..].iter().any(|&c| c!=0) { return None; }
                        out.bytes(if package { b"FDO_PACKAGING_METADATA" } else { b"FDO_DLOPEN_METADATA" }); out.byte(sep);
                        out.bytes(if package { b"    Packaging Metadata: " } else { b"    Dlopen Metadata: " }); out.bytes(text);
                    }
                    (b"stapsdt\0", 3) => {
                        let w = self.width;
                        let header = d.get(..w*3)?;
                        let provider = string(d, w*3)?;
                        let name = string(d, w*3+provider.len()+1)?;
                        let args = string(d, w*3+provider.len()+name.len()+2)?;
                        if len != w*3+provider.len()+name.len()+args.len()+3 { return None; }
                        out.bytes(b"NT_STAPSDT (SystemTap probe descriptors)"); out.byte(sep);
                        out.bytes(b"    Provider: "); out.bytes(provider);
                        out.bytes(b"\n    Name: "); out.bytes(name);
                        out.bytes(b"\n    Location: 0x"); out.hex(addr(header, 0, self.elf.wide), w*2);
                        out.bytes(b", Base: 0x"); out.hex(addr(header, w, self.elf.wide), w*2);
                        out.bytes(b", Semaphore: 0x"); out.hex(addr(header, 2*w, self.elf.wide), w*2);
                        out.bytes(b"\n    Arguments: "); out.bytes(args);
                    }
                    (b"Go\0\0", 4) | (b"qt-project!\0", 0x74510001) | (b"NVIDIA Corporation\0", 0) if len < 1 << 20 => {
                        if ty == 4 { out.bytes(b"GO BUILDID"); } else { put!(out, "Unknown note type: (0x{ty:08x})"); }
                        out.byte(sep); out.bytes(b"   description data: ");
                        for &c in d { out.hex(c as u64, 2); out.byte(b' '); }
                    }
                    _ => return None,
                }
                out.byte(b'\n');
            }
        }
        Some(())
    }
    fn properties(&self, out: &mut Out, data: &[u8]) -> Option<()> {
        let stride = 12usize.next_multiple_of(self.width);
        if data.is_empty() || !data.len().is_multiple_of(stride) { return None; }
        const ISA: &[&str] = &["x86-64-baseline", "x86-64-v2", "x86-64-v3", "x86-64-v4"];
        const FEATURES: &[&str] = &["x86", "x87", "MMX", "XMM", "YMM", "ZMM", "FXSR", "XSAVE", "XSAVEOPT", "XSAVEC", "TMM", "MASK"];
        for (i,p) in data.chunks_exact(stride).enumerate() {
            out.room()?;
            if word(p,4) != 4 { return None; }
            if i == 0 { out.bytes(b"      Properties: "); }
            else { out.bytes(if self.opt.wide { b", " } else { b"\n\t" }); }
            let (what, names): (&str, &[&str]) = match word(p,0) {
                0xc0000002 => ("x86 feature", &["IBT", "SHSTK", "LAM_U48", "LAM_U57"]),
                0xc0008001 => ("x86 feature needed", FEATURES), 0xc0010001 => ("x86 feature used", FEATURES),
                0xc0008002 => ("x86 ISA needed", ISA), 0xc0010002 => ("x86 ISA used", ISA), _ => return None,
            };
            out.bytes(what.as_bytes()); out.bytes(b": ");
            let mut bits = word(p,8);
            if bits == 0 && word(p,0) & 0xffff != 2 { out.bytes(b"<None>"); }
            while bits != 0 {
                out.bytes(names.get(bits.trailing_zeros() as usize)?.as_bytes());
                bits &= bits-1;
                if bits != 0 { out.bytes(b", "); }
            }
        }
        Some(())
    }
}
