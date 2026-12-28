use super::*;
use bare::locale;
use core::cmp::Ordering;
use elf::{Raw, Versions};

const ABS: u16 = 0xfff1;
const COMMON: u16 = 0xfff2;

struct Symbol<'a> {
    name: &'a [u8], value: u64, size: u64, sec: u16, kind: u8, class: u8, version: u16,
    key: (u32, u32), order: u32,
}

impl Config {
    fn keep(&self, s: &Raw) -> bool {
        let bind = s.info >> 4;
        if self.only == b'u' { return s.sec == 0; }
        if self.only == b'U' && s.sec == 0 || self.sort == b's' && matches!(s.sec, 0 | ABS) { return false; }
        if self.external { return bind != 0 || matches!(s.sec, 0 | COMMON); }
        if self.no_weak && bind == 2 { return false; }
        self.debug || !matches!(s.info & 15, 3 | 4)
    }
    fn class(&self, s: &Raw, section: Option<&Section>) -> Option<u8> {
        let bind = s.info >> 4;
        let kind = s.info & 15;
        if !matches!(bind, 0..=2 | 10) || !matches!(kind, 0..=6 | 10) { return None; }
        if s.sec == COMMON { return Some(b'C'); }
        if kind == 10 && s.sec != 0 { return Some(*self.ifunc.get((bind != 1) as usize).unwrap_or(&b'i')); }
        if bind == 2 {
            let c = if kind == 1 { b'V' } else { b'W' };
            return Some(if s.sec == 0 { c.to_ascii_lowercase() } else { c });
        }
        if s.sec == 0 { return Some(b'U'); }
        if bind == 10 { return Some(b'u'); }
        let c = if s.sec == ABS { b'A' } else {
            let sec = section?;
            if sec.code() { b'T' }
            else if sec.allocated() { if sec.bss() { b'B' } else if sec.writable() { b'D' } else { b'R' } }
            else if sec.name.starts_with(b".debug") || sec.name.starts_with(b".zdebug") || sec.name.starts_with(b".stab") { return Some(b'N'); }
            else if sec.writable() { b'?' } else { b'N' }
        };
        Some(if bind == 0 { c.to_ascii_lowercase() } else { c })
    }
}

impl Run {
    pub(super) fn nm(&mut self, elf: &Elf, name: Name) -> Option<()> {
        let cfg = &self.cfg;
        cfg.heading(name, elf.wide, &mut self.out);
        let Some(tab) = elf.section(if cfg.dynamic { 11 } else { 2 }).filter(|s| s.size as usize > s.stride) else {
            if !cfg.quiet { self.message(&[name.path, b": no symbols"])?; }
            return Some(());
        };
        let strings = elf.sections.get(tab.link)?;
        if strings.kind != 3 { return None; }
        let strings = elf.bytes(strings)?;
        let versions = if cfg.dynamic && !cfg.no_versions { Versions::read(elf, tab, &strings)? } else { Versions::default() };
        let table = elf.bytes(tab)?;
        let mut list = Vec::new();
        let mut bytes = 0;
        for (i, s) in elf.symbols(&table).enumerate() {
            if !cfg.keep(&s) { continue; }
            let section = elf.sections.get(s.sec as usize);
            let kind = s.info & 15;
            let text = if kind == 3 { section?.name } else { elf::string(&strings, s.name)? };
            bytes += text.len();
            if bytes > LIMIT { return None; }
            let version = if versions.indices.is_empty() { 0 } else { elf::half(&versions.indices, 2 * (i + 1)) };
            let value = match s.sec {
                0 => 0, COMMON => s.size, ABS => s.value,
                _ if elf.relocatable => section?.addr.wrapping_add(s.value),
                _ => s.value,
            };
            let sym = Symbol { name: text, value, size: s.size, sec: s.sec, kind, class: cfg.class(&s, section)?,
                version, key: (0, 0), order: i as u32 };
            if cfg.sort == b'p' { cfg.row(&sym, name, elf, &versions, &mut self.out)?; }
            else { list.push(sym); }
        }
        drop(table);
        if list.is_empty() { return Some(()); }
        let mut keys = vec![];
        if locale::cur(1).iso {
            let ascii = list.iter().all(|s| s.name.is_ascii());
            keys.reserve(bytes);
            for s in &mut list {
                let start = keys.len();
                // In en_US the only ASCII primary weights are $, digits and case-folded letters.
                if ascii {
                    for &c in s.name { if c.is_ascii_alphanumeric() || c == b'$' { keys.push(c.to_ascii_lowercase()); } }
                } else { locale::key(s.name, locale::cur(1), &mut keys); }
                if keys.len() > LIMIT { return None; }
                s.key = (start as u32, keys.len() as u32);
            }
        }
        if cfg.sort == b's' && list.iter().any(|s| s.size == 0) {
            sort(&mut list, &keys, b'v', false, elf);
            for i in 0..list.len() {
                let s = &list[i];
                if s.size == 0 && s.sec != COMMON {
                    let section = elf.sections.get(s.sec as usize)?;
                    let end = match list.get(i + 1) {
                        Some(next) if next.sec == s.sec => next.value,
                        _ => section.addr.wrapping_add(section.size),
                    };
                    // Linker-defined symbols such as _end may lie past the last section.
                    list[i].size = end.wrapping_sub(s.value);
                }
            }
            list.retain(|s| s.size != 0);
        }
        sort(&mut list, &keys, cfg.sort, cfg.reverse, elf);
        for s in &list { cfg.row(s, name, elf, &versions, &mut self.out)?; }
        Some(())
    }
}

