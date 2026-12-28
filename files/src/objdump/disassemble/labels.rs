use super::*;
use symbols::Name;

#[derive(Clone, Copy)]
pub(super) struct Label<'a> {
    pub name: Name<'a>, pub addr: u64, pub size: u64, pub info: u8, sec: usize, order: u32,
}
impl Label<'_> {
    fn rank(&self) -> (bool, bool, bool, bool, u64, &[u8]) {
        let kind = self.info & 15;
        (kind == 3, kind != 2, kind != 1, self.info >> 4 == 0, !self.size, self.name.base)
    }
    fn matches(&self, function: &[u8]) -> bool {
        if self.name.version == b"plt" { function.strip_suffix(b"@plt") == Some(self.name.base) }
        else { function == self.name.base }
    }
}

#[derive(Default)]
pub(super) struct Labels<'a> {
    list: Vec<Label<'a>>, by_addr: Vec<usize>, got: Vec<(u64, Label<'a>)>,
}
impl<'a> Labels<'a> {
    pub fn read(img: &'a Image, normal: &'a Table, dynamic: &'a Table) -> Option<Self> {
        let tab = if normal.len() > 1 { normal } else { dynamic };
        if tab.len() > 500000 { return None; }
        let mut labels = Self::default();
        let mut total = 0;
        for i in 1..tab.len() {
            let (sym, _, name) = tab.symbol(img, i)?;
            // Absolute version symbols and TLS offsets can precede the first code address.
            if name.base.is_empty() || matches!(sym.sec, 0 | symbols::COMMON) || sym.info & 15 == 4
                || sym.info & 15 == 3 && !img.elf.sections.get(sym.sec as usize).is_some_and(Section::code) { continue; }
            total += name.base.len();
            if total > LIMIT { return None; }
            labels.list.push(Label { name, sec: sym.sec as usize, addr: sym.value, size: sym.size, info: sym.info, order: i as u32 });
        }
        if dynamic.len() > 1 { labels.linkage(img, dynamic)?; }
        // Equal names at one address can carry different versions. Keep the first in table order.
        labels.list.sort_unstable_by(|a,b| (a.sec, a.addr).cmp(&(b.sec, b.addr))
            .then_with(|| a.rank().cmp(&b.rank())).then_with(|| a.order.cmp(&b.order)));
        labels.list.dedup_by_key(|l| (l.sec, l.addr));
        labels.by_addr = (0..labels.list.len()).collect();
        let list = &labels.list;
        labels.by_addr.sort_unstable_by(|&i, &j| {
            let (a,b) = (&list[i], &list[j]);
            a.addr.cmp(&b.addr).then_with(|| a.rank().cmp(&b.rank())).then_with(|| b.sec.cmp(&a.sec))
        });
        labels.by_addr.dedup_by_key(|i| list[*i].addr);
        Some(labels)
    }

