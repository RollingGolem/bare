// cat, head, tail and ls: GNU coreutils' options and output.
#![no_std]
#[macro_use]
extern crate alloc;
pub mod cat;
pub mod head;
pub mod ls;
pub mod tail;

use bare::{cli, prelude::*, quote::{quote, Style}, rt, sys};

/// For a mistake in the options.
fn usage(st: i32) -> ! { let _ = sys::write_all(2, &[b"Try '", cli::name(), b" --help' for more information.\n"].concat()); cli::exit(st) }
fn usage1() -> ! { usage(1) }
fn about() -> i32 { let _ = sys::write_all(1, &[cli::base(cli::name()), concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU coreutils 9.11\n").as_bytes()].concat()); 0 }
/// Opens for reading; standard input for "-".
fn open(f: &[u8]) -> Result<i32, i32> { if f == b"-" { return Ok(0); } let fd = unsafe { sys::open(sys::cstr(f).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) }; if fd < 0 { Err(sys::errno()) } else { Ok(fd) } }
fn close(fd: i32) { if fd > 0 { unsafe { sys::close(fd) }; } }
/// A name in messages: quoted for a shell, as needed.
fn named(f: &[u8]) -> Vec<u8> { let mut o = vec![]; quote(f, Style::ShellEscapeAlways, &mut o); o }
/// The same before a colon: only quoted if it needs to be.
fn prefix(f: &[u8]) -> Vec<u8> { let mut o = vec![]; quote(f, if f.contains(&b':') { Style::ShellEscapeAlways } else { Style::ShellEscape }, &mut o); o }
/// read, again if interrupted; negative is an error.
fn read(fd: i32, b: *mut u8, n: usize) -> isize { loop { let r = unsafe { rt::call(0, fd as usize, b as usize, n, 0, 0, 0) }; if r != -4 { return r; } } }
/// NUM with an optional multiplier: b, kB, K, KiB, MB, M and so on. What is too big counts as the most there is.
fn number(s: &[u8]) -> Option<u64> {
    let k = s.iter().take_while(|c| c.is_ascii_digit()).count();
    let n = s[..k].iter().fold(0u64, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as u64));
    let m = &s[k..];
    if k == 0 && (m.is_empty() || !m[0].is_ascii_alphabetic()) { return None; }
    let n = if k == 0 { 1 } else { n };
    let mul = |b: u64, p: u32| Some((0..p).fold(n, |n, _| n.saturating_mul(b)));
    if m.is_empty() { return Some(n); }
    if m == b"b" { return mul(512, 1); }
    let p = b"KMGTPEZYRQ".iter().position(|c| *c == m[0].to_ascii_uppercase())? as u32 + 1;
    if m[0].is_ascii_lowercase() && !matches!(m[0], b'k' | b'm') { return None; }
    match &m[1..] { b"" | b"iB" => mul(1024, p), b"B" => mul(1000, p), _ => None }
}
/// Room for reading, faulted in only as far as it's used.
struct Buf(Vec<u8>);
impl Buf {
    fn new(n: usize) -> Buf { Buf(Vec::with_capacity(n)) }
    fn fill(&mut self, fd: i32, n: usize) -> Result<&[u8], i32> {
        let r = read(fd, self.0.as_mut_ptr(), n.min(self.0.capacity()));
        if r < 0 { return Err(-r as i32); }
        unsafe { self.0.set_len(r as usize) };
        Ok(&self.0)
    }
}
/// Copies up to n bytes to standard output, by the kernel where that is quicker. What is in a pipe may then change if the
/// file does before it's read, as with GNU's.
fn copy(fd: i32, b: &mut Buf, mut n: u64) -> Result<(), i32> {
    let kind = |fd| sys::do_fstat(fd).map_or((0, 0), |s| (s.mode & sys::S_IFMT, s.size));
    let ((from, size), (to, _)) = (kind(fd), kind(1));
    let file = to == sys::S_IFREG && from == sys::S_IFREG;
    if n > SMALL && (file || to == sys::S_IFIFO && (from == sys::S_IFIFO || from == sys::S_IFREG && size > SMALL as i64)) {
        if !file { unsafe { sys::fcntl(1, 1031, 1 << 20) }; } // F_SETPIPE_SZ
        let mut any = false;
        while n > 0 {
            let want = n.min(1 << 30) as usize;
            let r = unsafe { if file { rt::call(326, fd as usize, 0, 1, 0, want, 0) } else { rt::call(275, fd as usize, 0, 1, 0, want.min(1 << 20), 0) } }; // copy_file_range, splice
            // Nothing at all may also mean that this kind of file can't be copied so.
            if r <= 0 { if r == 0 && any { return Ok(()); } break; }
            any = true;
            n -= r as u64;
        }
    }
    while n > 0 { let t = b.fill(fd, n.min(b.0.capacity() as u64) as usize)?; if t.is_empty() { break; } cli::write(t); n -= t.len() as u64; }
    Ok(())
}
const SMALL: u64 = 64 << 10;
