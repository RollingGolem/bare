use super::*;
mod labels;
use labels::{address, function_range, Label, Labels};

impl Image<'_> {
    pub(super) fn disassemble(&self, out: &mut Out, normal: &Table, dynamic: &Table) -> Option<()> {
        let o = self.opt;
        let labels = Labels::read(self, normal, dynamic)?;
        for (i, s) in self.elf.sections.iter().enumerate() {
            if !self.visible(s) || !o.selected(s.name, out)
                || o.sections.is_empty() && (s.bss() || !s.code() && !o.all_sections) { continue; }
            let Some((lo, hi)) = o.range(s) else { continue; };
            if s.flags & 0x800 != 0 || !s.code() && !s.bss() { return None; }
            out.room()?;
            out.put(b"\nDisassembly of section "); out.put(s.name); out.put(b":\n");
            let local = labels.section(i);
            let range = (s.addr+lo as u64, s.addr+hi as u64);
            let (start, end) = if let Some(name) = o.function {
                let Some(r) = function_range(local, name, range.0, range.1) else { continue; };
                r
            } else { range };
            let data = self.bytes(s, (start-s.addr) as usize, (end-s.addr) as usize)?;
            let relocs = if o.has(RELOC) && (!o.has(DYNRELOC) || dynamic.len() == 0) && self.relocs[i] != 0 {
                let mut data = self.elf.bytes(&self.elf.sections[self.relocs[i]])?;
                let rows = data.as_chunks_mut::<24>().0;
                if !rows.is_sorted_by_key(|row| qword(row, 0)) {
                    rows.sort_unstable_by_key(|row| qword(row, 0));
                    if rows.windows(2).any(|r| qword(&r[0], 0) == qword(&r[1], 0)) { return None; }
                }
                data
            } else { vec![] };
            let mut dump = Dump { img: self, s, sec: i, labels: &labels, local, relocs: &relocs,
                tab: normal, width: (width(s.addr+hi as u64)+1).next_multiple_of(4).min(16) };
            dump.blocks(out, &data, start)?;
        }
        Some(())
    }
}

struct Dump<'a> {
    img: &'a Image<'a>, s: &'a Section<'a>, sec: usize,
    labels: &'a Labels<'a>, local: &'a [Label<'a>], tab: &'a Table<'a>,
    relocs: &'a [u8], width: usize,
}

impl Dump<'_> {
    fn blocks(&mut self, out: &mut Out, data: &[u8], start: u64) -> Option<()> {
        let o = self.img.opt;
        let end = start + data.len() as u64;
        let mut at = start;
        let mut stop = self.local.partition_point(|l| l.addr <= at);
        while at < end {
            let label = self.local.get(stop.saturating_sub(1));
            let next = self.local.get(stop).map_or(end, |l| l.addr.min(end));
            stop += 1;
            if !o.prefix {
                out.byte(b'\n');
                address(out, self.s, o, at, label, true); out.put(b":\n");
            }
            let object = !o.all_sections && self.s.code() && label.is_some_and(|l| l.info & 15 == 1 && l.addr <= at);
            self.block(out, &data[(at-start) as usize..(next-start) as usize], at, label, object)?;
            at = next;
        }
        Some(())
    }

    fn line(&self, out: &mut Out, at: u64, label: Option<&Label>) {
        let o = self.img.opt;
        if o.prefix {
            address(out, self.s, o, at, label, !self.labels.is_empty()); out.byte(b' ');
        } else {
            if !o.no_addr {
                pad(&mut out.buf, self.width, width(at), b' ');
                out.hex(at, 1); out.byte(b':');
            }
            out.byte(b'\t');
        }
    }
    fn block(&mut self, out: &mut Out, mut bytes: &[u8], mut at: u64, label: Option<&Label>, object: bool) -> Option<()> {
        let o = self.img.opt;
        let raw = o.raw.unwrap_or(!o.prefix);
        let cols = if o.width != 0 { o.width } else if object { 16 } else { 7 };
        while !bytes.is_empty() {
            out.room()?;
            let zeros = if !o.zeroes && bytes[0] == 0 { bytes.iter().take_while(|&&b| b == 0).count() } else { 0 };
            let n;
            let skip = zeros >= 8 || zeros != 0 && zeros == bytes.len() && zeros < 3;
            if skip {
                n = if zeros == bytes.len() { zeros } else { zeros & !3 };
                out.put(b"\t...");
                if o.offsets && n != bytes.len() {
                    out.put(b" (skipping "); out.decimal(n, 0, b' '); out.put(b" zeroes, resuming at file offset: ");
                    out.number(self.s.off.checked_add((at-self.s.addr) as usize)?.checked_add(n)? as u64); out.byte(b')');
                }
            } else {
                self.line(out, at, label);
                let mut ins = x86::Instruction::new(bytes, o.intel);
                n = if object { cols.min(bytes.len()) } else { ins.decode()? };
                let first = if o.wide || o.prefix { n } else { n.min(cols) };
                if raw {
                    raw_bytes(out, &bytes[..first], cols);
                    out.put(if object { b"    " } else { b"\t" });
                }
                if !object {
                    ins.print(out, at + n as u64, |out, addr| {
                        let target = self.labels.target(self.img, self.sec, self.local, addr);
                        address(out, self.s, o, addr, target, false);
                    });
                } else {
                    for &b in &bytes[..n] { out.byte(if (32..=126).contains(&b) { b } else { b'.' }); }
                }
                if raw && first < n {
                    for (i, chunk) in bytes[first..n].chunks(cols).enumerate() {
                        out.byte(b'\n');
                        self.line(out, at+((i+1)*cols) as u64, label);
                        raw_bytes(out, chunk, 0);
                    }
                }
            }
            let next = at + n as u64;
            let mut inline = o.wide && !skip;
            while !self.relocs.is_empty() {
                let row = &self.relocs[..24];
                let addr = qword(row, 0).checked_add(if self.img.elf.relocatable { self.s.addr } else { 0 })?;
                if addr >= next { break; }
                self.relocs = &self.relocs[24..];
                if addr < at { continue; }
                if !inline { out.byte(b'\n'); }
                inline = false;
                out.put(if o.wide { b"\t" } else { b"\t\t\t" });
                self.tab.relocation(self.img, row, out, addr, true)?;
            }
            out.byte(b'\n');
            bytes = &bytes[n..];
            at = next;
        }
        Some(())
    }
}

fn raw_bytes(out: &mut Out, data: &[u8], cols: usize) {
    let start = out.buf.len();
    out.buf.resize(start + 3*cols.max(data.len()), b' ');
    for (d, &b) in out.buf[start..].as_chunks_mut::<3>().0.iter_mut().zip(data) {
        d[..2].copy_from_slice(&PAIR[b as usize]);
    }
}
