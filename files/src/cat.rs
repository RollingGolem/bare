#![forbid(unsafe_code)]
use crate::*;
use bare::cli::{Long, Options, Out};

const HELP: &[u8] = b"Usage: cat [OPTION]... [FILE]...
Writes each FILE to standard output, one after the other. FILE - is standard input, the default.

  -n, --number             number all lines
  -b, --number-nonblank    number lines that aren't empty
  -s, --squeeze-blank      no more than one empty line in a row
  -E, --show-ends          $ at the end of each line
  -T, --show-tabs          tabs as ^I
  -v, --show-nonprinting   other control characters as ^X, high bytes as M-X
  -A, --show-all           -vET
  -e, -t                   -vE, -vT
  -u                       ignored
";
const LONG: &[Long] = &[Long("number-nonblank", b'b' as u32, 0), Long("number", b'n' as u32, 0), Long("squeeze-blank", b's' as u32, 0), Long("show-nonprinting", b'v' as u32, 0), Long("show-ends", b'E' as u32, 0), Long("show-tabs", b'T' as u32, 0), Long("show-all", b'A' as u32, 0), Long("help", 256, 0), Long("version", 257, 0)];
const SIZE: usize = 128 << 10;

#[derive(Default)]
struct Show { num: bool, filled: bool, ends: bool, tabs: bool, all: bool, squeeze: bool }
pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut s = Show::default();
    let mut o = Options::new(args, b"", b"", LONG, usage1);
    while let Some((c, _)) = o.next() {
        if c == 256 { cli::write(HELP); return 0; }
        if c == 257 { return about(); }
        match c as u8 { b'b' => s.filled = true, b'n' => s.num = true, b's' => s.squeeze = true, b'v' => s.all = true, b'E' => s.ends = true, b'T' => s.tabs = true, b'A' => (s.all, s.ends, s.tabs) = (true, true, true), b'e' => (s.all, s.ends) = (true, true), b't' => (s.all, s.tabs) = (true, true), b'u' => {} _ => o.invalid(c) }
    }
    let plain = !(s.num || s.filled || s.ends || s.tabs || s.all || s.squeeze);
    let files = if o.free.is_empty() { vec![&b"-"[..]] } else { o.free };
    let out = sys::do_fstat(1).unwrap_or_else(|| die(1, &[b"standard output: ", &sys::strerr(sys::errno())]));
    let (mut buf, mut st) = (Buf::new(SIZE), 0);
    let mut f = Format { s, out: Out::new(), line: 0, start: true, blank: 0, cr: false };
    for name in files {
        let mut fail = |f: &mut Format, m: &[&[u8]]| { f.out.flush(); say(m); st = 1; };
        let fd = match open(name) { Ok(fd) => fd, Err(e) => { fail(&mut f, &[&prefix(name), b": ", &sys::strerr(e)]); continue; } };
        let i = sys::do_fstat(fd);
        // Copying a file to its own end would never stop.
        if let Some(i) = i {
            if i.mode & sys::S_IFMT == sys::S_IFREG && (i.dev, i.ino) == (out.dev, out.ino) {
                let at = sys::lseek(fd, 0, 1);
                let to = if sys::fcntl(1, 3, 0) & sys::O_APPEND != 0 { sys::lseek(1, 0, 2) } else { sys::lseek(1, 0, 1) };
                if at < to { fail(&mut f, &[&prefix(name), b": input file is output file"]); close(fd); continue; }
            }
        }
        let r = if plain { copy(fd, &mut buf, u64::MAX) } else { loop { match buf.fill(fd, SIZE) { Ok([]) => break Ok(()), Ok(b) => { f.text(b); f.wait(fd); } Err(e) => break Err(e) } } };
        if let Err(e) = r { fail(&mut f, &[&prefix(name), b": ", &sys::strerr(e)]); }
        close(fd);
    }
    if f.cr { f.out.put(b"\r"); }
    f.out.flush();
    st
}
struct Format { s: Show, out: Out, line: u64, start: bool, blank: u32, /** A \r is waiting to see whether \n follows. */ cr: bool }
impl Format {
    /// Text must not wait here while more input is awaited.
    fn wait(&mut self, fd: i32) { let mut p = sys::Pollfd { fd, events: 1, revents: 0 }; if p.poll(0) == 0 { self.out.flush(); } }
    fn text(&mut self, mut t: &[u8]) {
        // Unnumbered transformations can include newlines in the byte pass.
        if (self.s.all || self.s.tabs && !self.s.ends) && !self.s.num && !self.s.filled && !self.s.squeeze {
            return self.plain(t);
        }
        while !t.is_empty() {
            let end = sys::find_byte(t, b'\n');
            let l = &t[..end.unwrap_or(t.len())];
            if self.start && l.is_empty() {
                self.blank += 1;
                if self.s.squeeze && self.blank > 1 { t = &t[1..]; continue; }
            } else { self.blank = 0; }
            if self.start && (self.s.filled && !l.is_empty() || self.s.num && !self.s.filled) {
                self.line += 1;
                let mut d = [b' '; 21];
                d[20] = b'\t';
                let (mut k, mut n) = (20, self.line);
                while n > 0 { k -= 1; d[k] = b'0' + (n % 10) as u8; n /= 10; }
                self.out.put(&d[k.min(14)..]);
            }
            if self.cr && (!l.is_empty() || end.is_none()) { self.cr = false; self.out.put(b"\r"); }
            self.line(l, end.is_none());
            self.start = end.is_some();
            if end.is_none() { return; }
            if core::mem::take(&mut self.cr) { self.out.put(b"^M"); }
            self.out.put(if self.s.ends { b"$\n" } else { b"\n" });
            t = &t[l.len() + 1..];
        }
    }
    fn line(&mut self, mut l: &[u8], open: bool) {
        // With -E, \r before a line end shows.
        if self.s.ends && !self.s.all && l.last() == Some(&b'\r') { l = &l[..l.len() - 1]; if open { self.plain(l); self.cr = true; return; } self.plain(l); self.out.put(b"^M"); return; }
        self.plain(l);
    }
    fn plain(&mut self, mut line: &[u8]) {
        if !self.s.all && !self.s.tabs { return self.out.put(line); }
        if !self.s.all {
            while let Some(i) = rt::memchr(line, b'\t') {
                let buf = &mut self.out.buf;
                buf.extend_from_slice(&line[..i]);
                line = &line[i+1..];
                buf.extend_from_slice(b"^I");
                // Batch dense tabs to avoid searching once per byte.
                if !line.get(..4).is_some_and(|b| b.contains(&b'\t')) { continue; }
                let mut n = buf.len();
                let (block, rest) = line.split_at(line.len().min(256));
                buf.resize(n + block.len() * 2, 0);
                for &c in block {
                    let tab = c == b'\t';
                    buf[n..n+2].copy_from_slice(&[if tab { b'^' } else { c }, b'I']);
                    n += 1 + tab as usize;
                }
                buf.truncate(n);
                line = rest;
            }
            return self.out.put(line);
        }
        for mut l in line.chunks(4096) {
            let buf = &mut self.out.buf;
            let mut n = buf.len();
            // Mark bytes outside printable ASCII up to the first match.
            let plain = |b: &[u8; 8]| {
                const ONE: u64 = 0x0101010101010101;
                let x = u64::from_le_bytes(*b);
                x | x.wrapping_add(ONE) | x.wrapping_sub(ONE * 32)
            };
            if l.as_chunks::<8>().0.iter().all(|b| plain(b) & 0x8080808080808080 == 0)
                && l.as_chunks::<8>().1.iter().all(|b| (32..127).contains(b)) {
                self.out.put(l);
                continue;
            }
            buf.resize(n + 4 * l.len(), 0);
            let escape = |buf: &mut [u8], n: &mut usize, c| {
                let (bytes, len) = match c {
                    b'\t' if !self.s.tabs => ([c; 4], 1),
                    b'\n' if self.s.ends => (*b"$\n\0\0", 2),
                    b'\n' => ([c; 4], 1),
                    _ => ESCAPE[c as usize],
                };
                buf[*n..*n+4].copy_from_slice(&bytes);
                *n += len as usize;
            };
            while !l.is_empty() {
                if let Some(bytes) = l.first_chunk::<8>() {
                    let mask = plain(bytes) & 0x8080808080808080;
                    if mask & 0x8080 == 0x8080 {
                        for &c in bytes { escape(buf, &mut n, c); }
                        l = &l[8..];
                        continue;
                    }
                    buf[n..n+8].copy_from_slice(bytes);
                    if mask == 0 {
                        n += 8;
                        l = &l[8..];
                        continue;
                    }
                    let k = (mask.trailing_zeros() / 8) as usize;
                    n += k;
                    l = &l[k..];
                }
                escape(buf, &mut n, l[0]);
                l = &l[1..];
            }
            buf.truncate(n);
            self.out.put(b"");
        }
    }
}

// A nonprinting byte expands to at most M-^?.
static ESCAPE: [([u8; 4], u8); 256] = {
    let mut table = [([0; 4], 0); 256];
    let mut i = 0;
    while i < 256 {
        let c = i as u8 & 127;
        let (a, b, n) = match c {
            127 => (b'^', b'?', 2),
            0..32 => (b'^', c + 64, 2),
            _ => (c, 0, 1),
        };
        table[i] = if i < 128 { ([a, b, 0, 0], n) } else { ([b'M', b'-', a, b], n + 2) };
        i += 1;
    }
    table
};
