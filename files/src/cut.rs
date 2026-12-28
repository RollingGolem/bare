use crate::*;
use bare::{cli::{Long, Options, Out}, locale};

const HELP: &[u8] = b"Usage: cut OPTION... [FILE]...
Print part of each line. With no FILE or with -, read standard input.
Choose one LIST of positions or ranges (1,3-5,8- or -4), counting from 1.

  -b, --bytes=LIST                 select bytes
  -c, --characters=LIST            select characters
  -f, --fields=LIST                select fields, separated by TAB by default
  -F LIST                          like -f with -w and a space between fields
      --complement                 select everything outside LIST
  -d, --delimiter=CHAR             field separator (empty means NUL)
  -w, --whitespace-delimited[=trimmed]  split at runs of blanks
  -s, --only-delimited             omit lines without field separators
  -n, --no-partial                 with -b, keep whole characters
  -O, --output-delimiter=STRING    separate selected fields or ranges
  -z, --zero-terminated            end lines with NUL
";
const LONG: &[Long] = &[
    Long("bytes", b'b' as u32, 1), Long("characters", b'c' as u32, 1), Long("fields", b'f' as u32, 1),
    Long("delimiter", b'd' as u32, 1), Long("no-partial", b'n' as u32, 0), Long("whitespace-delimited", b'w' as u32, 2),
    Long("only-delimited", b's' as u32, 0), Long("output-delimiter", b'O' as u32, 1),
    Long("complement", 258, 0), Long("zero-terminated", b'z' as u32, 0),
    Long("help", 256, 0), Long("version", 257, 0),
];

fn bad(m: &[&[u8]]) -> ! { say(m); usage1() }
pub(super) fn quoted(s: &[u8]) -> Vec<u8> { let mut v = vec![]; quote(s, Style::Locale, &mut v); v }

pub(super) fn category(name: &[u8]) -> &'static [u8] {
    let env = |n: &[u8]| rt::getenv(n).filter(|v| !v.is_empty());
    env(b"LC_ALL").or_else(|| env(name)).or_else(|| env(b"LANG")).unwrap_or(b"C")
}

/// The shared tables cover C and UTF-8. Defer other encodings and translated messages before parsing.
pub(super) fn check_locale(args: &[&[u8]], case: bool) {
    let c = category(b"LC_CTYPE");
    if !locale::cur(0).utf8 && !matches!(c, b"C" | b"POSIX")
        || case && (c.starts_with(b"tr_") || c.starts_with(b"az_")) { cli::original(args); }
    let m = category(b"LC_MESSAGES");
    if matches!(m, b"C" | b"POSIX") || m.starts_with(b"C.") { return; }
    let langs = rt::getenv(b"LANGUAGE").filter(|s| !s.is_empty()).unwrap_or(m);
    for l in langs.split(|&c| c == b':') {
        if l == b"C" { break; }
        if !l.is_empty() && l != b"en" && !l.starts_with(b"en_") { cli::original(args); }
    }
}

