use crate::*;
use bare::{cli::{Long, Options, Out}, locale};
use cut::{blocks, quoted};

const LONG: &[Long] = &[Long("tabs", b't' as u32, 1), Long("initial", b'i' as u32, 0), Long("help", 256, 0), Long("version", 257, 0)];
const UNLONG: &[Long] = &[Long("tabs", b't' as u32, 1), Long("all", b'a' as u32, 0), Long("first-only", 258, 0), Long("help", 256, 0), Long("version", 257, 0)];

#[derive(Default)]
pub(super) struct Tabs {
    stops: Vec<usize>, step: usize, offset: usize, files: Vec<&'static [u8]>,
    pub initial: bool, pub utf8: bool,
}

impl Tabs {
    fn list(&mut self, mut s: &[u8]) {
        let (mut prefix, mut number, mut error) = (0, None::<usize>, false);
        loop {
            match s.first().copied() {
                None | Some(b',' | b' ' | b'\t') => {
                    if s.is_empty() && error { cli::exit(1); }
                    if let Some(n) = number.take() {
                        if prefix == 0 { self.stops.push(n); }
                        else {
                            let v = if prefix == b'/' { &mut self.step } else { &mut self.offset };
                            if *v != 0 { die(1, &[b"'", &[prefix], b"' specifier only allowed with the last value"]); }
                            *v = n;
                        }
                    }
                    if s.is_empty() { break; }
                }
                Some(c @ (b'+' | b'/')) => {
                    if number.is_some() { say(&[b"'", &[c], b"' specifier not at start of number: ", &quoted(s)]); error = true; }
                    prefix = c;
                }
                Some(b'0'..=b'9') => {
                    let k = s.iter().take_while(|x| x.is_ascii_digit()).count();
                    let n = s[..k].iter().fold(number.unwrap_or(0), |n, x| n.saturating_mul(10).saturating_add((x - b'0') as usize));
                    if n > isize::MAX as usize { say(&[b"tab stop is too large ", &quoted(&s[..k])]); error = true; }
                    number = Some(n);
                    s = &s[k..];
                    continue;
                }
                _ => die(1, &[b"tab size contains invalid character(s): ", &quoted(s)]),
            }
            s = &s[1..];
        }
    }

