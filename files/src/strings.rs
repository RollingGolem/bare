#![deny(unsafe_code)]
// GNU strings scans from every byte, even when the character width is two or four.
use crate::*;
use bare::cli::{Long, Options};

const LONG: &[Long] = &[
    Long("all", 97, 0), Long("bytes", 110, 1), Long("data", 100, 0), Long("encoding", 101, 1),
    Long("help", 104, 0), Long("include-all-whitespace", 119, 0), Long("output-separator", 115, 1),
    Long("print-file-name", 102, 0), Long("radix", 116, 1), Long("target", 84, 1),
    Long("unicode", 85, 1), Long("version", 118, 0),
];

#[cold]
fn help(fd: i32) {
    let _ = sys::write_all(fd, &[b"Usage: ".as_slice(), cli::name(), b" [option(s)] [file(s)]
 Display printable strings in [file(s)] (stdin by default)
 The options are:
  -a - --all                Scan the entire file, not just the data section [default]
  -d --data                 Only scan the data sections in the file
  -f --print-file-name      Print the name of the file before each string
  -n <number>               Locate & print any sequence of at least <number>
    --bytes=<number>         displayable characters.  (The default is 4).
  -t --radix={o,d,x}        Print the location of the string in base 8, 10 or 16
  -w --include-all-whitespace Include all whitespace as valid string characters
  -o                        An alias for --radix=o
  -T --target=<BFDNAME>     Specify the binary file format
  -e --encoding={s,S,b,l,B,L} Select character size and endianness:
                            s = 7-bit, S = 8-bit, {b,l} = 16-bit, {B,L} = 32-bit
  --unicode={default|locale|invalid|hex|escape|highlight}
  -U {d|l|i|x|e|h}          Specify how to treat UTF-8 encoded unicode characters
  -s --output-separator=<string> String used to separate strings in output.
  @<file>                   Read options from <file>
  -h --help                 Display this information
  -v -V --version           Print the program's version number
", cli::name(), b": supported targets: elf64-x86-64 elf32-i386 elf32-x86-64 pei-i386 pe-x86-64 pei-x86-64 elf64-little elf64-big elf32-little elf32-big pe-bigobj-x86-64 pe-i386 pe-bigobj-i386 pdb elf64-bpfle elf64-bpfbe srec symbolsrec verilog tekhex binary ihex plugin
", if fd == 1 { b"Report bugs to <https://bugzilla.redhat.com/>\n" } else { b"" }].concat());
}
fn invalid() -> ! { help(2); cli::exit(1) }

fn minimum(arg: &[u8]) -> usize {
    let bad = || -> ! { cli::die(1, &[b"invalid integer argument ", arg]) };
    let mut s = arg;
    while matches!(s.first(), Some(b' ' | 9..=13)) { s = &s[1..]; }
    let negative = s.starts_with(b"-");
    if negative || s.starts_with(b"+") { s = &s[1..]; }
    let base = match s {
        [b'0', b'x' | b'X', ..] => { s = &s[2..]; 16 }
        [b'0', b'b' | b'B', ..] => { s = &s[2..]; 2 }
        [b'0', ..] => 8, _ => 10,
    };
    if s.is_empty() && !arg.is_empty() { bad(); }
    let mut n = Some(0usize);
    for &c in s {
        let d = (c as char).to_digit(base).unwrap_or_else(|| bad());
        n = n.and_then(|v| v.checked_mul(base as usize)?.checked_add(d as usize));
    }
    let n = n.map_or(usize::MAX, |v| if negative { v.wrapping_neg() } else { v });
    if n == 0 { cli::die(1, &[b"minimum string length is too small: ", arg]); }
    if n > u32::MAX as usize { cli::die(1, &[b"minimum string length is too big: ", arg]); }
    if n == u32::MAX as usize { cli::die(1, &[b"minimum string length ", arg, b" is too big"]); }
    n
}

struct Format { min: usize, radix: u8, file: bool, space: bool, encoding: u8, unicode: u8, sep: &'static [u8] }

pub fn main(args: &[&'static [u8]]) -> i32 {
    if args[1..].iter().any(|a| a.strip_prefix(b"@").is_some_and(|p| sys::do_stat(p, true).is_some())) { cli::original(args); }
    let mut fmt = Format { min: 4, radix: 0, file: false, space: false, encoding: b's', unicode: b'd', sep: b"\n" };
    let mut o = Options::new(args, b"enstTU", b"0123456789", LONG, invalid);
    let (mut data, mut old) = (false, None);
    while let Some((c, v)) = o.next() {
        let s = v.unwrap_or_default();
        match c as u8 {
            b'a' => data = false, b'd' => data = true, b'T' => (),
            b'f' => fmt.file = true, b'w' => fmt.space = true, b's' => fmt.sep = s,
            b'o' => fmt.radix = b'o',
            b't' => if matches!(s, b"d" | b"o" | b"x") { fmt.radix = s[0]; } else { invalid(); },
            b'e' => if s.len() == 1 && b"sSblBL".contains(&s[0]) { fmt.encoding = s[0]; } else { invalid(); },
            b'U' => fmt.unicode = match s {
                b"d" | b"default" => b'd', b"l" | b"locale" => b'l', b"i" | b"invalid" => b'i',
                b"x" | b"hex" => b'x', b"e" | b"escape" => b'e', b"h" | b"highlight" => b'h',
                _ => cli::die(1, &[b"invalid argument to -U/--unicode: ", s]),
            },
            b'n' => fmt.min = minimum(s),
            d @ b'0'..=b'9' => {
                if !o.fresh || !s.iter().all(u8::is_ascii_digit) { cli::original(args); }
                old = Some([&[d], s].concat());
            }
            b'H' | b'h' => { help(1); return 0; }
            b'v' | b'V' => {
                cli::write(concat!("strings (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU strings 2.47\n").as_bytes());
                return 0;
            }
            _ => o.invalid(c),
        }
    }
    if let Some(d) = old { fmt.min = minimum(&d); }
    if fmt.unicode == b'i' && fmt.radix == 0 { fmt.unicode = b'd'; fmt.encoding = b's'; }
    // Leave section selection to BFD. A lone "-" cancels -d for subsequent files.
    if data && o.free.first().is_some_and(|&f| f != b"-") || fmt.unicode == b'h' && sys::isatty(1) != 0 { cli::original(args); }
    let mut files = vec![];
    for &f in &o.free {
        if f == b"-" { continue; }
        let e = match sys::do_stat(f, true) {
            Some(st) if st.mode & sys::S_IFMT == sys::S_IFREG => 0,
            Some(_) => cli::original(args),
            None => sys::errno(),
        };
        files.push((f, e));
    }
    if !o.free.is_empty() && files.is_empty() { invalid(); }
    let mut out = Vec::with_capacity(32 << 10);
    let mut status = 0;
    if files.is_empty() { fmt.scan(0, b"{standard input}", &mut out); }
    for (f, e) in files {
        if e != 0 {
            if e == sys::ENOENT { cli::say(&[b"'", f, b"': No such file"]); }
            else { cli::say(&[b"Warning: could not locate '", f, b"'.  reason: ", &sys::strerr(e)]); }
            status = 1;
            continue;
        }
        match open(f) {
            Ok(fd) => { fmt.scan(fd, f, &mut out); close(fd); }
            Err(e) => { cli::say(&[f, b": ", &sys::strerr(e)]); status = 1; }
        }
    }
    let _ = sys::write_all(1, &out);
    status
}

const HEX: &[u8; 16] = b"0123456789abcdef";

impl Format {
    fn graphic(&self, c: u8) -> bool {
        matches!(c, 32..=126 | 9) || self.space && (10..=13).contains(&c) || self.encoding == b'S' && c >= 128
    }
    fn scan(&self, fd: i32, file: &[u8], out: &mut Vec<u8>) {
        let mut run = Run { fmt: self, file, out, pending: vec![], len: 0, start: 0, pushed: false };
        let mut buf = Vec::<u8>::with_capacity(32 << 10);
        let mut at = 0;
        loop {
            let room = buf.capacity() - buf.len();
            if sys::read_more(fd, &mut buf, room).unwrap_or(0) == 0 { break; }
            let used = if self.unicode != b'd' { run.utf8(&mut buf, at) }
                else if matches!(self.encoding, b's' | b'S') { run.ascii(&buf, at); buf.len() }
                else { run.wide(&mut buf, at) };
            at += used;
            buf.copy_within(used.., 0);
            buf.truncate(buf.len() - used);
        }
        run.end();
    }
}

// Only hold the prefix until the minimum is reached. A printable file streams in bounded space.
struct Run<'a> {
    fmt: &'a Format, file: &'a [u8], out: &'a mut Vec<u8>, pending: Vec<u8>, len: usize, start: usize, pushed: bool,
}
impl Run<'_> {
    fn append(&mut self, at: usize, s: &[u8], count: usize) {
        if self.len < self.fmt.min {
            if self.len == 0 { self.start = at + ((self.pushed as usize) << 32); }
            self.len += count;
            if self.len < self.fmt.min { self.pending.extend_from_slice(s); return; }
            if self.fmt.file { self.out.extend_from_slice(self.file); self.out.extend_from_slice(b": "); }
            if self.fmt.radix != 0 {
                let mut field = [b' '; 23];
                let mut i = 22;
                let mut n = self.start;
                loop {
                    i -= 1;
                    field[i] = match self.fmt.radix {
                        b'x' => { let d = HEX[n & 15]; n >>= 4; d }
                        b'o' => { let d = b'0' + (n & 7) as u8; n >>= 3; d }
                        _ => { let d = b'0' + (n % 10) as u8; n /= 10; d }
                    };
                    if n == 0 { break; }
                }
                self.out.extend_from_slice(&field[i.min(15)..]);
            }
            if !self.pending.is_empty() { self.out.extend_from_slice(&self.pending); self.pending.clear(); }
        }
        self.out.extend_from_slice(s);
        self.flush();
    }
    fn flush(&mut self) {
        if self.out.len() >= 32 << 10 { let _ = sys::write_all(1, self.out); self.out.clear(); }
    }
    fn end(&mut self) {
        if self.len >= self.fmt.min {
            if let [c] = self.fmt.sep { self.out.push(*c); } else { self.out.extend_from_slice(self.fmt.sep); }
            self.flush();
        }
        self.len = 0;
        self.pending.clear();
    }
    fn span(&mut self, at: usize, s: &[u8]) {
        if self.len + s.len() >= self.fmt.min { self.append(at, s, s.len()); }
        self.end();
    }
    fn ascii(&mut self, s: &[u8], at: usize) {
        let mut start = 0;
        let (blocks, tail) = s.as_chunks::<64>();
        for (j, b) in blocks.iter().enumerate() {
            let m = mask(b, self.fmt.space, self.fmt.encoding == b'S');
            if m == u64::MAX { continue; }
            let base = j * 64;
            let first = base + m.trailing_ones() as usize;
            if first > start || self.len != 0 { self.span(at + start, &s[start..first]); }
            start = base + 64;
            // One bit per run. Discard short runs together, keeping any that reach the next block.
            let mut heads = m & !(m << 1 | 1);
            if self.fmt.min >= 4 {
                let pairs = m & (m >> 1 | 1 << 63);
                heads &= pairs & (pairs >> 2 | 3 << 62);
            }
            while heads != 0 {
                let i = heads.trailing_zeros() as usize;
                let end = i + (m >> i).trailing_ones() as usize;
                if end == 64 { start = base + i; break; }
                self.span(at + base + i, &b[i..end]);
                heads &= heads - 1;
            }
        }
        for (i, &c) in (blocks.len() * 64..).zip(tail) {
            if !self.fmt.graphic(c) {
                if i > start || self.len != 0 { self.span(at + start, &s[start..i]); }
                start = i + 1;
            }
        }
        if start < s.len() { self.append(at + start, &s[start..], s.len() - start); }
    }
    fn wide(&mut self, s: &mut [u8], at: usize) -> usize {
        let width = if self.fmt.encoding.is_ascii_uppercase() { 4 } else { 2 };
        let big = self.fmt.encoding.eq_ignore_ascii_case(&b'b');
        let (mut i, mut first, mut len) = (0, 0, 0);
        while i + width <= s.len() {
            let n = if width == 2 {
                let v = u16::from_le_bytes(s[i..i + 2].try_into().unwrap());
                (if big { v.swap_bytes() } else { v }) as u32
            } else {
                let v = u32::from_le_bytes(s[i..i + 4].try_into().unwrap());
                if big { v.swap_bytes() } else { v }
            };
            if n < 128 && self.fmt.graphic(n as u8) {
                // Compact the run into bytes we have already read.
                s[len] = n as u8;
                len += 1;
                i += width;
            } else {
                if len > 0 || self.len > 0 { self.span(at + first, &s[..len]); }
                i += 1;
                first = i;
                len = 0;
            }
        }
        if len > 0 { self.append(at + first, &s[..len], len); }
        i
    }
    fn utf8(&mut self, s: &mut [u8], at: usize) -> usize {
        let (mut i, mut first, mut count) = (0, 0, 0);
        while i < s.len() {
            let c = s[i];
            let mut valid = c < 128 && self.fmt.graphic(c);
            let mut k = i + 1;
            let mut pushed = false;
            if c >= 0xc0 {
                let end = i + utf8_width(c);
                while k < s.len().min(end) && s[k] & 0xc0 == 0x80 { k += 1; }
                if k == end { valid = self.fmt.unicode != b'i'; }
                else if k == s.len() { break; }
                else { pushed = true; }
            }
            if valid {
                // In locale mode this binutils prints just the leading byte of each character.
                if self.fmt.unicode == b'l' { s[first + count] = c; }
                count += 1;
                i = k;
                continue;
            }
            // Only format characters that will be printed or straddle a read.
            let matched = self.len + count >= self.fmt.min;
            if matched { self.render(at + first, &s[first..i], count); }
            if self.len > 0 { self.end(); }
            // Binutils counts a byte pushed back after a printed string with unsigned 32-bit arithmetic.
            self.pushed = matched && pushed;
            first = k;
            i = k;
            count = 0;
        }
        if count != 0 { self.render(at + first, &s[first..i], count); }
        i
    }
    fn render(&mut self, at: usize, s: &[u8], count: usize) {
        if count == s.len() || self.fmt.unicode == b'l' { self.append(at, &s[..count], count); return; }
        let mut i = 0;
        while i < s.len() {
            let c = s[i];
            if c < 128 {
                let first = i;
                while i < s.len() && s[i] < 128 { i += 1; }
                self.append(at + first, &s[first..i], i - first);
                continue;
            }
            let n = utf8_width(c);
            let mut b = [0; 12];
            let text = match self.fmt.unicode {
                b'x' => {
                    b[..3].copy_from_slice(b"<0x");
                    for (d, &v) in b[3..].as_chunks_mut::<2>().0.iter_mut().zip(&s[i..i + n]) {
                        d[0] = HEX[(v >> 4) as usize]; d[1] = HEX[(v & 15) as usize];
                    }
                    b[n * 2 + 3] = b'>';
                    &b[..n * 2 + 4]
                }
                _ => {
                    let mut v = (c & (0x7f >> n)) as usize;
                    for &t in &s[i + 1..i + n] { v = v << 6 | (t & 63) as usize; }
                    b[..2].copy_from_slice(b"\\u");
                    let end = if n == 4 { 8 } else { 6 };
                    for d in b[2..end].iter_mut().rev() { *d = HEX[v & 15]; v >>= 4; }
                    &b[..end]
                }
            };
            self.append(at + i, text, 1);
            i += n;
        }
    }
}

fn utf8_width(c: u8) -> usize { 2 + (c >= 0xe0) as usize + (c >= 0xf0) as usize }

// SSE2 is part of the x86-64 baseline.
fn mask(b: &[u8; 64], space: bool, high: bool) -> u64 {
    use core::arch::x86_64::*;
    let mut bits = 0;
    for (i, part) in b.as_chunks::<16>().0.iter().enumerate() {
        #[expect(unsafe_code, reason = "SSE2 is part of the x86-64 ABI")]
        unsafe {
            let c = bare::simd::load16(part);
            let mut printable = _mm_cmpgt_epi8(c, _mm_set1_epi8(31));
            if high { printable = _mm_or_si128(printable, c); }
            let ws = _mm_sub_epi8(c, _mm_set1_epi8(9));
            let ws = _mm_cmpeq_epi8(_mm_subs_epu8(ws, _mm_set1_epi8(if space { 4 } else { 0 })), _mm_setzero_si128());
            let yes = _mm_andnot_si128(_mm_cmpeq_epi8(c, _mm_set1_epi8(127)), _mm_or_si128(ws, printable));
            bits |= (_mm_movemask_epi8(yes) as u64) << (16 * i);
        }
    }
    bits
}
