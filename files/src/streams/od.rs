// One byte stream across all operands. Each format fills the same line width, including any z trailer.
use super::*;
mod float;

struct Format { kind: u8, size: usize, width: usize, trailer: bool }

fn formats(mut s: &[u8], list: &mut Vec<Format>) -> bool {
    let arg = s;
    while let Some((&c, rest)) = s.split_first() {
        s = rest;
        let mut kind = c;
        let size = match c {
            b'a' | b'c' => 1,
            b'd' | b'o' | b'u' | b'x' | b'f' => {
                let float = c == b'f';
                let n = if s.first().is_some_and(u8::is_ascii_digit) {
                    let mut n = 0;
                    while let Some(&d @ b'0'..=b'9') = s.first() {
                        n = n * 10 + (d - b'0') as usize;
                        if n > i32::MAX as usize { say(&[b"invalid type string ", &quoted(arg)]); return false; }
                        s = &s[1..];
                    }
                    n
                } else {
                    let n = match (float, s.first()) {
                        (false, Some(b'C')) => 1, (false, Some(b'S')) => 2, (false, Some(b'I')) => 4, (false, Some(b'L')) => 8,
                        (true, Some(b'B')) => { kind = b'B'; 2 }
                        (true, Some(b'H')) => 2, (true, Some(b'F')) => 4, (true, Some(b'D')) => 8, (true, Some(b'L')) => 16,
                        _ => 0,
                    };
                    if n == 0 { if float { 8 } else { 4 } } else { s = &s[1..]; n }
                };
                if !(if float { matches!(n, 2 | 4 | 8 | 16) } else { matches!(n, 1 | 2 | 4 | 8) }) {
                    say(&[b"invalid type string ", &quoted(arg), b";\nthis system doesn't provide a ", n.to_string().as_bytes(),
                        if float { b"-byte floating point type" } else { b"-byte integral type" }]);
                    return false;
                }
                n
            }
            _ => { say(&[b"invalid character '", &[c], b"' in type string ", &quoted(arg)]); return false; }
        };
        let width = match c {
            b'x' => size * 2 + 1,
            b'o' => (size * 8).div_ceil(3) + 1,
            b'd' => [5, 7, 12, 21][size.trailing_zeros() as usize],
            b'u' => [4, 6, 11, 21][size.trailing_zeros() as usize],
            b'f' => match size { 16 => 30, 8 => 25, _ => 16 },
            _ => 4,
        };
        let trailer = s.starts_with(b"z");
        if trailer { s = &s[1..]; }
        list.push(Format { kind, size, width, trailer });
    }
    true
}

/// -w is decimal. Other sizes use C integer prefixes and block size suffixes.
fn amount(opt: &[u8], arg: &[u8]) -> usize {
    let width = matches!(opt, b"-w" | b"--width");
    let bad = |why: &[u8]| -> ! { die(1, &[why, opt, b" argument '", arg, b"'"]); };
    let s = trim_space(arg);
    let neg = s.starts_with(b"-");
    let mut s = s.strip_prefix(b"+").or_else(|| s.strip_prefix(b"-")).unwrap_or(s);
    let base = if width || !s.starts_with(b"0") { 10 }
        else if matches!(s.get(1), Some(b'x' | b'X')) && s.get(2).is_some_and(u8::is_ascii_hexdigit) { s = &s[2..]; 16 }
        else if matches!(s.get(1), Some(b'b' | b'B')) && matches!(s.get(2), Some(b'0' | b'1')) { s = &s[2..]; 2 }
        else { 8 };
    let mut n = 0usize;
    let mut used = false;
    while let Some(d) = s.first().and_then(|&c| (c as char).to_digit(base)) {
        n = n.saturating_mul(base as usize).saturating_add(d as usize);
        used = true;
        s = &s[1..];
    }
    if !used {
        if width || s.len() != arg.len() || !s.first().is_some_and(|c| b"bkKmMGTPEZYRQ".contains(c)) { bad(b"invalid "); }
        n = 1;
    }
    if neg && n > 0 { bad(b"invalid "); }
    if !s.is_empty() {
        if width || !s[0].is_ascii_alphabetic() { bad(b"invalid suffix in "); }
        n = n.saturating_mul(unit(s).unwrap_or_else(|| bad(b"invalid suffix in ")));
    }
    if width && n == 0 { bad(b"invalid "); }
    if n > isize::MAX as usize { die(1, &[opt, b" argument '", arg, b"' too large"]); }
    n
}

