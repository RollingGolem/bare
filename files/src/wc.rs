#![deny(unsafe_code)]
use crate::*;
use bare::{cli::{Long, Options}, locale};
use core::arch::x86_64::*;

const HELP: &[u8] = b"Usage: wc [OPTION]... [FILE]...
Count each FILE, or standard input for - or no FILE. Default: -lwc.
  -l, --lines            newlines
  -w, --words            runs of non-whitespace
  -m, --chars            characters
  -c, --bytes            bytes
  -L, --max-line-length  longest line in columns
      --files0-from=F    read NUL-separated names from F (- for standard input)
      --total=WHEN       auto (several files), always, only or never
      --debug            name the line-counting method
";
const LONG: &[Long] = &[
    Long("bytes", 99, 0), Long("chars", 109, 0), Long("lines", 108, 0),
    Long("debug", 258, 0), Long("files0-from", 259, 1), Long("max-line-length", 76, 0),
    Long("words", 119, 0), Long("total", 260, 1), Long("help", 256, 0), Long("version", 257, 0),
];

#[derive(Default)]
struct Counts { lines: u64, words: u64, chars: u64, bytes: u64, longest: u64, column: u64, word: bool }
struct Wc {
    show: [bool; 5], total: u8, debug: bool, utf8: bool, posix: bool,
    list: Option<&'static [u8]>, width: usize, files: usize, status: i32,
    sum: Counts, buf: Buf, out: cli::Out,
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut opt = Options::new(args, b"", b"", LONG, usage1);
    let mut w = Wc {
        show: [false; 5], total: 0, debug: false, utf8: locale::cur(0).utf8, posix: opt.strict,
        list: None, width: 1, files: 0, status: 0, sum: Counts::default(), buf: Buf::new(512 << 10), out: cli::Out::new(),
    };
    while let Some((c, v)) = opt.next() {
        match c {
            256 => { crate::info(HELP, true); return 0; }
            257 => return about(),
            258 => w.debug = true,
            259 => w.list = v,
            260 => w.total = ls::word(v.unwrap(), b"--total", &[("auto", 0), ("always", 1), ("only", 2), ("never", 3)], |a, b| a == b, 1),
            _ => match b"lwmcL".iter().position(|&b| b as u32 == c) { Some(i) => w.show[i] = true, None => opt.invalid(c) }
        }
    }
    if !w.show.contains(&true) { w.show = [true, true, false, true, false]; }
    if let Some(list) = w.list {
        if let Some(a) = opt.free.first() { say(&[b"extra operand ", &named(a), b"\nfile operands cannot be combined with --files0-from"]); usage1() }
        let fd = open(list).unwrap_or_else(|e| die(1, &[b"cannot open ", &named(list), b" for reading: ", &sys::strerr(e)]));
        let small = sys::do_fstat(fd).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFREG && s.size <= 10 << 20);
        let mut names = Vec::<u8>::new();
        loop {
            let n = sys::read_more(fd, &mut names, 64 << 10)
                .unwrap_or_else(|e| die(1, &[&prefix(list), b": read error: ", &sys::strerr(e)]));
            if small && n > 0 { continue; }
            let end = if n == 0 { names.len() } else { rt::memrchr(&names, 0).map_or(0, |k| k + 1) };
            if end > 0 {
                let chunk = &names[..end];
                let files = chunk.strip_suffix(&[0]).unwrap_or(chunk).split(|&b| b == 0);
                if small { w.many(&files.collect::<Vec<_>>(), true); } else { for f in files { w.one(f, true); } }
                names.drain(..end);
            }
            if n == 0 { break; }
        }
        close(fd);
    } else if opt.free.is_empty() { w.many(&[b"-"], false); } else { w.many(&opt.free, true); }
    if w.total == 1 || w.total == 2 || w.total == 0 && w.files > 1 {
        let sum = core::mem::take(&mut w.sum);
        w.print(&sum, (w.total != 2).then_some(&b"total"[..]));
    }
    w.out.flush();
    w.status
}

