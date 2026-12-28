#![deny(unsafe_code)]
use crate::*;
use core::arch::x86_64::*;
use bare::{cli::{Long, Options, Out}, locale};

const HELP: &[u8] = br"Usage: paste [OPTION]... [FILE]...
Merge corresponding lines of each FILE. With no FILE or with -, read standard input.

  -d, --delimiters=LIST  cycle through LIST instead of TAB (\0 means no delimiter)
  -s, --serial           merge the lines of each file in turn
  -z, --zero-terminated  end lines with NUL
";

fn delimiters(mut list: &[u8]) -> Vec<&[u8]> {
    let original = list;
    let mut quoted = false;
    let mut d: Vec<&[u8]> = vec![];
    while !list.is_empty() {
        let escaped = list[0] == b'\\';
        if escaped {
            list = &list[1..];
            if list.is_empty() {
                let mut name = vec![];
                quote(original, if quoted { Style::C } else { Style::Literal }, &mut name);
                die(1, &[b"delimiter list ends with an unescaped backslash: ", &name]);
            }
        }
        let (c, n) = locale::decode(list, 0, locale::cur(0).utf8);
        quoted |= matches!(list[0], b'"' | b':') || !bare::quote::printable(c);
        let s = &list[..n];
        d.push(if escaped { match s { b"0" => b"", b"b" => b"\x08", b"f" => b"\x0c", b"n" => b"\n", b"r" => b"\r", b"t" => b"\t", b"v" => b"\x0b", _ => s } } else { s });
        list = &list[n..];
    }
    if d.is_empty() { d.push(b""); }
    d
}

/// Save all matches from a vector scan. Short records often share the same cache line.
#[derive(Default)]
pub(super) struct Ends { scanned: usize, mask: u64 }
impl Ends {
    fn scan(&mut self, b: &[u8], end: u8) -> Option<()> {
        while self.scanned < b.len() {
            if b.len() < 64 {
                for (i, &x) in b.iter().enumerate() { self.mask |= ((x == end) as u64) << i; }
                self.scanned = 64;
            } else {
                let i = self.scanned.min(b.len() - 64);
                let blocks = b[i..].first_chunk::<64>().unwrap().as_chunks::<16>().0;
                #[expect(unsafe_code, reason = "SSE2 is part of the x86-64 ABI")]
                unsafe {
                    let x = _mm_set1_epi8(end as i8);
                    let bits = |j: usize| _mm_movemask_epi8(_mm_cmpeq_epi8(x, bare::simd::load16(&blocks[j]))) as u64;
                    self.mask = bits(0) | bits(1) << 16 | bits(2) << 32 | bits(3) << 48;
                }
                self.mask &= u64::MAX << (self.scanned - i);
                self.scanned = i + 64;
            }
            if self.mask != 0 { return Some(()); }
        }
        None
    }

    #[inline(always)]
    pub(super) fn next(&mut self, b: &[u8], end: u8) -> Option<usize> {
        if self.mask == 0 { self.scan(b, end)?; }
        Some(self.pop())
    }
    #[inline]
    fn pop(&mut self) -> usize {
        let i = self.mask.trailing_zeros() as usize;
        self.mask &= self.mask - 1;
        self.scanned - 64 + i
    }
}

/// A borrowed piece up to (but not including) the next record separator or buffer boundary.
pub(super) struct Input { fd: i32, buf: Buf, at: usize, ends: Ends }
impl Input {
    pub(super) fn new(fd: i32, size: usize) -> Self { Self { fd, buf: Buf::new(size), at: 0, ends: Ends::default() } }
    #[inline(always)]
    pub(super) fn part(&mut self, end: u8) -> Result<Option<(&[u8], bool)>, i32> {
        if self.at == self.buf.0.len() {
            if self.fd < 0 { return Ok(None); }
            match self.buf.fill(self.fd, usize::MAX) {
                Ok([]) => { self.finish(); return Ok(None); }
                Err(e) => { self.finish(); return Err(e); }
                _ => { self.at = 0; self.ends = Ends::default(); }
            }
        }
        let b = &self.buf.0;
        let start = self.at;
        let k = self.ends.next(b, end).unwrap_or(b.len());
        let done = k != b.len();
        self.at = k + done as usize;
        Ok(Some((&b[start..k], done)))
    }
    fn buffered(&mut self) -> &[u8] {
        let i = self.ends.pop();
        let start = self.at;
        self.at = i + 1;
        &self.buf.0[start..i]
    }
    pub(super) fn finish(&mut self) { close(self.fd); self.fd = -1; self.at = self.buf.0.len(); }
}