fn sort(list: &mut [Symbol], keys: &[u8], mode: u8, reverse: bool, elf: &Elf) {
    let base = |s: &Symbol| elf.sections.get(s.sec as usize).map_or(0, |sec| sec.addr);
    let loc = locale::cur(1);
    let key = |s: &Symbol| &keys[s.key.0 as usize..s.key.1 as usize];
    list.sort_unstable_by(|a, b| {
        let address = || a.value.cmp(&b.value).then_with(|| base(a).cmp(&base(b)));
        let cmp = match mode {
            b'v' => address(),
            b'n' => (a.sec != 0, a.value).cmp(&(b.sec != 0, b.value)),
            b's' => a.size.cmp(&b.size),
            _ => Ordering::Equal,
        }.then_with(|| {
            if !loc.iso { return a.name.cmp(b.name); }
            key(a).cmp(key(b)).then_with(|| if a.name == b.name { Ordering::Equal } else { locale::compare(a.name, b.name, loc) })
        });
        let cmp = if reverse { cmp.reverse() } else { cmp };
        // Equal size/name pairs retain GNU's initial address order, even under -r.
        let cmp = if mode == b's' { cmp.then_with(address) } else { cmp };
        cmp.then_with(|| a.order.cmp(&b.order))
    });
}

fn label(name: Name, out: &mut Vec<u8>) {
    if let Some(archive) = name.archive {
        out.extend_from_slice(archive);
        out.push(b'[');
        out.extend_from_slice(name.path);
        out.push(b']');
    } else { out.extend_from_slice(name.path); }
    out.push(b':');
}

