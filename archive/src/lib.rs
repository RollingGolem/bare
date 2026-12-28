#![no_std]
#[macro_use]
extern crate alloc;

use bare::{cli, crc::Mode, prelude::*, rt, sys, time};
use zip::Input;

mod gzip;
mod output;
mod unzip;

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];

pub fn main(args: Args) -> i32 {
    let tool = cli::base(args[0]);
    match tool {
        b"unzip" | b"zipinfo" => unzip::run(args, tool == b"zipinfo"),
        b"gzip" | b"gunzip" | b"zcat" => gzip::run(args, tool),
        _ => None,
    }.unwrap_or_else(|| cli::original(args))
}

fn word(b: &[u8], i: usize) -> usize { u16::from_le_bytes([b[i], b[i + 1]]) as usize }
fn long(b: &[u8], i: usize) -> u32 { u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) }

struct Fd(i32);
impl Drop for Fd { fn drop(&mut self) { unsafe { sys::close(self.0); } } }
impl Fd {
    fn open(path: &[u8]) -> Option<(Fd, sys::Stat)> {
        Self::regular(path, sys::do_stat(path, true)?)
    }
    fn regular(path: &[u8], s: sys::Stat) -> Option<(Fd, sys::Stat)> {
        if s.mode & sys::S_IFMT != sys::S_IFREG { return None; }
        let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_CLOEXEC | 0o4000, 0) }; // O_NONBLOCK
        if fd < 0 { return None; }
        let file = Fd(fd);
        let st = sys::do_fstat(fd)?;
        if fd < 3 || (s.dev, s.ino) != (st.dev, st.ino) || st.size < 0 { return None; }
        Some((file, st))
    }
    fn at(&self, mut pos: usize, mut buf: &mut [u8]) -> Option<()> {
        while !buf.is_empty() {
            let n = unsafe { read(self.0, pos, buf.as_mut_ptr(), buf.len()) }.ok()?;
            if n == 0 { return None; }
            pos += n;
            buf = &mut buf[n..];
        }
        Some(())
    }
}

// Named inputs use pread. Only a committed stdin operation advances a shared offset.
unsafe fn read(fd: i32, pos: usize, buf: *mut u8, len: usize) -> Result<usize, i32> {
    loop {
        let n = rt::call(if fd == 0 { 0 } else { 17 }, fd as usize, buf as usize, len, pos, 0, 0);
        if n >= 0 { return Ok(n as usize); }
        if -n as i32 != sys::EINTR { return Err(-n as i32); }
    }
}

struct Reader {
    fd: i32, data: Vec<u8>, base: usize, pos: usize, end: usize, error: i32,
}
impl Reader {
    fn new(fd: i32) -> Self {
        Self { fd, data: Vec::with_capacity(128 << 10), base: 0, pos: 0, end: usize::MAX, error: 0 }
    }
    fn seek(&mut self, pos: usize, end: usize) {
        self.pos = pos;
        self.end = end;
        if pos < self.base || pos > self.base + self.data.len() {
            self.base = pos;
            self.data.clear();
        }
    }
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.chunk(0, n)?.len() < n { return None; }
        let i = self.pos - self.base;
        self.pos += n;
        Some(&self.data[i..i + n])
    }
    fn decode(&mut self, deflated: bool, limit: usize, sink: &mut dyn FnMut(&[u8]) -> Option<()>) -> Option<(usize, u32)> {
        let (mode, mut len, mut crc) = (Mode::new(false, true), 0usize, 0);
        let mut send = |s: &[u8]| {
            if s.len() > limit - len { return None; }
            len += s.len();
            crc = mode.crc32b(crc, s);
            sink(s)
        };
        if deflated {
            zip::raw(self, limit, &mut send)?;
        } else {
            let mut used = 0;
            loop {
                let data = self.chunk(used, 1)?;
                if data.is_empty() { break; }
                send(data)?;
                used = data.len();
            }
        }
        Some((len, crc))
    }
}

impl Input for Reader {
    fn truncated(&mut self) { self.error = -1; }
    fn chunk(&mut self, used: usize, want: usize) -> Option<&[u8]> {
        self.pos += used;
        let mut i = self.pos - self.base;
        let left = self.end.checked_sub(self.pos)?;
        if self.data.len() - i < want.min(left) {
            self.data.copy_within(i.., 0);
            self.data.truncate(self.data.len() - i);
            self.base = self.pos;
            i = 0;
            while self.data.len() < want.min(left) {
                let n = self.data.len();
                let room = self.data.capacity() - n;
                let more = unsafe { read(self.fd, self.base + n, self.data.as_mut_ptr().add(n), room) };
                match more {
                    Ok(0) => break,
                    Ok(k) => unsafe { self.data.set_len(n + k); },
                    Err(e) => { self.error = e; return None; }
                }
            }
        }
        Some(&self.data[i..self.data.len().min(i + left)])
    }
}

fn number(out: &mut Vec<u8>, mut n: usize, width: usize) {
    let mut b = [b' '; 20];
    let mut i = b.len();
    loop {
        i -= 1;
        b[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 { break; }
    }
    out.extend_from_slice(&b[i.min(b.len() - width)..]);
}
fn pair(n: usize) -> [u8; 2] { [b'0' + (n / 10) as u8, b'0' + (n % 10) as u8] }
fn month(n: usize) -> &'static [u8] { &b"JanFebMarAprMayJunJulAugSepOctNovDec"[n * 3 - 3..n * 3] }
fn hex(out: &mut Vec<u8>, n: u32) {
    for i in (0..8).rev() { out.push(b"0123456789abcdef"[(n >> (4 * i) & 15) as usize]); }
}