/// Disjoint half-open ranges. Adjacent ones still get an output delimiter.
fn ranges(mut s: &[u8], fields: bool, complement: bool) -> Vec<(usize, usize)> {
    let mut v = vec![];
    let zero = || bad(&[if fields { b"fields are numbered from 1" } else { b"byte/character positions are numbered from 1" }]);
    let (mut low, mut n) = (None, None);
    loop {
        match s.first() {
            Some(b'0'..=b'9') => {
                let k = s.iter().take_while(|x| x.is_ascii_digit()).count();
                let x = s[..k].iter().fold(0usize, |x, b| x.saturating_mul(10).saturating_add((b - b'0') as usize));
                if x == usize::MAX { bad(&[if fields { b"field number " } else { b"byte/character offset " }, &quoted(&s[..k]), b" is too large"]); }
                n = Some(x);
                s = &s[k..];
                continue;
            }
            Some(b'-') => {
                if low.is_some() { bad(&[if fields { b"invalid field range" } else { b"invalid byte or character range" }]); }
                if n == Some(0) { zero(); }
                low = Some(n.take());
            }
            Some(b',' | b' ' | b'\t') | None => {
                let (a, b) = match (low.take(), n.take()) {
                    (Some(None), None) => bad(&[b"invalid range with no endpoint: -"]),
                    (Some(a), b) => (a.unwrap_or(1), b.unwrap_or(usize::MAX)),
                    (None, Some(x)) if x > 0 => (x, x),
                    _ => zero(),
                };
                if b < a { bad(&[b"invalid decreasing range"]); }
                v.push((a - 1, b));
                if s.is_empty() { break; }
            }
            _ => bad(&[if fields { b"invalid field value " } else { b"invalid byte/character position " }, &quoted(s)]),
        }
        s = &s[1..];
    }
    v.sort_unstable();
    let mut i = 0;
    for j in 0..v.len() {
        let (a, b) = v[j];
        if i > 0 && a < v[i - 1].1 { v[i - 1].1 = v[i - 1].1.max(b); }
        else { v[i] = (a, b); i += 1; }
    }
    v.truncate(i);
    if complement {
        let mut last = 0;
        v.retain_mut(|r| { let (a, b) = *r; *r = (last, a); last = b; r.0 < a });
        if last < usize::MAX { v.push((last, usize::MAX)); }
    }
    v
}

/// Keep a named input distinct from a closed standard descriptor.
pub(super) fn source(f: &[u8]) -> Result<i32, i32> {
    let fd = open(f)?;
    if fd > 2 || f == b"-" { return Ok(fd); }
    unsafe {
        let n = sys::fcntl(fd, sys::F_DUPFD_CLOEXEC, 3);
        let e = sys::errno();
        sys::close(fd);
        if n < 0 { Err(e) } else { Ok(n) }
    }
}

pub(super) fn finish_stdin(used: bool) -> i32 {
    if used && unsafe { sys::close(0) } < 0 { say(&[b"-: ", &sys::strerr(sys::errno())]); 1 } else { 0 }
}

pub(super) fn read_files(files: &[&[u8]], mut process: impl FnMut(i32) -> Result<(), i32>) -> i32 {
    let mut status = 0;
    let mut stdin = false;
    for &f in files {
        stdin |= f == b"-";
        let r = source(f).and_then(|fd| { let r = process(fd); close(fd); r });
        if let Err(e) = r { say(&[&prefix(f), b": ", &sys::strerr(e)]); status = 1; }
    }
    status | finish_stdin(stdin)
}

/// process returns the number of bytes consumed. Keep a short tail for the next read.
fn chunks(fd: i32, size: usize, mut process: impl FnMut(&[u8], bool) -> usize) -> Result<(), i32> {
    let mut b = Vec::<u8>::with_capacity(size);
    loop {
        let n = read(fd, unsafe { b.as_mut_ptr().add(b.len()) }, b.capacity() - b.len());
        if n <= 0 {
            if !b.is_empty() { process(&b, true); }
            return if n == 0 { Ok(()) } else { Err(-n as i32) };
        }
        unsafe { b.set_len(b.len() + n as usize); }
        let k = process(&b, false);
        b.copy_within(k.., 0);
        b.truncate(b.len() - k);
    }
}

/// Leave an incomplete UTF-8 character for the following read.
pub(super) fn blocks(fd: i32, utf8: bool, mut process: impl FnMut(&[u8])) -> Result<(), i32> {
    chunks(fd, 64 << 10, |b, eof| {
        let mut k = b.len();
        if utf8 && !eof && b[k - 1] >= 128 {
            let mut j = k - 1;
            while j > 0 && k - j < 3 && b[j] & 192 == 128 { j -= 1; }
            let size = match b[j] { 0xc2..=0xdf => 2, 0xe0..=0xef => 3, 0xf0..=0xf4 => 4, _ => 1 };
            if k - j < size { k = j; }
        }
        process(&b[..k]);
        k
    })
}

