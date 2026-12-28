use super::*;

fn address(s: &[u8]) -> Option<u64> {
    let (n, radix) = if s.starts_with(b"0x") || s.starts_with(b"0X") { (&s[2..], 16) }
        else if s.starts_with(b"0") { (s, 8) } else { (s, 10) };
    if !n.first()?.is_ascii_hexdigit() { return None; }
    u64::from_str_radix(core::str::from_utf8(n).ok()?, radix).ok()
}

impl Options {
    pub(super) fn parse(args: &[&'static [u8]]) -> Option<Self> {
        if args[1..].iter().any(|a| a.starts_with(b"@")) { return None; }
        let mut opt = Self { stop: u64::MAX, ..Self::default() };
        let mut target = rt::getenv(b"GNUTARGET").unwrap_or(b"default");
        let posix = rt::getenv(b"POSIXLY_CORRECT").is_some();
        let mut operands = false;
        let mut it = args[1..].iter().copied();
        while let Some(arg) = it.next() {
            if operands || arg.len() < 2 || arg[0] != b'-' {
                opt.files.push(arg);
                operands |= posix;
                continue;
            }
            if arg == b"--" { operands = true; continue; }
            let mut flags = &arg[1..];
            let mut value = None;
            if let Some(long) = arg.strip_prefix(b"--") {
                let name = match rt::memchr(long, b'=') {
                    Some(i) => { value = Some(&long[i+1..]); &long[..i] }
                    None => long,
                };
                flags = match name {
                    b"section" => b"j", b"disassembler-options" => b"M", b"architecture" => b"m", b"target" => b"b",
                    b"start-address" | b"stop-address" | b"insn-width" => {
                        let n = address(value.or_else(|| it.next())?)?;
                        match name {
                            b"insn-width" if (1..=256).contains(&n) => opt.width = n as usize,
                            b"start-address" => opt.start = n, b"stop-address" => opt.stop = n, _ => return None,
                        }
                        continue;
                    }
                    b"dwarf" => match value? { b"no-follow-links" => b"WN", b"do-not-use-debuginfod" => b"WE", _ => return None },
                    b"disassemble" => {
                        if let Some(f) = value { if opt.function.replace(f).is_some() { return None; } }
                        opt.show |= DISASSEMBLE;
                        continue;
                    }
                    b"demangle" if matches!(value, None | Some(b"auto" | b"gnu-v3")) => b"C",
                    b"disassembler-color" | b"visualize-jumps" if value == Some(b"off") => continue,
                    _ if value.is_some() => return None,
                    b"archive-headers" => b"a", b"file-headers" => b"f", b"private-headers" => b"p",
                    b"section-headers" | b"headers" => b"h", b"all-headers" => b"x",
                    b"syms" => b"t", b"dynamic-syms" => b"T", b"reloc" => b"r", b"dynamic-reloc" => b"R",
                    b"full-contents" => b"s", b"disassemble-all" => b"D", b"disassemble-zeroes" => b"z",
                    b"wide" => b"w", b"file-offsets" => b"F",
                    b"no-addresses" => { opt.no_addr = true; continue; }
                    b"prefix-addresses" => { opt.prefix = true; continue; }
                    b"show-raw-insn" | b"no-show-raw-insn" => { opt.raw = Some(name[0] == b's'); continue; }
                    b"special-syms" => continue,
                    _ => return None,
                }
            }
            while let Some((&c, rest)) = flags.split_first() {
                flags = rest;
                opt.show |= match c {
                    b'a' => ARCHIVE, b'f' => FILE, b'p' => PRIVATE, b'h' => SECTIONS, b'x' => ALL,
                    b't' => SYMS, b'T' => DYNSYMS, b'r' => RELOC, b'R' => DYNRELOC, b's' => CONTENTS,
                    b'd' => DISASSEMBLE, b'D' => { opt.all_sections = true; DISASSEMBLE }
                    b'W' => {
                        match rest { b"N" => opt.no_links = true, b"E" => opt.offline = true, _ => return None }
                        opt.show |= DWARF_OPTION;
                        break;
                    }
                    b'w' => { opt.wide = true; continue; }
                    b'F' => { opt.offsets = true; continue; }
                    b'z' => { opt.zeroes = true; continue; }
                    b'C' => { opt.demangle = true; continue; }
                    b'j' | b'M' | b'm' | b'b' => {
                        let arg = if rest.is_empty() { value.or_else(|| it.next())? } else { rest };
                        match c {
                            b'j' => if !opt.sections.contains(&arg) {
                                if opt.sections.len() == 64 { return None; }
                                opt.sections.push(arg);
                            },
                            b'M' => for mode in arg.split(|&c| c == b',') {
                                match mode {
                                    b"intel" => opt.intel = true, b"att" => opt.intel = false,
                                    b"x86-64" => (), _ => return None,
                                }
                            },
                            b'm' if arg == b"i386:x86-64" => (),
                            b'b' => target = arg,
                            _ => return None,
                        }
                        break;
                    }
                    _ => return None,
                };
            }
        }
        if opt.show == 0 || !matches!(target, b"default" | b"elf64-x86-64") || opt.start >= opt.stop
            || opt.prefix && opt.no_addr { return None; }
        if opt.files.is_empty() { opt.files.push(b"a.out"); }
        Some(opt)
    }
}
