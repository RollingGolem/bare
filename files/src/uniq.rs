use crate::*;
use crate::sort::lines::{chars, fields, old, record, Lines};
use bare::{cli::{Long, Options, Out}, locale};

const HELP: &[u8] = b"Usage: uniq [OPTION]... [INPUT [OUTPUT]]
Keep the first of each run of equal lines. A missing name or - uses standard input or output.

  -c, --count                   prefix each line with its count
  -d, --repeated                only repeated lines
  -D, --all-repeated[=METHOD]   all copies of repeated lines (none, prepend, separate)
      --group[=METHOD]          delimit groups (separate, prepend, append, both)
  -f, --skip-fields=N           skip N fields before comparing
  -s, --skip-chars=N            then skip N characters
  -w, --check-chars=N           compare at most N characters
  -i, --ignore-case             ignore case
  -u, --unique                  only lines that occur once
  -z, --zero-terminated         lines end in a 0 byte
";
const LONG: &[Long] = &[
    Long("count", 99, 0), Long("repeated", 100, 0), Long("all-repeated", 68, 2), Long("skip-fields", 102, 1),
    Long("group", 258, 2), Long("ignore-case", 105, 0), Long("skip-chars", 115, 1), Long("unique", 117, 0),
    Long("zero-terminated", 122, 0), Long("check-chars", 119, 1), Long("help", 256, 0), Long("version", 257, 0),
];
fn bad(m: &[&[u8]]) -> ! { say(m); usage1() }
fn count(s: &[u8], what: &[u8]) -> usize {
    let a = s.trim_ascii_start();
    if a.strip_prefix(b"-").is_some_and(|s| !s.is_empty() && s.iter().all(|b| *b == b'0')) { return 0; }
    let a = a.strip_prefix(b"+").unwrap_or(a);
    if a.is_empty() || !a.iter().all(u8::is_ascii_digit) { die(1, &[s, b": invalid number of ", what]); }
    a.iter().fold(0usize, |n, b| n.saturating_mul(10).saturating_add((b - b'0') as usize))
}
fn put_count(out: &mut Out, mut n: u64) {
    let mut b = [b' '; 21];
    let mut i = b.len() - 1;
    while n != 0 { i -= 1; b[i] = b'0' + (n % 10) as u8; n /= 10; }
    out.put(&b[i.min(b.len() - 8)..]);
}
fn legacy(args: &[&'static [u8]]) -> Option<Vec<&'static [u8]>> {
    if !args.iter().any(|a| a.starts_with(b"+")) || !old() { return None; }
    let strict = rt::getenv(b"POSIXLY_CORRECT").is_some();
    let mut out = vec![args[0]];
    let mut i = 1;
    while i < args.len() {
        let a = args[i];
        if a == b"--" { break; }
        if a.starts_with(b"+") && a.len() > 1 && a[1..].iter().all(u8::is_ascii_digit) { out.push(b"-s"); }
        else if a.starts_with(b"-") && a.len() > 1 {
            if sort::lines::following(a, b"fsw", LONG) && i + 1 < args.len() { out.push(a); i += 1; }
        } else if strict { break; }
        out.push(args[i]);
        i += 1;
    }
    out.extend_from_slice(&args[i..]);
    Some(out)
}
pub fn main(args: &[&'static [u8]]) -> i32 {
    let (mut counts, mut single, mut repeat, mut all, mut group, mut fold) = (false, true, true, false, false, false);
    let (mut eol, mut delim, mut skip, mut offset, mut width) = (b'\n', 0, 0, 0, usize::MAX);
    let mut digits = None;
    let legacy = legacy(args);
    let mut p = Options::new(legacy.as_deref().unwrap_or(args), b"fsw", b"", LONG, usage1);
    while let Some((c, a)) = p.next() {
        if p.free.len() > 2 { bad(&[b"extra operand ", &cli::quote(p.free[2])]); }
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => {
                group = true;
                delim = ls::word(a.unwrap_or(b"separate"), b"--group", &[("prepend", 1), ("append", 2), ("separate", 3), ("both", 4)], |x, y| x == y, 1);
            }
            _ => match c as u8 {
                b'c' => counts = true, b'd' => single = false, b'u' => repeat = false, b'i' => fold = true, b'z' => eol = 0,
                b'D' => {
                    single = false;
                    all = true;
                    delim = ls::word(a.unwrap_or(b"none"), b"--all-repeated", &[("none", 0), ("prepend", 1), ("separate", 3)], |x, y| x == y, 1);
                }
                b'f' => { skip = count(a.unwrap(), b"fields to skip"); digits = None; }
                b's' => offset = count(a.unwrap(), b"bytes to skip"),
                b'w' => width = count(a.unwrap(), b"bytes to compare"),
                d @ b'0'..=b'9' => {
                    skip = digits.unwrap_or(0usize).saturating_mul(10).saturating_add((d - b'0') as usize);
                    digits = Some(skip);
                }
                _ => p.invalid(c),
            },
        }
    }
    if p.free.len() > 2 { bad(&[b"extra operand ", &cli::quote(p.free[2])]); }
    if group {
        if !single || !repeat || counts { bad(&[b"--group is mutually exclusive with -c/-d/-D/-u"]); }
        all = true;
    }
    if all && counts { bad(&[b"printing all duplicated lines and repeat counts is meaningless"]); }

    if (fold || skip != 0 || offset != 0 || width != usize::MAX) && !locale::cur(0).utf8 && !sort::supported(b"LC_CTYPE") { cli::original(args); }
    let f = p.free.first().copied().unwrap_or(b"-");
    let error = |f: &[u8], e| die(1, &[&prefix(f), b": ", &sys::strerr(e)]);
    let fd = open(f).unwrap_or_else(|e| error(f, e));
    if let Some(&dst) = p.free.get(1).filter(|s| **s != b"-") {
        let to = unsafe { sys::open(sys::cstr(dst).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC, 0o666) };
        if to < 0 || unsafe { sys::dup2(to, 1) } < 0 { error(dst, sys::errno()); }
        if to != 1 { close(to); }
    }
    let utf8 = locale::cur(0).utf8;
    let plain = skip == 0 && offset == 0 && width == usize::MAX;
    let key = |s: &[u8]| {
        if plain { return 0..s.len() - 1; }
        let s = &s[..s.len() - 1];
        let mut i = fields(s, skip, utf8);
        i += chars(&s[i..], offset, utf8);
        i..i + chars(&s[i..], width, utf8)
    };
    let mut lines = Lines::new(fd, 64 << 10);
    let mut out = Out::new();
    let tty = unsafe { sys::isatty(1) } == 1;
    let immediate = single && repeat && !all && !counts;
    let (mut n, mut keep, mut first, mut prev) = (0, false, true, 0..0);
    loop {
        let more = lines.next(eol, keep).unwrap_or_else(|e| {
            out.flush();
            die(1, &[b"error reading ", &named(if f == b"-" { b"standard input" } else { f }), b": ", &sys::strerr(e)])
        });
        let (a, b) = (lines.previous(), lines.current());
        let this = if more { key(b) } else { 0..0 };
        let same = more && n != 0 && if fold { a[prev.clone()].eq_ignore_ascii_case(&b[this.clone()]) } else { a[prev.clone()] == b[this.clone()] };
        if immediate {
            if more && !same { record(&mut out, b); }
        } else if n != 0 && if same { all } else if n == 1 { single } else { repeat } {
            if n == 1 && delim != 0 && (!first || matches!(delim, 1 | 4)) { out.put(&[eol]); }
            if counts { put_count(&mut out, n); }
            record(&mut out, a);
            first = false;
        }
        if !more { break; }
        if tty { out.flush(); }
        n = if same { n + 1 } else { 1 };
        if same && !all { n += lines.repeats(); }
        keep = same && !all && !immediate;
        if !keep { prev = this; }
    }
    if !first && matches!(delim, 2 | 4) { out.put(&[eol]); }
    out.flush();
    close(fd);
    if unsafe { sys::close(1) } != 0 { die(1, &[b"write error: ", &sys::strerr(sys::errno())]); }
    0
}