#[derive(Clone, Copy)]
pub(super) enum Sep { Byte(u8), Text(&'static [u8]), Invalid(u32), Blanks(bool) }
impl Sep {
    pub(super) fn character(s: &'static [u8]) -> Option<Self> {
        if s.is_empty() { return Some(Self::Byte(0)); }
        let utf = locale::cur(0).utf8;
        let (c, n) = locale::decode(s, 0, utf);
        if n != s.len() { return None; }
        Some(if n > 1 { Self::Text(s) }
            else if utf && (128..=244).contains(&s[0]) { Self::Invalid(c) }
            else { Self::Byte(s[0]) })
    }
    #[inline]
    fn blank(self, s: &[u8], i: usize) -> usize {
        match s[i] {
            b' ' | b'\t' => 1, b'\n' if matches!(self, Self::Blanks(true)) => 1,
            0xe1..=0xe3 if locale::cur(0).utf8 => { let (c, n) = locale::decode(s, i, true); if locale::is(6, c) { n } else { 0 } }
            _ => 0,
        }
    }
    pub(super) fn skip(self, s: &[u8]) -> usize {
        let mut i = 0;
        while i < s.len() { let n = self.blank(s, i); if n == 0 { break; } i += n; }
        i
    }
    /// Start and end of the next separator.
    #[inline]
    pub(super) fn find(self, s: &[u8]) -> Option<(usize, usize)> {
        match self {
            Self::Byte(b) => rt::memchr(s, b).map(|i| (i, i + 1)),
            Self::Text(d) => rt::memmem(s, d).map(|i| (i, i + d.len())),
            Self::Invalid(delim) => {
                let mut i = 0;
                while i < s.len() {
                    let (c, n) = locale::decode(s, i, true);
                    if c == delim { return Some((i, i + n)); }
                    i += n;
                }
                None
            }
            Self::Blanks(_) => {
                for i in 0..s.len() {
                    let n = self.blank(s, i);
                    if n > 0 { return Some((i, i + n + self.skip(&s[i + n..]))); }
                }
                None
            }
        }
    }
}

struct Cut {
    ranges: Vec<(usize, usize)>, sep: Sep, output: &'static [u8], end: u8,
    fields: bool, chars: bool, utf8: bool, suppress: bool, trim: bool, lines: bool,
}

#[derive(Default)]
struct Row {
    pos: usize, range: usize, any: bool, started: bool, blanks: bool,
    first: Vec<u8>,
}

impl Cut {
    fn positions(&self, row: &mut Row, s: &[u8], out: &mut Out) {
        let max = self.ranges.last().map_or(0, |r| r.1);
        if row.pos >= max { row.pos += s.len(); return; }
        if self.utf8 && !s[..s.len().min(max - row.pos)].is_ascii() {
            let (mut i, mut start) = (0, None);
            while i < s.len() && row.range < self.ranges.len() {
                let n = if s[i] < 128 { 1 } else { locale::decode(s, i, true).1 };
                let next = row.pos + if self.chars { 1 } else { n };
                let (lo, mut hi) = self.ranges[row.range];
                if lo < next {
                    // A -n range ending inside a character can borrow adjacent ranges.
                    while hi < next && self.ranges.get(row.range + 1).is_some_and(|r| r.0 == hi) {
                        row.range += 1;
                        hi = self.ranges[row.range].1;
                    }
                    if next <= hi {
                        if row.any && !row.started { out.put(self.output); }
                        if start.is_none() { start = Some(i); }
                        row.any = true;
                        if hi == usize::MAX { row.pos = next; row.started = true; i = s.len(); break; }
                    }
                    while self.ranges.get(row.range).is_some_and(|r| r.1 <= next) { row.range += 1; }
                    row.started = self.ranges.get(row.range).is_some_and(|r| r.0 < next);
                    if !row.started || next > hi {
                        if let Some(a) = start.take() { out.put(&s[a..if next > hi { i } else { i + n }]); }
                    }
                }
                row.pos = next;
                i += n;
            }
            if let Some(a) = start { out.put(&s[a..i]); }
            return;
        }
        let end = row.pos + s.len();
        for &(lo, hi) in &self.ranges[row.range..] {
            if lo >= end { break; }
            if row.any && !row.started { out.put(self.output); }
            out.put(&s[lo.saturating_sub(row.pos)..hi.min(end) - row.pos]);
            row.any = true;
            row.started = hi > end;
            if row.started { break; }
            row.range += 1;
        }
        row.pos = end;
    }

    /// When the delimiter is unchanged, each selected range is already one output string.
    fn byte_fields(&self, s: &[u8], d: u8, out: &mut Out) {
        let mut rest = s;
        let skip = |r: &mut &[u8], n: usize| {
            for _ in 0..n {
                let Some(i) = rt::memchr(r, d) else { return false };
                *r = &r[i + 1..];
            }
            true
        };
        let mut pos = 0;
        for &(lo, hi) in &self.ranges {
            if !skip(&mut rest, lo - pos) {
                if rest.len() == s.len() {
                    if self.suppress { return; }
                    out.put(s);
                }
                break;
            }
            if pos != 0 { out.put(self.output); }
            let start = rest;
            if hi == usize::MAX || !skip(&mut rest, hi - lo) {
                if self.suppress && rest.len() == s.len() && (hi != usize::MAX || rt::memchr(s, d).is_none()) { return; }
                out.put(start);
                break;
            }
            out.put(&start[..start.len() - rest.len() - 1]);
            pos = hi;
        }
        out.put(&[self.end]);
    }

    fn field(&self, row: &mut Row, s: &[u8], more: bool, last: bool, out: &mut Out) {
        let selected = self.ranges.get(row.range).is_some_and(|r| r.0 <= row.pos);
        if row.pos == 0 && more && selected == self.suppress {
            // Until the first separator, the whole line might have to be printed or suppressed.
            row.first.extend_from_slice(s);
        } else if if last && row.pos == 0 { !self.suppress } else { selected } {
            if !row.started && row.any { out.put(self.output); }
            if !row.first.is_empty() { out.put(&row.first); }
            out.put(s);
            row.any = true;
        }
        if !more {
            row.first.clear();
            row.pos += 1;
            if self.ranges.get(row.range).is_some_and(|r| r.1 == row.pos) { row.range += 1; }
        }
        row.started = more;
    }

    fn fields(&self, row: &mut Row, mut s: &[u8], done: bool, out: &mut Out) {
        if row.blanks {
            s = &s[self.sep.skip(s)..];
            if !s.is_empty() {
                row.blanks = false;
                if self.trim && row.started { self.field(row, b"", false, false, out); }
            }
        }
        loop {
            if row.pos != 0 && row.range == self.ranges.len() && !self.lines {
                if done { out.put(&[self.end]); }
                return;
            }
            let Some((a, b)) = self.sep.find(s) else { break };
            if matches!(self.sep, Sep::Blanks(_)) && b == s.len() {
                row.blanks = true;
                if self.trim { s = &s[..a]; break; }
            }
            if !self.trim || row.started || a != 0 { self.field(row, &s[..a], false, false, out); }
            s = &s[b..];
        }
        if !done {
            if !s.is_empty() { self.field(row, s, true, false, out); }
            return;
        }
        if self.lines && !row.started && s.is_empty() && row.pos > 0 {
            if self.suppress && row.pos == 1 && !row.any { return; }
        } else {
            let delimited = row.pos > 0;
            self.field(row, s, false, true, out);
            if self.suppress && !delimited { return; }
        }
        out.put(&[self.end]);
    }

    // GNU's block reader handles an empty field list before splitting the block into lines.
    fn empty_fields(&self, fd: i32, out: &mut Out) -> Result<(), i32> {
        let mut any = false;
        chunks(fd, 256 << 10, |b, eof| {
            any = true;
            if self.suppress || self.lines { return b.len(); }
            if eof { out.put(b); out.put(&[self.end]); return b.len(); }
            let Some(i) = rt::memrchr(b, self.end) else { return b.len() };
            if matches!(self.sep, Sep::Blanks(_)) || self.sep.find(b).is_some() {
                let n = rt::count(b, self.end);
                out.buf.resize(out.buf.len() + n, self.end);
                out.put(b"");
            } else {
                out.put(&b[..=i]);
                if b.len() - i - 1 < 4 { return i + 1; }
            }
            b.len()
        })?;
        if self.lines && any && !self.suppress { out.put(&[self.end]); }
        Ok(())
    }

    /// One byte range per complete record. Copy adjacent unchanged records together.
    fn slices(&self, b: &[u8], lo: usize, hi: usize, out: &mut Out) -> usize {
        let (mut at, mut copy) = (0, 0);
        let mut ends = paste::Ends::default();
        out.buf.reserve(b.len());
        while let Some(i) = ends.next(b, self.end) {
            let n = i - at;
            if lo != 0 || hi < n {
                if at > copy { out.buf.extend_from_slice(&b[copy..at]); }
                if hi >= n { out.buf.extend_from_slice(&b[at + lo.min(n)..=i]); }
                else {
                    out.buf.extend_from_slice(&b[at + lo..at + hi]);
                    out.buf.push(self.end);
                }
                copy = i + 1;
            }
            at = i + 1;
        }
        out.put(&b[copy..at]);
        at
    }

    fn one_field<'a>(&self, mut s: &'a [u8], k: usize) -> Option<&'a [u8]> {
        for i in 0..k {
            let Some((_, n)) = self.sep.find(s) else {
                return if i == 0 { (!self.suppress).then_some(s) } else { Some(b"") };
            };
            s = &s[n..];
        }
        match self.sep.find(s) {
            Some((i, _)) => Some(&s[..i]),
            None => (k != 0 || !self.suppress).then_some(s),
        }
    }

