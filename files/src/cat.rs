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
    let (out, mut buf, mut st) = (sys::do_fstat(1), Buf::new(SIZE), 0);
    let mut f = Format { s, out: Out::new(), line: 0, start: true, blank: 0, cr: false };
    for name in files {
        let mut fail = |f: &mut Format, m: &[&[u8]]| { f.out.flush(); cli::say(m); st = 1; };
        let fd = match open(name) { Ok(fd) => fd, Err(e) => { fail(&mut f, &[&prefix(name), b": ", &sys::strerr(e)]); continue; } };
        let i = sys::do_fstat(fd);
        // Copying a file to its own end would never stop.
        if let (Some(i), Some(o)) = (i, out) {
            if i.mode & sys::S_IFMT == sys::S_IFREG && (i.dev, i.ino) == (o.dev, o.ino) {
                let at = unsafe { sys::lseek(fd, 0, 1) };
                let to = unsafe { if sys::fcntl(1, 3, 0) & sys::O_APPEND != 0 { sys::lseek(1, 0, 2) } else { sys::lseek(1, 0, 1) } };
                if at < to { fail(&mut f, &[&prefix(name), b": input file is output file"]); close(fd); continue; }
            }
        }
        let r = if plain { copy(fd, &mut buf, i, out) } else { loop { match buf.fill(fd, SIZE) { Ok([]) => break Ok(()), Ok(b) => { f.text(b); f.wait(fd); } Err(e) => break Err(e) } } };
        if let Err(e) = r { fail(&mut f, &[&prefix(name), b": ", &sys::strerr(e)]); }
        close(fd);
    }
    if f.cr { f.out.put(b"\r"); }
    f.out.flush();
    st
}
/// Lets the kernel copy where it can without the data being seen to change later, as page sharing would.
fn copy(fd: i32, b: &mut Buf, i: Option<sys::Stat>, o: Option<sys::Stat>) -> Result<(), i32> {
    let kind = |s: Option<sys::Stat>| s.map_or(0, |s| s.mode & sys::S_IFMT);
    let (from, to) = (kind(i), kind(o));
    if to == sys::S_IFREG && from == sys::S_IFREG || from == sys::S_IFIFO && to == sys::S_IFIFO {
        let mut any = false;
        loop {
            // copy_file_range, or splice from pipe to pipe
            let r = unsafe { if to == sys::S_IFREG { rt::call(326, fd as usize, 0, 1, 0, 1 << 30, 0) } else { rt::call(275, fd as usize, 0, 1, 0, 1 << 20, 0) } };
            // Nothing at all may also mean that this kind of file can't be copied so.
            if r <= 0 { if r == 0 && any { return Ok(()); } break; }
            any = true;
        }
    }
    loop { let t = b.fill(fd, SIZE)?; if t.is_empty() { return Ok(()); } cli::write(t); }
}
struct Format { s: Show, out: Out, line: u64, start: bool, blank: u32, /** A \r is waiting to see whether \n follows. */ cr: bool }
impl Format {
    /// Text must not wait here while more input is awaited.
    fn wait(&mut self, fd: i32) { let mut p = sys::Pollfd { fd, events: 1, revents: 0 }; if unsafe { sys::poll(&mut p, 1, 0) } == 0 { self.out.flush(); } }
    fn text(&mut self, mut t: &[u8]) {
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
    fn plain(&mut self, l: &[u8]) {
        if !self.s.all && !self.s.tabs { return self.out.put(l); }
        let mut from = 0;
        for (i, &c) in l.iter().enumerate() {
            if c == b'\t' && !self.s.tabs || c != b'\t' && (!self.s.all || (32..127).contains(&c)) { continue; }
            self.out.put(&l[from..i]);
            from = i + 1;
            let (c, high) = if c >= 128 { (c - 128, true) } else { (c, false) };
            if high { self.out.put(b"M-"); }
            match c { 127 => self.out.put(b"^?"), 0..=31 => self.out.put(&[b'^', c + 64]), _ => self.out.put(&[c]) }
        }
        self.out.put(&l[from..]);
    }
}
