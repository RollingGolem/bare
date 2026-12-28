#![forbid(unsafe_code)]
use bare::fs::{self, Io};
use super::*;
use core::cmp::Ordering;

const LONG: &[Long] = &[
    opt("alternative", b'a', 0), opt("alphanum", b'd', 0), opt("ignore-case", b'f', 0),
    opt("terminate", b't', 1), VERSION, HELP,
];
const USAGE: Arg = b"Usage: look [options] <string> [file]
Print matching lines from a sorted file. Without a file, use -df and the dictionary.
  -a, --alternative     use the alternative dictionary
  -d, --alphanum        compare only blanks and alphanumeric characters
  -f, --ignore-case     ignore case
  -t, --terminate CHAR  end the prefix just after CHAR
  -h, --help            show help
  -V, --version         show version
";

fn keep(c: u8) -> bool { c.is_ascii_alphanumeric() || matches!(c, b' ' | b'\t') }

// Small random reads during the search, then sequential reads for output.
// A concurrent truncation is a read error, even in the middle of a long line.
struct Window { fd: i32, start: usize, len: usize, buf: Vec<u8>, size: usize }
impl Window {
    fn at(&mut self, pos: usize) -> Io<&[u8]> {
        if pos.wrapping_sub(self.start) >= self.buf.len() {
            self.start = pos;
            self.buf.clear();
            if sys::read_more_at(self.fd, Some(pos), &mut self.buf, (self.len - pos).min(self.size))? == 0 { return Err(5); }
        }
        Ok(&self.buf[pos - self.start..])
    }

    fn next(&mut self, mut pos: usize, end: usize) -> Io<usize> {
        while pos < end {
            let b = self.at(pos)?;
            if let Some(i) = rt::memchr(&b[..b.len().min(end - pos)], b'\n') { return Ok(pos+i+1); }
            pos += b.len();
        }
        Ok(end)
    }
}

struct Prefix<'a> { key: &'a [u8], dict: bool, fold: bool }
impl Prefix<'_> {
    fn compare(&self, file: &mut Window, mut pos: usize) -> Io<Ordering> {
        let mut key = self.key;
        while pos < file.len {
            let block = file.at(pos)?;
            for &c in block {
                if c == b'\n' { return Ok(Ordering::Less); }
                if self.dict && !keep(c) { continue; }
                let d = if self.fold { c.to_ascii_lowercase() } else { c };
                if d != key[0] { return Ok(d.cmp(&key[0])); }
                key = &key[1..];
                if key.is_empty() { return Ok(Ordering::Equal); }
            }
            pos += block.len();
        }
        Ok(Ordering::Less)
    }

    // For a sorted dictionary, matching lines form one contiguous interval.
    fn bound(&self, file: &mut Window, mut lo: usize, upper: bool) -> Io<usize> {
        let mut hi = file.len;
        let before = |ord| ord == Ordering::Less || upper && ord == Ordering::Equal;
        while hi - lo > 1 {
            let p = file.next(lo + (hi - lo) / 2, hi)?;
            if p == hi { break; }
            if before(self.compare(file, p)?) { lo = p; } else { hi = p; }
        }
        while lo < hi && before(self.compare(file, lo)?) { lo = file.next(lo, hi)?; }
        Ok(lo)
    }

    fn print(&self, fd: i32, len: usize) -> Io<i32> {
        if len == 0 { return Err(22); }
        let mut file = Window { fd, len, start: 0, buf: Vec::new(), size: 4096 };
        let (mut lo, mut end) = (0, len);
        if !self.key.is_empty() {
            lo = self.bound(&mut file, 0, false)?;
            if lo == len || self.compare(&mut file, lo)? != Ordering::Equal { return Ok(1); }
            end = file.next(lo, len)?;
            while end < len && self.compare(&mut file, end)? == Ordering::Equal {
                if end - lo >= 4096 {
                    end = self.bound(&mut file, end, true)?;
                    break;
                }
                end = file.next(end, len)?;
            }
        }
        while end - lo >= 4096 {
            let left = end - lo;
            let n = fs::sendfile(fd, 1, Some(&mut lo), left);
            if n == -4 { continue; }
            if n <= 0 { break; }
        }
        file.size = 64 << 10;
        while lo < end {
            let block = file.at(lo)?;
            let n = block.len().min(end - lo);
            output(&block[..n]);
            lo += n;
        }
        Ok(0)
    }
}

pub(super) fn run(args: Args) -> i32 {
    let mut o = options(args, b"t", LONG);
    let (mut alt, mut dict, mut fold, mut term) = (false, false, false, None);
    while let Some((c, arg)) = o.next() {
        match c as u8 {
            b'a' => alt = true,
            b'd' => dict = true,
            b'f' => fold = true,
            b't' => term = arg.unwrap().first().copied(),
            b'h' | b'V' => return info(c as u8, USAGE),
            _ => o.invalid(c),
        }
    }
    let (word, path) = match o.free.as_slice() {
        [word, path] => (*word, *path),
        [word] => {
            dict = true;
            fold = true;
            let file = if alt { b"/usr/share/dict/web2" } else {
                rt::getenv(b"WORDLIST").filter(|p| sys::access(&p, 4) == 0).unwrap_or(b"/usr/share/dict/words")
            };
            (*word, file)
        }
        _ => mistake(b"bad usage"),
    };
    let end = term.and_then(|c| rt::memchr(word, c)).map_or(word.len(), |i| i + 1);
    let mut normalized;
    let mut key = &word[..end];
    if dict || fold {
        normalized = key.to_vec();
        if dict { normalized.retain(|&c| keep(c)); }
        if fold { normalized.make_ascii_lowercase(); }
        key = &normalized;
    }
    fs::open(fs::CWD, path, sys::O_RDONLY, 0).and_then(|fd| {
        Prefix { key, dict, fold }.print(fd.0, fd.stat()?.size as usize)
    }).unwrap_or_else(|e| die(1, &[path, b": ", &sys::strerr(e)]))
}