    fn linkage(&mut self, img: &'a Image, dynamic: &'a Table) -> Option<()> {
        let mut code = vec![];
        if img.opt.has(DYNRELOC) {
            code.extend(img.elf.sections.iter().filter(|s| s.code()).map(|s| (s.addr, s.addr+s.size)));
            code.sort_unstable();
            if code.windows(2).any(|p| p[0].1 > p[1].0) { return None; }
        }
        for s in &img.elf.sections {
            if s.kind != 4 || !img.visible(s) { continue; }
            for row in img.elf.bytes(s)?.as_chunks::<24>().0 {
                let at = qword(row, 0);
                if !code.is_empty() && code.get(code.partition_point(|&(_, end)| end <= at)).is_some_and(|&(start,_)| start <= at) { return None; }
                let kind = word(row, 8);
                if !matches!(kind, 1 | 6 | 7 | 16..=18 | 36 | 37) { continue; }
                let (sym, _, mut name) = dynamic.symbol(img, word(row, 12))?;
                if kind == 37 {
                    let resolver = qword(row, 16);
                    if resolver == 0 || img.opt.function.is_some_and(|s| s.starts_with(b"*ABS*")) { return None; }
                    name = Name { base: b"*ABS*", resolver, ..Name::default() };
                } else if name.base.is_empty() { continue; }
                let addr = if sym.sec == 0 { at } else { sym.value };
                if self.got.len() >= 500000 { return None; }
                self.got.push((at, Label { name, addr, size: sym.size, sec: sym.sec as usize, info: sym.info, order: 0 }));
            }
        }
        self.got.sort_unstable_by_key(|g| g.0);
        // PLT slots point to GOT entries. This also covers split CET PLTs and non-lazy stubs.
        for (sec, s) in img.elf.sections.iter().enumerate() {
            if !matches!(s.name, b".plt" | b".plt.sec" | b".plt.got") || !s.code() { continue; }
            let stride = if s.name == b".plt.got" && s.stride != 16 { 8 } else { 16 };
            if s.size % stride != 0 || s.size / stride > 500000 { return None; }
            for (i, slot) in img.elf.bytes(s)?.chunks_exact(stride as usize).enumerate() {
                let addr = s.addr + stride*i as u64;
                let mut off = if slot.starts_with(&[0xf3,0x0f,0x1e,0xfa]) { 4 } else { 0 };
                if slot[off] == 0xf2 { off += 1; }
                if !slot[off..].starts_with(&[0xff,0x25]) {
                    if s.name == b".plt" && (i == 0 || slot[off] == 0x68) { continue; }
                    return None;
                }
                let disp = word(slot.get(..off+6)?, off+2) as i32;
                let got = (addr+off as u64+6).wrapping_add_signed(disp as i64);
                let sym = self.lookup(got)?;
                let name = Name { hidden: true, undefined: false, version: b"plt", ..sym.name };
                self.list.push(Label { name, addr, sec, size: 0, info: 0x10, order: u32::MAX });
            }
        }
        Some(())
    }
    fn lookup(&self, addr: u64) -> Option<&Label<'a>> {
        Some(&self.got[self.got.binary_search_by_key(&addr, |g| g.0).ok()?].1)
    }
    pub fn is_empty(&self) -> bool { self.list.is_empty() }
    pub fn section(&self, sec: usize) -> &[Label<'a>] {
        let start = self.list.partition_point(|l| l.sec < sec);
        let end = self.list.partition_point(|l| l.sec <= sec);
        &self.list[start..end]
    }
    pub fn target<'b>(&'b self, img: &Image, sec: usize, local: &'b [Label<'a>], addr: u64) -> Option<&'b Label<'a>> {
        let s = &img.elf.sections[sec];
        let at = self.by_addr.partition_point(|&i| self.list[i].addr <= addr);
        let label = &self.list[*self.by_addr.get(at.saturating_sub(1))?];
        if img.elf.relocatable && !local.is_empty() {
            let stop = local.partition_point(|l| l.addr <= addr);
            let here = &local[stop.saturating_sub(1)];
            if addr.wrapping_sub(s.addr) < s.size || here.addr == label.addr { return Some(here); }
        }
        if label.sec != sec && label.name.version != b"plt" {
            if let Some(got) = self.lookup(addr).filter(|g| g.name.resolver == 0) { return Some(got); }
        }
        Some(label)
    }
}

pub(super) fn function_range(local: &[Label], name: &[u8], start: u64, end: u64) -> Option<(u64, u64)> {
    let first = local.partition_point(|l| l.addr <= start).saturating_sub(1);
    let labels = &local[first..];
    let i = labels.iter().position(|l| l.matches(name))?;
    let l = &labels[i];
    if first+i == 0 && start < l.addr { return Some((start, end)); }
    let begin = start.max(l.addr);
    let function = l.info & 15 == 2;
    let limit = if function && l.size != 0 && l.addr.saturating_add(l.size) > begin {
        l.addr.saturating_add(l.size)
    } else {
        labels[i+1..].iter().find(|l| !function || l.info & 15 == 2).map_or(end, |l| l.addr)
    };
    (begin < end).then_some((begin, end.min(limit)))
}

pub(super) fn address(out: &mut Out, s: &Section, o: &Options, addr: u64, label: Option<&Label>, header: bool) {
    let bare = label.is_none() && !header;
    if !o.no_addr {
        if bare { out.put(b"0x"); }
        out.hex(addr, if header || o.prefix { 16 } else { 1 });
        if !bare { out.byte(b' '); }
    }
    if !bare {
        out.byte(b'<');
        let base = if let Some(l) = label { l.name.write(out); l.addr } else { out.put(s.name); s.addr };
        if addr != base { out.byte(if addr < base { b'-' } else { b'+' }); out.number(addr.abs_diff(base)); }
        out.byte(b'>');
    }
    if o.offsets {
        out.put(b" (File Offset: "); out.number(addr.wrapping_sub(s.addr).wrapping_add(s.off as u64)); out.byte(b')');
    }
}