impl Wc {
    fn many(&mut self, files: &[&[u8]], named: bool) {
        if self.total != 2 && (files.len() > 1 || self.show.iter().filter(|&&b| b).count() > 1) {
            let mut size = 0u64;
            for &f in files {
                if let Some(s) = if f == b"-" { sys::do_fstat(0) } else { sys::do_stat(f, true) } {
                    if s.mode & sys::S_IFMT == sys::S_IFREG { size = size.saturating_add(s.size as u64); } else { self.width = 7; }
                }
            }
            self.width = self.width.max(size.max(1).ilog10() as usize + 1);
        }
        for f in files { self.one(f, named); }
    }
    fn one(&mut self, f: &[u8], show_name: bool) {
        self.files += 1;
        if f.is_empty() {
            let p = self.list.map_or_else(Vec::new, |l| [&prefix(l)[..], b":", self.files.to_string().as_bytes(), b": "].concat());
            say(&[&p, b"invalid zero-length file name"]);
            self.status = 1;
            return;
        }
        if f == b"-" && self.list == Some(b"-") { say(&[b"when reading file names from standard input, no file name of '-' allowed"]); self.status = 1; return; }
        let error = |e| say(&[&prefix(f), b": ", &sys::strerr(e)]);
        let fd = match open(f) { Ok(fd) => fd, Err(e) => { error(e); self.status = 1; return; } };
        let mut c = Counts::default();
        if let Err(e) = self.count(fd, &mut c) { error(e); self.status = 1; }
        close(fd);
        if !self.utf8 { c.chars = c.bytes; }
        c.longest = c.longest.max(c.column);
        if self.total != 2 { self.print(&c, show_name.then_some(f)); }
        self.sum.lines += c.lines;
        self.sum.words += c.words;
        self.sum.chars += c.chars;
        self.sum.bytes += c.bytes;
        self.sum.longest = self.sum.longest.max(c.longest);
    }
    fn print(&mut self, c: &Counts, file: Option<&[u8]>) {
        let mut first = true;
        for (show, value) in self.show.into_iter().zip([c.lines, c.words, c.chars, c.bytes, c.longest]) {
            if !show { continue; }
            let s = value.to_string();
            self.out.buf.resize(self.out.buf.len() + (!first as usize) + self.width.saturating_sub(s.len()), b' ');
            self.out.buf.extend_from_slice(s.as_bytes());
            first = false;
        }
        if let Some(f) = file {
            self.out.buf.push(b' ');
            if f.contains(&b'\n') { quote(f, Style::ShellEscapeAlways, &mut self.out.buf); } else { self.out.buf.extend_from_slice(f); }
        }
        self.out.put(b"\n");
    }
    fn count(&mut self, fd: i32, c: &mut Counts) -> Result<(), i32> {
        let [lines, words, chars, _, longest] = self.show;
        let text = words || chars && self.utf8 || longest;
        if !text && !lines {
            // procfs can report zero and sysfs a whole page. Read the last page in that case.
            if let Some(s) = sys::do_fstat(fd).filter(|s| s.mode & sys::S_IFMT == sys::S_IFREG && s.size > 0) {
                let here = sys::lseek(fd, 0, 1);
                let page = s.size % 4096 == 0;
                let skip = s.size - if page { 4096 } else { 0 } - here;
                if here >= 0 && skip > 0 && sys::lseek(fd, skip, 1) >= 0 {
                    c.bytes = skip as u64;
                    if !page { return Ok(()); }
                }
            }
        }
        if !text && lines && core::mem::take(&mut self.debug) {
            say(&[if rt::has(2) { b"using avx512 hardware support" } else if rt::has(1) { b"using avx2 hardware support" } else { b"using generic code" }]);
        }
        let b = &mut self.buf.0;
        let mut held = 0;
        loop {
            b.truncate(held);
            let n = sys::read_more(fd, b, b.capacity() - held)?;
            if n == 0 && held == 0 { break; }
            c.bytes += n as u64;
            if !text {
                if lines {
                    #[expect(unsafe_code, reason = "runtime-checked AVX-512 newline masks")]
                    let count = if rt::has(2) { unsafe { lines64(b) } } else { rt::count(b, b'\n') as u64 };
                    c.lines += count;
                }
                continue;
            }
            let end = if self.utf8 && n > 0 { complete(b) } else { b.len() };
            let data = &b[..end];
            #[expect(unsafe_code, reason = "runtime-checked AVX-512 UTF-8 and whitespace masks")]
            let mut i = if rt::has(2) { unsafe { c.blocks(data, self.utf8, longest, self.posix) } } else { 0 };
            while i < end {
                let (ch, size) = locale::decode(data, i, self.utf8);
                i += size;
                c.chars += (!(0xdc80..=0xdcff).contains(&ch)) as u64;
                c.lines += (ch == 10) as u64;
                let space = if ch < 128 { ch == 32 || (9..=13).contains(&ch) } else {
                    if self.utf8 { unicode_space(ch, self.posix) } else { !self.posix && ch == 0xa0 }
                };
                c.words += (!space && !c.word) as u64;
                c.word = !space;
                if longest {
                    if ch < 32 { c.control(ch as u8); }
                    else if ch < 127 { c.column += 1; }
                    else if self.utf8 { c.column += locale::width(ch) as u64; }
                }
            }
            b.copy_within(end.., 0);
            held = b.len() - end;
        }
        Ok(())
    }
}