fn offset(arg: &[u8]) -> Option<usize> {
    let s = arg.strip_prefix(b"+").unwrap_or(arg);
    let (digits, base, unit) = if s.starts_with(b"0x") || s.starts_with(b"0X") { (&s[2..], 16, 1) }
        else {
            let decimal = s.ends_with(b".");
            let s = s.strip_suffix(b".").unwrap_or(s);
            let (s, unit) = match s.split_last() { Some((b'b', d)) => (d, 512), Some((b'B', d)) => (d, 1024), _ => (s, 1) };
            if decimal { (s, 10, unit) } else if let Some(d) = s.strip_suffix(b".") { (d, 10, unit) } else { (s, 8, unit) }
        };
    if digits.is_empty() { return None; }
    digits.iter().try_fold(0usize, |n, &c| n.checked_mul(base as usize)?.checked_add((c as char).to_digit(base)? as usize))?
        .checked_mul(unit).filter(|&n| n <= isize::MAX as usize)
}

struct Address { radix: u8, skip: usize, label: Option<usize> }
impl Address {
    fn operands(&mut self, files: &mut Vec<&[u8]>, traditional: bool) {
        let Some(&last) = files.last() else { return };
        let n = files.len();
        if !traditional && (n > 2 || !last.starts_with(b"+") && (n != 2 || !last.first().is_some_and(u8::is_ascii_digit))) { return; }
        if n <= 3 {
            if let Some(k) = offset(last) {
                if traditional && n >= 2 {
                    if let Some(j) = offset(files[n - 2]) { self.skip = j; self.label = Some(k); files.truncate(n - 2); return; }
                }
                if n <= 2 { self.skip = k; files.pop(); return; }
            }
        }
        if traditional && n > 1 {
            say(&[b"extra operand ", &quoted(files[1])]);
            say(&[b"compatibility mode supports at most one file"]);
            usage1();
        }
    }
    fn width(&self) -> usize { match self.radix { b'n' if self.label.is_none() => 0, b'x' => 6, _ => 7 } }
    fn put(&self, out: &mut Vec<u8>, at: usize, sep: u8) {
        let width = self.width();
        if width == 0 { return; }
        let number = |out: &mut Vec<u8>, n| {
            let mut a = [b'0'; 22];
            let k = digits(&mut a, n, self.radix);
            out.extend_from_slice(&a[k.min(22 - width)..]);
        };
        if self.radix != b'n' { number(out, at as u64); }
        if let Some(label) = self.label {
            let show = if self.radix == b'n' { at } else { out.push(b' '); label + (at - self.skip) };
            out.push(b'('); number(out, show as u64); out.push(b')');
        }
        if sep != 0 { out.push(sep); }
    }
}

const LONG: &[Long] = &[
    Long("skip-bytes", 258, 1), Long("address-radix", b'A' as u32, 1), Long("read-bytes", 259, 1),
    Long("format", b't' as u32, 1), Long("output-duplicates", b'v' as u32, 0), Long("strings", 260, 2),
    Long("traditional", 261, 0), Long("width", 262, 2), Long("endian", 263, 1), Long("help", 256, 0), Long("version", 257, 0),
];

