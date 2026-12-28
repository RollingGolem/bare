// sort, uniq and comm keep records in the read buffer. Only a record that outlives the buffer moves.
use crate::*;
use bare::locale as loc;
use core::cmp::Ordering;

pub(crate) struct Lines {
    pub fd: i32, buf: Vec<u8>, room: usize, eof: bool, pub range: Option<core::ops::Range<u64>>,
    prev: usize, last: usize, at: usize, end: usize,
}
impl Lines {
    pub fn new(fd: i32, room: usize) -> Self {
        Self { fd, buf: Vec::with_capacity(room), room, eof: false, range: None, prev: 0, last: 0, at: 0, end: 0 }
    }
    /// Two names for stdin take turns drawing from the same read buffer.
    pub fn take(&mut self, s: &[u8]) {
        self.buf.copy_within(self.at..self.end, 0);
        self.prev = 0;
        self.last = self.end - self.at;
        self.buf.truncate(self.last);
        self.buf.extend_from_slice(s);
        self.at = self.last;
        self.end = self.buf.len();
    }
    pub fn current(&self) -> &[u8] { &self.buf[self.at..self.end] }
    pub fn previous(&self) -> &[u8] { &self.buf[self.prev..self.last] }
    /// Move to the last identical record already buffered, without searching for individual delimiters.
    pub fn repeats(&mut self) -> u64 {
        let line = self.current();
        if line.is_empty() { return 0; }
        let mut rest = &self.buf[self.end..];
        let mut count = 0;
        while let Some(tail) = rest.strip_prefix(line) { rest = tail; count += 1; }
        let bytes = self.buf.len() - self.end - rest.len();
        self.at += bytes;
        self.end += bytes;
        count
    }
    pub fn advance(&mut self, eol: u8) -> Result<bool, i32> {
        self.at = self.end;
        self.next(eol, false)
    }
    /// A record includes its delimiter. At EOF the current record is empty.
    pub fn next(&mut self, eol: u8, keep: bool) -> Result<bool, i32> {
        if !keep { self.prev = self.at; self.last = self.end; }
        self.at = self.end;
        let mut i = self.at;
        loop {
            if let Some(n) = rt::memchr(&self.buf[i..], eol) { self.end = i + n + 1; return Ok(true); }
            if self.eof || self.range.as_ref().is_some_and(|r| r.is_empty()) {
                if self.at == self.buf.len() { return Ok(false); }
                self.buf.push(eol);
                self.end = self.buf.len();
                return Ok(true);
            }
            if self.at != self.last - self.prev {
                self.buf.copy_within(self.prev..self.last, 0);
                self.last -= self.prev;
                self.prev = 0;
                self.buf.copy_within(self.at.., self.last);
                self.buf.truncate(self.buf.len() - self.at + self.last);
                self.at = self.last;
                self.end = self.at;
            }
            i = self.buf.len();
            let room = self.room.max((i - self.at).min(128 << 10));
            self.buf.reserve(room);
            let dst = unsafe { self.buf.as_mut_ptr().add(i) };
            let n = if let Some(r) = &mut self.range {
                let count = room.min((r.end - r.start) as usize);
                let n = unsafe { rt::call(17, self.fd as usize, dst as usize, count, r.start as usize, 0, 0) };
                if n == -4 { continue; }
                if n > 0 { r.start += n as u64; }
                n
            } else { read(self.fd, dst, room) };
            if n < 0 { return Err(-n as i32); }
            unsafe { self.buf.set_len(i + n as usize) };
            self.eof = n == 0;
        }
    }
}

pub(crate) fn record(out: &mut cli::Out, line: &[u8]) {
    if line.len() >= 128 << 10 { out.flush(); cli::write(line); } else { out.put(line); }
}

pub(crate) fn old() -> bool {
    rt::getenv(b"_POSIX2_VERSION").and_then(|v| core::str::from_utf8(v).ok()?.parse::<i32>().ok()).is_some_and(|v| v < 200112)
}

/// Does this option take the following argument, even if it looks like an obsolete key?
pub(crate) fn following(a: &[u8], short: &[u8], long: &[cli::Long]) -> bool {
    if let Some(name) = a.strip_prefix(b"--") { return long.iter().any(|x| x.2 == 1 && x.0.as_bytes().starts_with(name)); }
    a.iter().position(|c| short.contains(c)) == Some(a.len() - 1)
}

#[inline]
pub(crate) fn blank(s: &[u8], i: usize, utf8: bool) -> (bool, usize) {
    let c = s[i];
    if c < 128 || !utf8 { return (matches!(c, b' ' | b'\t' | b'\n'), 1); }
    let (c, n) = loc::decode(s, i, true);
    (loc::is(6, c), n)
}
pub(crate) fn fields(s: &[u8], mut n: usize, utf8: bool) -> usize {
    let mut i = 0;
    while n != 0 && i < s.len() {
        let mut word = false;
        while i < s.len() {
            let (space, k) = blank(s, i, utf8);
            if word && space { break; }
            word = !space;
            i += k;
        }
        n -= 1;
    }
    i
}
pub(crate) fn chars(s: &[u8], n: usize, utf8: bool) -> usize {
    if n >= s.len() || !utf8 { return n.min(s.len()); }
    let mut i = 0;
    for _ in 0..n {
        if i == s.len() { break; }
        i += if s[i] < 128 { 1 } else { loc::decode(s, i, true).1 };
    }
    i
}

// The primary ASCII order in en_US is dollar, digits, then letters regardless of case.
fn primary(mut a: &[u8], mut b: &[u8]) -> Ordering {
    while a.len() >= 8 && b.len() >= 8 && a[..8] == b[..8] { a = &a[8..]; b = &b[8..]; }
    fn weights(s: &[u8]) -> impl Iterator<Item = u8> + '_ {
        s.iter().filter(|c| **c == b'$' || c.is_ascii_alphanumeric()).map(u8::to_ascii_uppercase)
    }
    weights(a).cmp(weights(b))
}

/// glibc collates each NUL-separated string in turn.
pub(crate) fn compare(mut a: &[u8], mut b: &[u8]) -> Ordering {
    let l = loc::cur(1);
    if !l.iso { return a.cmp(b); }
    loop {
        if a == b { return Ordering::Equal; }
        let i = rt::memchr(a, 0).unwrap_or(a.len());
        let j = rt::memchr(b, 0).unwrap_or(b.len());
        let (x, y) = (&a[..i], &b[..j]);
        if x != y {
            if x.is_ascii() && y.is_ascii() {
                let c = primary(x, y);
                if !c.is_eq() { return c; }
            }
            let c = loc::compare(x, y, l);
            if !c.is_eq() { return c; }
        }
        if i == a.len() || j == b.len() { return (a.len() > i).cmp(&(b.len() > j)); }
        a = &a[i + 1..];
        b = &b[j + 1..];
    }
}