    fn segment(&self, row: &mut Row, s: &[u8], done: bool, out: &mut Out) {
        if self.fields { self.fields(row, s, done, out); }
        else {
            self.positions(row, s, out);
            if done { out.put(&[self.end]); }
        }
        if done { *row = Row { first: core::mem::take(&mut row.first), ..Row::default() }; }
    }

    fn file(&self, fd: i32, out: &mut Out) -> Result<(), i32> {
        if self.fields && self.ranges.is_empty() && !self.trim && !matches!(self.sep, Sep::Invalid(_))
            && !(self.utf8 && matches!(self.sep, Sep::Blanks(_))) { return self.empty_fields(fd, out); }
        let byte = match self.sep {
            Sep::Byte(d) if self.fields && !self.lines && self.output == [d] => Some(d),
            _ => None,
        };
        if self.ranges == [(0, usize::MAX)] && (!self.fields || byte.is_some() && !self.suppress) {
            let mut b = Buf::new(64 << 10);
            let mut pending = false;
            out.flush();
            while !b.fill(fd, usize::MAX)?.is_empty() {
                pending = b.0.last() != Some(&self.end);
                cli::write(&b.0);
            }
            if pending { out.put(&[self.end]); }
            return Ok(());
        }
        let one = match self.ranges.as_slice() {
            &[(a, z)] if self.fields && !self.trim && a + 1 == z => Some(a),
            _ => None,
        };
        let mut row = Row::default();
        let mut pending = false;
        let r = blocks(fd, self.utf8, |mut b| {
            if b.is_empty() { return; }
            if self.lines { self.fields(&mut row, b, false, out); pending = true; return; }
            if pending {
                let Some(i) = rt::memchr(b, self.end) else { self.segment(&mut row, b, false, out); return };
                self.segment(&mut row, &b[..i], true, out);
                b = &b[i + 1..];
            }
            let mut at = 0;
            if self.fields && matches!(self.sep, Sep::Byte(_)) && self.sep.find(b).is_none() {
                if let Some(i) = rt::memrchr(b, self.end) {
                    if !self.suppress {
                        if i >= 32 << 10 { out.flush(); cli::write(&b[..=i]); }
                        else { out.put(&b[..=i]); }
                    }
                    at = i + 1;
                }
            } else if !self.fields && self.ranges.len() == 1 && (!self.utf8 || b.is_ascii()) {
                at = self.slices(b, self.ranges[0].0, self.ranges[0].1, out);
            } else {
                let mut ends = paste::Ends::default();
                while let Some(i) = ends.next(b, self.end) {
                    let s = &b[at..i];
                    if let Some(k) = one {
                        if let Some(x) = self.one_field(s, k) { paste::piece(out, x); out.put(&[self.end]); }
                    } else if let Some(d) = byte { self.byte_fields(s, d, out); }
                    else { self.segment(&mut row, s, true, out); }
                    at = i + 1;
                }
            }
            pending = at < b.len();
            if pending { self.segment(&mut row, &b[at..], false, out); }
        });
        if pending && !(self.trim && row.pos == 0 && !row.started && self.ranges.first().is_none_or(|r| r.0 != 0)) {
            self.segment(&mut row, b"", true, out);
        }
        r
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    check_locale(args, false);
    let mut o = Options::new(args, b"bcdfFO", b"", LONG, usage1);
    let (mut mode, mut list, mut delim, mut output) = (0, &b""[..], None, None);
    let (mut ws, mut trim, mut suppress, mut complement, mut whole, mut end) = (false, false, false, false, false, b'\n');
    while let Some((c, a)) = o.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => complement = true,
            _ => match c as u8 {
                b'b' | b'c' | b'f' | b'F' => {
                    if mode != 0 { bad(&[b"only one list may be specified"]); }
                    mode = c as u8;
                    list = a.unwrap();
                }
                b'd' => {
                    let d = a.unwrap();
                    if Sep::character(d).is_none() { bad(&[b"the delimiter must be a single character"]); }
                    delim = Some(if d.is_empty() { &b"\0"[..] } else { d });
                }
                b'w' => {
                    ws = true;
                    trim = a.is_some();
                    if let Some(s) = a {
                        if !b"trimmed".starts_with(s) {
                            say(&[b"invalid argument ", &quoted(s), b" for ", &quoted(b"--whitespace-delimited")]);
                            let _ = sys::write_all(2, &[&b"Valid arguments are:\n  - "[..], &quoted(b"trimmed"), b"\n"].concat());
                            usage1();
                        }
                    }
                }
                b'n' => whole = true, b's' => suppress = true, b'z' => end = 0,
                b'O' => output = Some(if a == Some(b"") { &b"\0"[..] } else { a.unwrap() }),
                _ => o.invalid(c),
            }
        }
    }
    let fields = matches!(mode, b'f' | b'F');
    if mode == 0 { bad(&[b"you must specify a list of bytes, characters, or fields"]); }
    if !fields && (delim.is_some() || ws) { bad(&[b"an input delimiter makes sense\n\tonly when operating on fields"]); }
    if !fields && suppress { bad(&[b"suppressing non-delimited lines makes sense\n\tonly when operating on fields"]); }
    if delim.is_some() && ws { bad(&[b"-d and -w are mutually exclusive"]); }
    let ranges = ranges(list, fields, complement);
    let ws = ws || mode == b'F' && delim.is_none();
    let d = delim.unwrap_or(b"\t");
    let sep = if ws { Sep::Blanks(false) } else { Sep::character(d).unwrap() };
    let output = output.unwrap_or(if mode == b'F' { b" " } else if fields { d } else { b"" });
    let chars = mode == b'c';
    let utf8 = locale::cur(0).utf8 && if fields { !matches!(sep, Sep::Byte(_)) } else { chars || whole };
    let cut = Cut { ranges, sep, output, end, fields, chars, utf8, suppress, trim, lines: fields && d == [end] };
    let mut out = Out::new();
    if o.free.is_empty() { o.free.push(b"-"); }
    let status = read_files(&o.free, |fd| cut.file(fd, &mut out));
    out.flush();
    status
}
