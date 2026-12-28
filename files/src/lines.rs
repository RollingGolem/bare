use crate::*;
use bare::{cli::{Long, Options, Out}, locale as loc, regex::{Mode, Regex, Syn, Whole}};

mod nl;
mod tac;
mod fmt;
mod csplit;
mod split;
mod shuf;
mod tsort;
mod fold;
mod pr;
mod ptx;

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];
const SIZE: usize = 64 << 10;
const DIGITS: &[u8] = b"0123456789";

pub fn main(args: &[&'static [u8]]) -> i32 {
    match cli::base(args[0]) {
        b"nl" => nl::run(args),
        b"tac" => tac::run(args),
        b"fmt" => fmt::run(args),
        b"csplit" => csplit::run(args),
        b"split" => split::run(args),
        b"shuf" => shuf::run(args),
        b"tsort" => tsort::run(args),
        b"ptx" => ptx::run(args),
        b"pr" => pr::run(args),
        b"fold" => fold::run(args),
        _ => cli::original(args),
    }
}

const fn l(c: u8) -> u32 { c as u32 }
const HELP: Long = Long("help", 256, 0);
const VERSION: Long = Long("version", 257, 0);

fn option(o: &mut Options, args: Args) -> Option<(u8, Arg)> {
    let (c, v) = o.next()?;
    if c >= 256 { cli::original(args); }
    Some((c as u8, v.unwrap_or_default()))
}
fn quoted(s: &[u8]) -> Vec<u8> { let mut q = vec![]; quote(s, Style::Locale, &mut q); q }
fn bad(m: &[&[u8]]) -> ! { say(m); usage1() }
fn extra(s: &[u8]) -> ! { bad(&[b"extra operand ", &quoted(s)]) }
fn invalid(what: &[u8], v: &[u8], why: &[u8]) -> ! { die(1, &[b"invalid ", what, b": ", &quoted(v), why]) }
const RANGE: &[u8] = b": Numerical result out of range";
const LARGE: &[u8] = b": Value too large for defined data type";
fn decimal(s: &[u8]) -> Option<u64> { core::str::from_utf8(s.trim_ascii_start()).ok()?.parse().ok() }
fn integer_syntax(s: &[u8], signed: bool) -> bool {
    let digits = match s.trim_ascii_start() { [b'+', d @ ..] => d, [b'-', d @ ..] if signed => d, d => d };
    !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
}
fn field_width(v: &[u8], what: &[u8], max: i64) -> usize {
    let n = core::str::from_utf8(v.trim_ascii_start()).ok().and_then(|s| s.parse::<i64>().ok());
    n.filter(|&n| (0..=max).contains(&n)).unwrap_or_else(|| invalid(what, v, if integer_syntax(v, true) { LARGE } else { b"" })) as usize
}
const PAIRS: [[u8;2]; 100] = {
    let mut pairs = [[0;2]; 100];
    let mut i = 0;
    while i < pairs.len() {
        pairs[i] = [b'0' + i as u8 / 10, b'0' + i as u8 % 10];
        i += 1;
    }
    pairs
};
fn digits(mut n: u64, d: &mut [u8; 20]) -> &[u8] {
    let mut k = d.len();
    while n >= 100 {
        let pair = (n % 100) as u8;
        n /= 100;
        k -= 2;
        d[k..k+2].copy_from_slice(&PAIRS[pair as usize]);
    }
    d[k-2..k].copy_from_slice(&PAIRS[n as usize]);
    &d[k-2+(n < 10) as usize..]
}
fn file(path: &[u8], flags: i32) -> i32 {
    let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), flags | sys::O_CLOEXEC, 0o666) };
    if fd < 0 { die(1, &[&prefix(path), b": ", &sys::strerr(sys::errno())]); }
    fd
}
fn redirect(path: &[u8]) {
    let fd = file(path, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC);
    if fd != 1 {
        if unsafe { sys::dup2(fd, 1) } < 0 { die(1, &[&prefix(path), b": ", &sys::strerr(sys::errno())]); }
        close(fd);
    }
}

// A failed status report must not stop creation of the remaining pieces.
#[derive(Default)]
struct Reports(Option<i32>);
impl Reports {
    fn send(&mut self, line: &[u8]) {
        if self.0.is_none() { self.0 = sys::write_all(1, line).err(); }
    }
    fn finish(&self) {
        if let Some(e) = self.0 { die(1, &[b"write error: ", &sys::strerr(e)]); }
    }
}