pub(super) fn run(args: &[&'static [u8]]) -> i32 {
    let mut o = Options::new(args, b"AjNSt", b"w", LONG, usage1);
    let mut addr = Address { radix: b'o', skip: 0, label: None };
    let (mut old, mut traditional, mut big, mut repeat) = (true, false, false, false);
    let (mut width, mut limit, mut strings) = (16, None, None);
    let mut specs = vec![];
    let mut valid = true;
    while let Some((c, v)) = o.next() {
        let arg = v.unwrap_or_default();
        match c {
            256 => return help(b"Usage: od [OPTION]... [FILE]...\nDump FILEs or standard input (-) in octal or other formats.\n  -A, --address-radix=d|o|x|n\n  -j, --skip-bytes=N    skip the first N bytes\n  -N, --read-bytes=N    read at most N bytes\n  -S N, --strings[=N]   print NUL-terminated strings of at least N characters\n  -t, --format=TYPE     a c d f o u x, optional size and z for printable text\n  -v, --output-duplicates\n  -w, --width[=N]       bytes per line\n      --endian=big|little\n      --traditional     allow FILE OFFSET LABEL\n"),
            257 => return about(),
            258 => { old = false; addr.skip = amount(b"--skip-bytes", arg); }
            259 => { old = false; limit = Some(amount(b"--read-bytes", arg)); }
            260 => { old = false; strings = Some(v.map_or(3, |s| amount(b"--strings", s))); }
            261 => traditional = true,
            262 => { old = false; width = v.map_or(32, |s| amount(b"--width", s)); }
            263 => big = choice(b"--endian", arg, &[&[b"little"], &[b"big"]]) == 1,
            _ => match c as u8 {
                b'A' => {
                    old = false;
                    addr.radix = arg.first().copied().unwrap_or(0);
                    if !b"doxn".contains(&addr.radix) { die(1, &[b"invalid output address radix '", &[addr.radix], b"'; it must be one character from [doxn]"]); }
                }
                b'j' => { old = false; addr.skip = amount(b"-j", arg); }
                b'N' => { old = false; limit = Some(amount(b"-N", arg)); }
                b'S' => { old = false; strings = Some(amount(b"-S", arg)); }
                b't' => { old = false; valid &= formats(arg, &mut specs); }
                b'w' => { old = false; width = v.map_or(32, |s| amount(b"-w", s)); }
                b'v' => { old = false; repeat = true; }
                k => valid &= formats(match k {
                    b'a' => b"a", b'b' => b"o1", b'c' => b"c", b'd' => b"u2", b'D' => b"u4",
                    b'f' => b"fF", b'e' | b'F' => b"fD", b'i' => b"d4", b'I' | b'l' | b'L' => b"d8",
                    b'o' | b'B' => b"o2", b'O' => b"o4", b's' => b"d2", b'h' | b'x' => b"x2", b'H' | b'X' => b"x4",
                    _ => o.invalid(c),
                }, &mut specs),
            },
        }
    }
    if !valid { return 1; }
    if old || traditional { addr.operands(&mut o.free, traditional); }
    if o.free.is_empty() { o.free.push(b"-"); }
    if limit.is_some_and(|n| n > isize::MAX as usize - addr.skip) { die(1, &[b"skip-bytes + read-bytes is too large"]); }
    if strings.is_some() && !specs.is_empty() { die(1, &[b"no type may be specified when dumping strings"]); }
    if specs.is_empty() { formats(b"o2", &mut specs); }
    let align = specs.iter().map(|f| f.size).max().unwrap();
    let scale = specs.iter().map(|f| f.width * (16 / f.size)).max().unwrap();
    let warning = if width % align != 0 { Some(core::mem::replace(&mut width, align)) } else { None };
    if strings.unwrap_or(width) > 16 << 20 || strings == Some(0) && limit.is_some() { cli::original(args); }
    // After an error between files GNU may print a stale block and stop in the next file.
    if strings.is_none() && o.free.len() > 1 && limit.unwrap_or(usize::MAX) >= width {
        let (mut opened, mut failed) = (false, false);
        for &file in &o.free {
            let st = if file == b"-" { sys::do_fstat(0) } else { sys::do_stat(file, true) };
            match st {
                Some(s) if s.mode & sys::S_IFMT == sys::S_IFDIR => failed = true,
                Some(_) if failed => cli::original(args),
                Some(_) => opened = true,
                None => failed |= opened,
            }
        }
    }
    let mut dump = Dump { at: addr.skip, addr, specs, width, scale, big, repeat, strings, pending: vec![], prev: vec![], star: false, out: vec![] };
    dump.files(&o.free, limit.unwrap_or(usize::MAX), warning)
}

struct Dump {
    addr: Address, specs: Vec<Format>, at: usize, width: usize, scale: usize, big: bool, repeat: bool, strings: Option<usize>,
    pending: Vec<u8>, prev: Vec<u8>, star: bool, out: Vec<u8>,
}
impl Dump {
    fn files(&mut self, names: &[&[u8]], mut left: usize, mut warning: Option<usize>) -> i32 {
        let (mut skip, mut status, mut opened, mut input) = (self.addr.skip, 0, false, false);
        let mut buf = Buf::new(64 << 10);
        let (mut failed, mut write_error) = (false, false);
        for &name in names {
            let mut error = |e| {
                say(&[&prefix(if name == b"-" { b"standard input" } else { name }), b": ", &sys::strerr(e)]);
                status = 1;
            };
            let fd = match open(name) { Ok(f) => f, Err(e) => { error(e); if opened { failed = true; } continue; } };
            input |= name == b"-";
            opened = true;
            if skip > 0 {
                if let Some(st) = sys::do_fstat(fd) {
                    if st.mode & sys::S_IFMT == sys::S_IFREG && st.size > 0 {
                        let pos = unsafe { sys::lseek(fd, 0, 1) };
                        if pos >= 0 {
                            let n = skip.min((st.size - pos).max(0) as usize);
                            if unsafe { sys::lseek(fd, n as i64, 1) } >= 0 { skip -= n; }
                        }
                    } else if st.mode & sys::S_IFMT == sys::S_IFDIR && unsafe { sys::lseek(fd, skip as i64, 1) } >= 0 { skip = 0; }
                }
            }
            loop {
                if skip == 0 {
                    if let Some(w) = warning.take() {
                        write_error = super::warning(&[b"warning: invalid width ", w.to_string().as_bytes(), b"; using ", self.width.to_string().as_bytes(), b" instead"]);
                    }
                }
                if skip == 0 && (left == 0 || self.strings.is_some_and(|m| m.saturating_sub(self.pending.len()) > left)) { break; }
                // With -S, stop as soon as no string can still meet the minimum before -N.
                let n = if skip > 0 { skip } else if let Some(min) = self.strings {
                    left.saturating_sub(min.saturating_sub(1)).max(1)
                } else { left };
                let bytes = match buf.fill(fd, n) {
                    Ok([]) => break,
                    Err(e) => { error(e); failed = true; break; }
                    Ok(b) => b,
                };
                if skip > 0 { skip -= bytes.len(); continue; }
                left -= bytes.len();
                if let Some(min) = self.strings { self.text(bytes, min); } else { self.rows(bytes); }
            }
            if name != b"-" && unsafe { sys::close(fd) } < 0 { error(sys::errno()); }
            if skip == 0 && (left == 0 || self.strings.is_some_and(|m| m.saturating_sub(self.pending.len()) > left)) { break; }
        }
        if input && unsafe { sys::close(0) } < 0 { say(&[b"standard input: ", &sys::strerr(sys::errno())]); status = 1; }
        if !opened { return 1; }
        if skip > 0 { die(1, &[b"cannot skip past end of combined input"]); }
        if let Some(min) = self.strings {
            if left == 0 && !self.pending.is_empty() { self.text(&[0], min); }
        } else {
            if !self.pending.is_empty() { let row = core::mem::take(&mut self.pending); self.row(&row); }
            if !failed || self.at != 0 { self.addr.put(&mut self.out, self.at, b'\n'); }
        }
        write(&self.out);
        status | write_error as i32
    }

    fn text(&mut self, s: &[u8], min: usize) {
        for &c in s {
            if (32..127).contains(&c) { self.pending.push(c); }
            else {
                if c == 0 && self.pending.len() >= min {
                    self.addr.put(&mut self.out, self.at - self.pending.len(), b' ');
                    self.out.extend_from_slice(&self.pending);
                    self.out.push(b'\n');
                    self.flush();
                }
                self.pending.clear();
            }
            self.at += 1;
        }
    }

    fn rows(&mut self, mut s: &[u8]) {
        if !self.pending.is_empty() {
            let n = s.len().min(self.width - self.pending.len());
            self.pending.extend_from_slice(&s[..n]);
            if self.pending.len() < self.width { return; }
            let mut row = core::mem::take(&mut self.pending);
            self.row(&row);
            row.clear();
            self.pending = row;
            s = &s[n..];
        }
        let mut rows = s.chunks_exact(self.width);
        for row in &mut rows { self.row(row); }
        self.pending.extend_from_slice(rows.remainder());
    }

    fn row(&mut self, row: &[u8]) {
        if !self.repeat && row == self.prev {
            if !self.star { self.out.extend(b"*\n"); self.star = true; }
        } else {
            self.star = false;
            if !self.repeat { self.prev.clear(); self.prev.extend_from_slice(row); }
            self.addr.put(&mut self.out, self.at, 0);
            for (i, f) in self.specs.iter().enumerate() {
                if i > 0 { self.out.resize(self.out.len() + self.addr.width(), b' '); }
                f.line(row, self.big, self.width, self.scale, &mut self.out);
                if self.out.len() >= 64 << 10 { write(&self.out); self.out.clear(); }
            }
        }
        self.at += row.len();
    }
    fn flush(&mut self) { if self.out.len() >= 64 << 10 { write(&self.out); self.out.clear(); } }
}

const HEX: &[u8; 16] = b"0123456789abcdef";
const CONTROL: &[&[u8]] = &[b"nul", b"soh", b"stx", b"etx", b"eot", b"enq", b"ack", b"bel", b"bs", b"ht", b"nl", b"vt", b"ff", b"cr", b"so", b"si",
    b"dle", b"dc1", b"dc2", b"dc3", b"dc4", b"nak", b"syn", b"etb", b"can", b"em", b"sub", b"esc", b"fs", b"gs", b"rs", b"us", b"sp"];

fn digits(dst: &mut [u8], mut n: u64, radix: u8) -> usize {
    let mut k = dst.len();
    loop {
        k -= 1;
        dst[k] = match radix {
            b'd' | b'u' => { let b = b'0' + (n % 10) as u8; n /= 10; b }
            b'x' => { let b = HEX[(n & 15) as usize]; n >>= 4; b }
            _ => { let b = b'0' + (n & 7) as u8; n >>= 3; b }
        };
        if n == 0 { return k; }
    }
}

impl Format {
    fn line(&self, row: &[u8], big: bool, width: usize, scale: usize, out: &mut Vec<u8>) {
        // In mixed formats fractional spaces accumulate from one field to the next.
        let step = self.size * scale;
        let cols = if self.trailer { width * scale / 16 } else { (row.len().div_ceil(self.size) * step).div_ceil(16) };
        let start = out.len();
        out.resize(start + cols, b' ');
        let line = &mut out[start..];
        if self.kind == b'x' && self.size == 1 && step == 48 {
            for (d, &c) in line.chunks_exact_mut(3).zip(row) { d[1] = HEX[(c >> 4) as usize]; d[2] = HEX[(c & 15) as usize]; }
        } else {
            for (k, bytes) in row.chunks(self.size).enumerate() {
                let end = ((k + 1) * step).div_ceil(16);
                let dst = &mut line[end + 1 - self.width..end];
                if matches!(self.kind, b'a' | b'c') { self.character(bytes[0], dst); continue; }
                if matches!(self.kind, b'f' | b'B') { float::put(bytes, self.size, self.kind == b'B', big, dst); continue; }
                let mut n = 0u64;
                for (i, &b) in bytes.iter().enumerate() { n |= (b as u64) << (i * 8); }
                let shift = 64 - self.size * 8;
                if big { n = n.swap_bytes() >> shift; }
                if self.kind == b'd' {
                    let x = ((n << shift) as i64) >> shift;
                    let pos = digits(dst, x.unsigned_abs(), b'd');
                    if x < 0 { dst[pos - 1] = b'-'; }
                } else {
                    let pos = digits(dst, n, self.kind);
                    if self.kind != b'u' { dst[..pos].fill(b'0'); }
                }
            }
        }
        if self.trailer {
            out.extend(b"  >");
            out.extend(row.iter().map(|&c| if (32..127).contains(&c) { c } else { b'.' }));
            out.push(b'<');
        }
        out.push(b'\n');
    }

    fn character(&self, c: u8, dst: &mut [u8]) {
        if self.kind == b'a' {
            let c = c & 127;
            if c == 127 { dst.copy_from_slice(b"del"); }
            else if let Some(name) = CONTROL.get(c as usize) { dst[3 - name.len()..].copy_from_slice(name); }
            else { dst[2] = c; }
        } else {
            match c {
                32..=126 => dst[2] = c,
                0 | 7..=13 => { dst[1] = b'\\'; dst[2] = if c == 0 { b'0' } else { b"abtnvfr"[(c - 7) as usize] }; }
                _ => { dst[0] = b'0' + (c >> 6); dst[1] = b'0' + (c >> 3 & 7); dst[2] = b'0' + (c & 7); }
            }
        }
    }
}
