// GNU diffutils' four comparisons.
#![no_std]
#[macro_use]
extern crate alloc;

use bare::{cli::{self, Long, Options}, locale, prelude::*, quote::{quote, Style}, rt, sys};

mod cmp;
mod engine;
mod widths;
mod options;
mod compare;
mod dirs;
mod output;
mod side;
mod format;
mod three;
use engine::{Change, Lines, Rules};
use options::{Diff, Layout};

type Arg = &'static [u8];
type Bytes = Vec<u8>;

pub fn main(args: &[&'static [u8]]) -> i32 {
    match cli::base(args[0]) {
        b"cmp" => cmp::main(args),
        b"diff" => options::diff(args),
        b"sdiff" => options::sdiff(args),
        b"diff3" => three::main(args),
        _ => cli::original(args),
    }
}

fn about() -> i32 {
    write(&[cli::base(cli::name()), concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU diffutils 3.12\n").as_bytes()].concat());
    0
}
fn usage() -> ! { cli::die(2, &[b"Try '", cli::name(), b" --help' for more information."]) }
fn bad(m: &[&[u8]]) -> ! { cli::say(m); usage() }
fn quoted(s: &[u8], style: Style) -> Bytes { let mut q = vec![]; quote(s, style, &mut q); q }
fn q(s: &[u8]) -> Bytes { quoted(s, Style::Locale) }
fn shell(s: &[u8]) -> Bytes { quoted(s, Style::ShellEscape) }
fn trim(s: &[u8]) -> &[u8] {
    &s[..s.iter().rposition(|&c| !c.is_ascii_whitespace() && c != 11).map_or(0, |i| i + 1)]
}
fn operands(args: &[Arg], free: &[Arg], min: usize, max: usize) {
    if free.len() < min { bad(&[b"missing operand after ", &q(free.last().unwrap_or(args.last().unwrap()))]); }
    if free.len() > max { bad(&[b"extra operand ", &q(free[max])]); }
}
fn error(name: &[u8], e: i32) -> i32 { cli::say(&[&shell(name), b": ", &sys::strerr(e)]); 2 }

fn write(s: &[u8]) {
    if let Err(e) = sys::write_all(1, s) { cli::die(2, &[b"standard output: ", &sys::strerr(e)]) }
}
const BLOCK: usize = 128 << 10;
#[derive(Default)]
struct Out(Bytes);
impl Out {
    fn put(&mut self, s: &[u8]) {
        if s.len() >= BLOCK { self.flush(); write(s); }
        else { self.0.extend_from_slice(s); if self.0.len() >= BLOCK { self.flush(); } }
    }
    fn flush(&mut self) { if !self.0.is_empty() { write(&self.0); self.0.clear(); } }
    fn num(&mut self, mut n: usize, width: usize) {
        let mut b = [b' '; 20];
        let mut i = b.len();
        loop { i -= 1; b[i] = b'0' + (n % 10) as u8; n /= 10; if n == 0 { break; } }
        self.put(&b[i.min(b.len() - width)..]);
    }
}

// A borrowed standard input, an open file, or an absent file under -N.
struct Input(i32);
impl Input {
    fn open(name: &[u8]) -> Result<Self, i32> {
        if name == b"-" { return Ok(Input(0)); }
        let fd = unsafe { sys::open(sys::cstr(name).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) };
        if fd < 0 { Err(sys::errno()) } else { Ok(Input(fd)) }
    }
    /// Append up to n bytes, stopping only at EOF.
    fn read(&self, v: &mut Bytes, n: usize) -> Result<(), i32> {
        if self.0 < 0 { return Ok(()); }
        let end = v.len() + n;
        v.reserve(n);
        while v.len() < end {
            let k = unsafe { sys::read(self.0, v.as_mut_ptr().add(v.len()), end - v.len()) };
            if k == 0 { break; }
            if k < 0 { if sys::errno() == sys::EINTR { continue; } return Err(sys::errno()); }
            unsafe { v.set_len(v.len() + k as usize) };
        }
        Ok(())
    }
}
impl Drop for Input { fn drop(&mut self) { if self.0 > 0 { unsafe { sys::close(self.0); } } } }

fn prefix(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let mut i = if n >= 64 && rt::has(1) { unsafe { common(a.as_ptr(), b.as_ptr(), n) } } else { 0 };
    while i < n && a[i] == b[i] { i += 1; }
    i
}
#[target_feature(enable = "avx2")]
unsafe fn common(a: *const u8, b: *const u8, n: usize) -> usize {
    use core::arch::x86_64::*;
    let mut i = 0;
    while i + 32 <= n {
        let eq = _mm256_cmpeq_epi8(_mm256_loadu_si256(a.add(i).cast()), _mm256_loadu_si256(b.add(i).cast()));
        let d = !_mm256_movemask_epi8(eq) as u32;
        if d != 0 { return i + d.trailing_zeros() as usize; }
        i += 32;
    }
    i
}