fn no_lf(s: &[u8]) -> &[u8] { s.strip_suffix(b"\n").unwrap_or(s) }
fn input_name(f: &[u8]) -> Vec<u8> { prefix(if f == b"-" { b"standard input" } else { f }) }
fn inputs(mut files: Vec<Arg>, mut run: impl FnMut(i32) -> Result<(), i32>) -> i32 {
    if files.is_empty() { files.push(b"-"); }
    let mut st = 0;
    for f in files {
        let r = open(f);
        let err = match r { Err(e) => e, Ok(fd) => {
            let result = run(fd);
            close(fd);
            match result { Ok(()) => continue, Err(e) => e }
        }};
        let msg = sys::strerr(err);
        match (cli::base(cli::name()), r.is_ok()) {
            (b"tac", false) => say(&[b"failed to open ", &named(f), b" for reading: ", &msg]),
            (b"tac", true) => say(&[&input_name(f), b": read error: ", &msg]),
            (b"fmt", false) => say(&[b"cannot open ", &named(f), b" for reading: ", &msg]),
            (b"fmt", true) if f == b"-" => say(&[b"read error: ", &msg]),
            (b"fmt", true) => say(&[b"error reading ", &named(f), b": ", &msg]),
            _ => say(&[&prefix(f), b": ", &msg]),
        }
        st = 1;
    }
    st
}

#[inline]
fn emit(out: &mut Out, t: &[u8]) {
    if t.len() < SIZE { out.put(t); } else { out.flush(); cli::write(t); }
}

fn pad(out: &mut Out, mut n: usize, c: u8) {
    while n > SIZE {
        out.buf.resize(out.buf.len()+SIZE, c);
        out.flush();
        n -= SIZE;
    }
    out.buf.resize(out.buf.len()+n, c);
}

/// Borrow records from the read buffer. Only a record spanning reads needs a copy.
struct Records { buf: Buf, at: usize, held: Vec<u8> }
impl Records {
    fn new() -> Self { Self::with_size(SIZE) }
    fn with_size(size: usize) -> Self { Self { buf: Buf::new(size), at: 0, held: vec![] } }
    fn ready(&mut self, fd: i32) -> Result<bool, i32> {
        if self.at == self.buf.0.len() {
            self.at = 0;
            self.buf.0.clear();
            self.buf.fill(fd, self.buf.0.capacity())?;
        }
        Ok(!self.buf.0.is_empty())
    }
    fn next(&mut self, fd: i32, sep: u8) -> Result<Option<&[u8]>, i32> { self.limited(fd, sep, usize::MAX) }
    fn limited(&mut self, fd: i32, sep: u8, limit: usize) -> Result<Option<&[u8]>, i32> {
        self.take::<false>(fd, sep, limit)
    }
    fn take<const FORM_FEEDS: bool>(&mut self, fd: i32, sep: u8, limit: usize) -> Result<Option<&[u8]>, i32> {
        self.held.clear();
        loop {
            if !self.ready(fd)? { return Ok((!self.held.is_empty()).then_some(&self.held)); }
            let start = self.at;
            let rest = &self.buf.0[start..];
            let t = &rest[..rest.len().min(limit - self.held.len())];
            let stop = if FORM_FEEDS { line_break(t) } else { rt::memchr(t, sep) };
            if stop.is_some() || t.len() + self.held.len() == limit {
                self.at += stop.map_or(t.len(), |i| i+1);
                if self.held.is_empty() { return Ok(Some(&self.buf.0[start..self.at])); }
                self.held.extend_from_slice(&self.buf.0[start..self.at]);
                return Ok(Some(&self.held));
            }
            self.held.extend_from_slice(t);
            self.at = self.buf.0.len();
        }
    }
}

/// Bytes through the requested delimiter, or the entire buffer if more are needed.
fn through(t: &[u8], sep: u8, left: &mut usize) -> usize {
    if *left > 32 && *left > t.len()/64 {
        let n = rt::count(t, sep);
        if n < *left { *left -= n; return t.len(); }
    }
    let mut end = 0;
    while *left != 0 {
        let Some(i) = rt::memchr(&t[end..], sep) else { return t.len(); };
        end += i+1;
        *left -= 1;
    }
    end
}

/// Scan for both delimiters at once, even on a run of form feeds without newlines.
fn line_break(t: &[u8]) -> Option<usize> {
    use core::arch::x86_64::*;
    let mut i = 0;
    while i+16 <= t.len() {
        let mask = unsafe {
            let v = _mm_loadu_si128(t.as_ptr().add(i).cast());
            _mm_movemask_epi8(_mm_or_si128(_mm_cmpeq_epi8(v, _mm_set1_epi8(10)), _mm_cmpeq_epi8(v, _mm_set1_epi8(12))))
        };
        if mask != 0 { return Some(i + mask.trailing_zeros() as usize); }
        i += 16;
    }
    (i..t.len()).find(|&j| matches!(t[j], 10 | 12))
}