    pub fn options(args: &[&'static [u8]], undo: bool) -> Option<Self> {
        cut::check_locale(args, false);
        let mut o = Options::new(args, b"t", if undo { b"" } else { b"0123456789" }, if undo { UNLONG } else { LONG }, usage1);
        let mut t = Self { utf8: locale::cur(0).utf8, ..Self::default() };
        let (mut all, mut number) = (!undo, None::<usize>);
        while let Some((c, a)) = o.next() {
            match c {
                256 => {
                    cli::write(if undo { b"Usage: unexpand [OPTION]... [FILE]...\nConvert leading blanks to tabs.\n\n  -a, --all           also convert blanks within lines\n      --first-only    override -a and -t's implied -a\n" }
                        else { b"Usage: expand [OPTION]... [FILE]...\nConvert tabs to spaces.\n\n  -i, --initial       only convert leading tabs\n" });
                    cli::write(b"  -t, --tabs=LIST     interval (default 8), or comma-separated stops\n                      End with /N to continue at multiples of N or +N\n                      for multiples of N relative to the last stop.\nWith no FILE or with -, read standard input.\n");
                    return None;
                }
                257 => { about(); return None; }
                258 => t.initial = true,
                _ => match c as u8 {
                    b'a' if undo => all = true,
                    b'i' if !undo => t.initial = true,
                    b't' => { t.list(a.unwrap()); all = true; }
                    b'0'..=b'9' if !undo => t.list(&[&[c as u8][..], a.unwrap_or_default()].concat()),
                    b'0'..=b'9' => {
                        let n = number.unwrap_or(0).saturating_mul(10).saturating_add(c as usize - 48);
                        if n > isize::MAX as usize { die(1, &[b"tab stop value is too large"]); }
                        number = Some(n);
                    }
                    b',' if undo => { if let Some(n) = number.take() { t.stops.push(n); } }
                    _ => o.invalid(c),
                }
            }
        }
        if let Some(n) = number { t.stops.push(n); }
        let mut last = 0;
        for &n in &t.stops {
            if n == 0 { die(1, &[b"tab size cannot be 0"]); }
            if n <= last { die(1, &[b"tab sizes must be ascending"]); }
            last = n;
        }
        if t.offset != 0 {
            if t.step != 0 { die(1, &[b"'/' specifier is mutually exclusive with '+'"]); }
            t.step = t.offset;
            t.offset = last;
        } else if t.step == 0 && t.stops.len() < 2 {
            t.step = t.stops.pop().unwrap_or(8);
        }
        t.initial |= !all;
        t.files = o.free;
        if t.files.is_empty() { t.files.push(b"-"); }
        Some(t)
    }

    /// Reserve one tab interval of blanks. glibc's UTF-8 MB_CUR_MAX is six.
    pub fn pending(&self) -> Vec<u8> {
        let mut last = 0;
        let mut width = self.step;
        for &n in &self.stops { width = width.max(n - last); last = n; }
        let mut pending = vec![];
        let bytes = if self.utf8 { width.saturating_mul(6) } else { width };
        if pending.try_reserve_exact(bytes).is_err() { die(1, &[b"memory exhausted"]); }
        pending
    }

    pub fn read(&self, mut process: impl FnMut(&[u8])) -> i32 {
        cut::read_files(&self.files, |fd| blocks(fd, self.utf8, &mut process))
    }

    #[inline]
    pub fn next(&self, col: usize) -> Option<usize> {
        if !self.stops.is_empty() {
            let k = self.stops.partition_point(|&n| n <= col);
            if let Some(&n) = self.stops.get(k) { return Some(n); }
        }
        if self.step == 0 { return None; }
        let n = self.step - (col - self.offset) % self.step;
        Some(col.checked_add(n).filter(|&x| x <= isize::MAX as usize).unwrap_or_else(|| die(1, &[b"input line is too long"])))
    }

    /// Byte length, column width and whether this is a blank.
    #[inline]
    pub fn glyph(&self, b: &[u8], i: usize) -> (usize, usize, bool) {
        if b[i] < 128 || !self.utf8 { return (1, (b[i] != 0) as usize, matches!(b[i], b' ' | b'\t')); }
        let (c, n) = locale::decode(b, i, true);
        let w = locale::width(c);
        let w = if w == 0 && (n == 1 || !locale::is(8, c)) { 1 } else { w };
        (n, w, (0xe1..=0xe3).contains(&b[i]) && locale::is(6, c))
    }

    fn columns(&self, mut s: &[u8], col: &mut usize, active: &mut bool) {
        if let Some(i) = rt::memrchr(s, b'\n') { s = &s[i + 1..]; *active = true; *col = 0; }
        if !*active { return; }
        if s.len() >= 16 && !self.initial && (!self.utf8 || s.is_ascii()) && rt::memchr(s, 8).is_none() && rt::memchr(s, 0).is_none() {
            *col += s.len();
            return;
        }
        let mut i = 0;
        while i < s.len() {
            let (n, w, blank) = self.glyph(s, i);
            if self.initial && !blank { *active = false; return; }
            *col = if s[i] == 8 { col.saturating_sub(1) } else { *col + w };
            i += n;
        }
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Some(tabs) = Tabs::options(args, false) else { return 0 };
    let (mut out, mut col, mut active) = (Out::new(), 0, true);
    let status = tabs.read(|s| {
        let mut ends = paste::Ends::default();
        let mut at = 0;
        while let Some(i) = ends.next(s, b'\t') {
            tabs.columns(&s[at..i], &mut col, &mut active);
            if active {
                out.put(&s[at..i]);
                let next = tabs.next(col).unwrap_or(col + 1);
                let mut n = next - col;
                while n > 0 {
                    let k = n.min(64 << 10);
                    out.buf.resize(out.buf.len() + k, b' ');
                    out.put(b"");
                    n -= k;
                }
                col = next;
            } else { out.put(&s[at..=i]); }
            at = i + 1;
        }
        tabs.columns(&s[at..], &mut col, &mut active);
        out.put(&s[at..]);
    });
    out.flush();
    status
}