impl Counts {
    fn control(&mut self, ch: u8) {
        match ch {
            b'\n' | b'\r' | 12 => { self.longest = self.longest.max(self.column); self.column = 0; }
            b'\t' => self.column = (self.column + 8) & !7,
            _ => {}
        }
    }
    /// Mask bits refer to byte positions. A word starts where the previous bit was a space.
    #[target_feature(enable = "avx512bw,popcnt")]
    fn blocks(&mut self, data: &[u8], utf8: bool, width: bool, posix: bool) -> usize {
        let mut i = 0;
        while let Some(block) = data[i..].first_chunk::<64>() {
            let v = bare::simd::load64(block);
            let eq = |b: u8| _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(b as i8));
            let range = |a: u8, n: i8| _mm512_cmplt_epu8_mask(_mm512_sub_epi8(v, _mm512_set1_epi8(a as i8)), _mm512_set1_epi8(n));
            let high = _mm512_movepi8_mask(v);
            let mut space = eq(32) | range(9, 5);
            let (mut n, mut mask, mut wide, mut extra) = (64, !0u64, 0u64, 0u64);
            if utf8 && high != 0 {
                n = complete(block);
                mask >>= 64 - n;
                // Each leading byte needs the right number of continuations. Four leads
                // restrict the following byte further (overlong, surrogate or out of range).
                let next = _mm512_cmplt_epi8_mask(v, _mm512_set1_epi8(-64)) >> 1;
                let three = next & (next >> 1);
                let a0 = range(0xa0, 32) >> 1;
                let a9 = range(0x90, 48) >> 1;
                let valid = (range(0xc2, 30) & next
                    | range(0xe0, 16) & three & !(eq(0xe0) & !a0 | eq(0xed) & a0)
                    | range(0xf0, 5) & three & (next >> 2) & !(eq(0xf0) & !a9 | eq(0xf4) & a9)) & mask;
                self.chars += ((valid | !high) & mask).count_ones() as u64;
                // Only four leading bytes can introduce a Unicode space.
                let spaces = valid & (eq(0xc2) | range(0xe1, 3));
                let mut scan = if width { valid } else { spaces };
                while scan != 0 {
                    let k = scan.trailing_zeros() as usize;
                    let p = &block[k..];
                    let len = p[0].leading_ones();
                    let mut ch = ((p[0] & (0x7f >> len)) as u32) << 6 | (p[1] & 63) as u32;
                    if len > 2 { ch = ch << 6 | (p[2] & 63) as u32; }
                    if len > 3 { ch = ch << 6 | (p[3] & 63) as u32; }
                    if spaces >> k & 1 != 0 && unicode_space(ch, posix) { space |= ((1u64 << len) - 1) << k; }
                    if width {
                        let w = locale::width(ch);
                        wide |= ((w > 0) as u64) << k;
                        extra |= ((w == 2) as u64) << k;
                    }
                    scan &= scan - 1;
                }
            } else {
                self.chars += 64;
                if !utf8 && !posix { space |= eq(0xa0); }
            }
            self.words += (!space & (space << 1 | !self.word as u64) & mask).count_ones() as u64;
            self.word = space & (1 << (n - 1)) == 0;
            self.lines += (eq(10) & mask).count_ones() as u64;
            if width {
                let mut cells = (range(32, 95) | wide) & mask;
                let mut controls = (range(9, 5) & !eq(11)) & mask;
                while controls != 0 {
                    let k = controls.trailing_zeros() as usize;
                    let before = (1u64 << k) - 1;
                    self.column += ((cells & before).count_ones() + (extra & before).count_ones()) as u64;
                    self.control(data[i + k]);
                    cells &= !before;
                    extra &= !before;
                    controls &= controls - 1;
                }
                self.column += (cells.count_ones() + extra.count_ones()) as u64;
            }
            i += n;
        }
        i
    }
}

#[inline]
fn unicode_space(ch: u32, posix: bool) -> bool {
    matches!(ch, 0x1680 | 0x2000..=0x2006 | 0x2008..=0x200a | 0x2028 | 0x2029 | 0x205f | 0x3000)
        || !posix && matches!(ch, 0xa0 | 0x2007 | 0x202f | 0x2060)
}

/// Leave a possible split UTF-8 sequence for the next block.
#[inline]
fn complete(b: &[u8]) -> usize {
    let mut j = b.len() - 1;
    if b[j] < 128 { return b.len(); }
    while j > 0 && b.len() - j < 4 && b[j] & 192 == 128 { j -= 1; }
    if matches!(b[j], 0xc2..=0xf4) && b.len() - j < b[j].leading_ones() as usize { j } else { b.len() }
}

#[target_feature(enable = "avx512bw,popcnt")]
fn lines64(data: &[u8]) -> u64 {
    let mut n = 0;
    let (chunks, rest) = data.as_chunks::<64>();
    for chunk in chunks {
        let bytes = bare::simd::load64(chunk);
        n += _mm512_cmpeq_epi8_mask(bytes, _mm512_set1_epi8(10)).count_ones() as u64;
    }
    n + rt::count(rest, b'\n') as u64
}