#[inline]
pub(super) fn piece(out: &mut Out, b: &[u8]) {
    match b { [] => (), [x] => out.buf.push(*x), _ => out.put(b) }
}

fn merge_file(file: &mut Input, d: &[&[u8]], end: u8, out: &mut Out) -> Result<(), i32> {
    let mut pending = false;
    if d.len() == 1 && d[0].len() <= 1 {
        while !file.buf.fill(file.fd, usize::MAX)?.is_empty() {
            if pending { out.put(d[0]); }
            let b = &mut file.buf.0;
            pending = b.last() == Some(&end);
            if pending { b.pop(); }
            let n = tr::replace(b, end, d[0].first().copied());
            out.put(&b[..n]);
        }
    } else {
        let mut sep = 0;
        while let Some((p, done)) = file.part(end)? {
            if pending {
                out.put(d[sep]);
                sep += 1;
                if sep == d.len() { sep = 0; }
            }
            out.put(p);
            pending = done;
        }
    }
    Ok(())
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut o = Options::new(args, b"d", b"", &[Long("serial", b's' as u32, 0), Long("delimiters", b'd' as u32, 1),
        Long("zero-terminated", b'z' as u32, 0), Long("help", 256, 0), Long("version", 257, 0)], usage1);
    let (mut list, mut serial, mut end) = (&b"\t"[..], false, b'\n');
    while let Some((c, a)) = o.next() {
        if c == 256 { cli::write(HELP); return 0; }
        if c == 257 { return about(); }
        match c as u8 { b'd' => list = a.unwrap(), b's' => serial = true, b'z' => end = 0, _ => o.invalid(c) }
    }
    let d = delimiters(list);
    if o.free.is_empty() { o.free.push(b"-"); }
    let dashes = o.free.iter().filter(|&&f| f == b"-").count();
    let (mut out, mut status) = (Out::new(), 0);
    let mut error = |name: &[u8], e| { say(&[&prefix(name), b": ", &sys::strerr(e)]); status = 1; };
    if serial {
        for f in o.free {
            let fd = match cut::source(f) { Ok(fd) => fd, Err(e) => { error(f, e); continue; } };
            let mut file = Input::new(fd, 64 << 10);
            if let Err(e) = merge_file(&mut file, &d, end, &mut out) { error(f, e); }
            file.finish();
            out.put(&[end]);
        }
    } else {
        let mut files = vec![];
        let mut columns = vec![];
        let mut stdin = None;
        let size = ((256 << 10) / o.free.len()).clamp(4096, 64 << 10);
        for (j, &f) in o.free.iter().enumerate() {
            let sep = if j + 1 == o.free.len() { &b""[..] } else { d[j % d.len()] };
            if f == b"-" {
                if let Some(i) = stdin { columns.push((i, sep)); continue; }
                stdin = Some(files.len());
            }
            let fd = cut::source(f).unwrap_or_else(|e| die(1, &[&prefix(f), b": ", &sys::strerr(e)]));
            columns.push((files.len(), sep));
            files.push(Input::new(fd, size));
        }
        if stdin.is_some() && files.len() > 1 && sys::fcntl(0, sys::F_GETFD, 0) < 0 {
            die(1, &[b"standard input is closed"]);
        }
        loop {
            // Between refills, combine complete pairs without checking for partial or missing columns.
            if let &[(_, sep), (right, _)] = columns.as_slice() {
                while files[0].ends.mask != 0 && files[right].ends.mask != 0
                    && (right != 0 || !files[0].ends.mask.is_power_of_two()) {
                    piece(&mut out, files[0].buffered());
                    piece(&mut out, sep);
                    piece(&mut out, files[right].buffered());
                    out.buf.push(end);
                }
            }
            // Delay the separators until the first non-exhausted column proves there's a row.
            let mut any = false;
            for (i, &(k, sep)) in columns.iter().enumerate() {
                let file = &mut files[k];
                while let Some((p, done)) = file.part(end).unwrap_or_else(|e| {
                    for _ in 0..if Some(k) == stdin { dashes } else { 1 } { error(o.free[i], e); }
                    None
                }) {
                    if !any {
                        for &(_, sep) in &columns[..i] { piece(&mut out, sep); }
                        any = true;
                    }
                    piece(&mut out, p);
                    if done { break; }
                }
                if any { piece(&mut out, sep); }
            }
            if !any { break; }
            out.put(&[end]);
        }
    }
    out.flush();
    status | cut::finish_stdin(dashes > 0)
}