impl Config {
    fn heading(&self, name: Name, wide: bool, out: &mut Vec<u8>) {
        if self.format == b's' {
            out.extend_from_slice(if self.only == b'u' { b"\n\nUndefined symbols from " } else { b"\n\nSymbols from " });
            label(name, out);
            out.extend(b"\n\nName                  Value");
            if wide { out.extend(b"        "); }
            out.extend(b"   Class        Type         Size");
            if wide { out.extend(b"        "); }
            out.extend(b"     Line  Section\n\n");
        } else if !self.prefix && (name.archive.is_some() || self.multiple) {
            match self.format {
                b'b' => { out.push(b'\n'); out.extend_from_slice(name.path); out.extend(b":\n"); }
                b'p' => { label(name, out); out.push(b'\n'); }
                _ => (),
            }
        }
    }
    pub(super) fn print_name(&self, mut name: &[u8], out: &mut Vec<u8>) -> Option<()> {
        if self.no_versions {
            if let Some(i) = rt::memchr(name, b'@') { name = &name[..i]; }
        }
        if self.unicode == 0 { out.extend_from_slice(name); return Some(()); }
        while !name.is_empty() {
            let c = name[0];
            let (code, n) = locale::decode(name, 0, true);
            if c.is_ascii_control() { out.extend([b'^', c + 64]); }
            else if c.is_ascii() || self.unicode == b'l' { out.extend_from_slice(&name[..n]); }
            else if n == 1 { return None; }
            else if matches!(self.unicode, b'i' | b'x') {
                let invalid = self.unicode == b'i';
                out.extend_from_slice(if invalid { b"{0x" } else { b"<0x" });
                for &b in &name[..n] { out.extend([HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]); }
                out.push(if invalid { b'}' } else { b'>' });
            } else {
                out.extend(b"\\u");
                number(out, code as u64, b'x', if n == 4 { 6 } else { 4 });
            }
            name = &name[n..];
        }
        Some(())
    }
    fn row(&self, s: &Symbol, name: Name, elf: &Elf, versions: &Versions, out: &mut Vec<u8>) -> Option<()> {
        if out.len() > LIMIT { return None; }
        let width: usize = if self.format == b'p' { 0 } else if elf.wide { 16 } else { 8 };
        let value = |out: &mut Vec<u8>, v: u64| {
            let signed = if elf.wide { v as i64 } else { v as i32 as i64 };
            if self.radix == b'd' && signed < 0 {
                out.push(b'-');
                number(out, signed.unsigned_abs(), b'd', width.saturating_sub(1));
            } else { number(out, if elf.wide { v } else { v as u32 as u64 }, self.radix, width); }
        };
        let undefined = matches!(s.class, b'U' | b'w' | b'v');
        if self.prefix && self.format != b'j' {
            if self.format == b'p' { label(name, out); out.push(b' '); }
            else {
                if let Some(archive) = name.archive { out.extend_from_slice(archive); out.push(b':'); }
                out.extend_from_slice(name.path);
                out.push(b':');
            }
        }
        if self.format == b'b' {
            if undefined { pad(out, width, 0, b' '); }
            else if self.sort == b's' && !self.sizes { value(out, s.size); }
            else {
                value(out, s.value);
                if self.sizes && s.size != 0 { out.push(b' '); value(out, s.size); }
            }
            out.extend([b' ', s.class, b' ']);
        }
        let start = out.len();
        self.print_name(s.name, out)?;
        let index = (s.version & 0x7fff) as usize;
        if index > 1 {
            let &(version, imported) = versions.names.get(index)?;
            if s.name != version {
                out.push(b'@');
                if !imported && s.sec != 0 && s.version & 0x8000 == 0 { out.push(b'@'); }
                out.extend_from_slice(version);
            }
        }
        if self.format == b'p' {
            out.extend([b' ', s.class, b' ']);
            if undefined { out.extend(b"        "); }
            else {
                value(out, s.value);
                out.push(b' ');
                if s.size != 0 { value(out, s.size); }
            }
        } else if self.format == b's' {
            pad(out, 20, out.len() - start, b' ');
            out.push(b'|');
            if undefined { pad(out, width, 0, b' '); } else { value(out, s.value); }
            out.extend(b"|   ");
            out.push(s.class);
            out.extend(b"  |");
            let kind: &[u8] = match s.kind {
                0 => b"NOTYPE", 1 => b"OBJECT", 2 => b"FUNC", 3 => b"", 4 => b"FILE", 5 => b"COMMON",
                6 => b"TLS", 10 => b"<OS specific>: 10", _ => return None,
            };
            pad(out, 18, kind.len(), b' ');
            out.extend_from_slice(kind);
            out.push(b'|');
            if s.size == 0 { pad(out, width, 0, b' '); } else { value(out, s.size); }
            out.extend(b"|     |");
            if s.kind != 3 {
                out.extend_from_slice(match s.sec {
                    0 => b"*UND*", ABS => b"*ABS*", COMMON => b"*COM*", _ => elf.sections.get(s.sec as usize)?.name,
                });
            }
        }
        out.push(b'\n');
        Some(())
    }
}

fn number(out: &mut Vec<u8>, value: u64, radix: u8, width: usize) {
    let mut buf = [0; 24];
    let text = digits(value, radix, &mut buf);
    pad(out, width, text.len(), b'0');
    out.extend_from_slice(text);
}