/// Keep the first block of a sized file or a short stream. Larger streams need an unnamed file.
fn spool(fd: i32, buf: &mut Vec<u8>, size_limit: usize, regular: Option<usize>) -> Result<Option<(i32, usize)>, i32> {
    let (mut tmp, mut size) = (-1, 0);
    buf.clear();
    buf.reserve(size_limit);
    loop {
        let at = buf.len();
        let r = read(fd, unsafe { buf.as_mut_ptr().add(at) }, size_limit - at);
        if r < 0 { close(tmp); return Err(-r as i32); }
        if r == 0 { return Ok((tmp >= 0).then_some((tmp, size))); }
        size += r as usize;
        unsafe { buf.set_len(at + r as usize) };
        if tmp < 0 {
            if buf.len() < size_limit { continue; }
            if let Some(n) = regular.filter(|&n| n >= size) { return Ok(Some((fd, n))); }
            for path in [rt::getenv(b"TMPDIR").unwrap_or(b"/tmp"), b"/tmp"] {
                tmp = unsafe { sys::open(sys::cstr(path).as_ptr(), 0o20200000 | sys::O_RDWR | sys::O_CLOEXEC, 0o600) }; // O_TMPFILE
                if tmp >= 0 { break; }
            }
            if tmp < 0 { return Err(sys::errno()); }
        }
        if let Err(e) = sys::write_all(tmp, buf) { close(tmp); return Err(e); }
        buf.clear();
    }
}

/// In coreutils' basic syntax a dot excludes NUL.
fn basic(args: Args, s: &[u8]) -> Result<Regex, &'static str> {
    compile(args, s, false, false)
}

// GNU's word assertions give undecodable UTF-8 bytes a different class
// from the shared matcher. Decide before opening any files.
fn external_re(s: &[u8]) -> bool {
    s.windows(2).any(|w| w[0] == b'\\' && (matches!(w[1], b'1'..=b'9') || loc::cur(0).utf8 && b"bB<>".contains(&w[1])))
}

fn compile(args: Args, s: &[u8], emacs: bool, icase: bool) -> Result<Regex, &'static str> {
    if external_re(s) { cli::original(args); }
    let mut pat = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let mut from = i;
        i += 1;
        match s[from] {
            b'.' => {
                // In ISO collation the first two code points have the same rank.
                pat.extend_from_slice(if emacs { b"[^\n]" } else if loc::cur(1).iso { b"\\([^\0]\\|\x01\\)" } else { b"[^\0]" });
                continue;
            }
            b'+' | b'?' if emacs => pat.push(b'\\'),
            b'\\' if i < s.len() => {
                if emacs && matches!(s[i], b'+' | b'?' | b'{' | b'}') { pat.push(s[i]); i += 1; continue; }
                i += 1;
            }
            b'[' => {
                if s.get(i) == Some(&b':') && s[i..].split(|&b| b == b']').next().is_some_and(|v| v.len() > 2 && v.ends_with(b":")) {
                    pat.extend_from_slice(b"[[.:.]");
                    i += 1;
                    from = i;
                }
                if s.get(i) == Some(&b'^') { i += 1; }
                if s.get(i) == Some(&b']') { i += 1; }
                while i < s.len() {
                    i += 1;
                    if s[i-1] == b']' { break; }
                    if s[i-1] == b'[' && matches!(s.get(i), Some(b':' | b'.' | b'=')) {
                        // Emacs has collating symbols and equivalence classes, but no named classes.
                        if emacs && s[i] == b':' {
                            pat.extend_from_slice(&s[from..i-1]);
                            pat.extend_from_slice(b"[.[.]");
                            from = i;
                            continue;
                        }
                        while i < s.len() && s[i] != b']' { i += 1; }
                        i += (i < s.len()) as usize;
                    }
                }
            }
            _ => {}
        }
        pat.extend_from_slice(&s[from..i]);
    }
    let mode = Mode { utf8: loc::cur(0).utf8, coll: if loc::cur(1).iso { loc::Coll::Iso } else { loc::Coll::Code }, icase };
    match Regex::any(&[&pat], mode, Syn::Bre, Whole::No).map_err(|e| e[0].1) {
        // GNU accepts some ranges as empty that the shared BRE parser rejects.
        Err("Invalid range end" | "Regular expression too big") => cli::original(args),
        result => result,
    }
}
