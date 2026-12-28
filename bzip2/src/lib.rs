//! Streaming bzip2 with bounded block storage.
#![no_std]
#![deny(unsafe_code)]
#[macro_use]
extern crate alloc;
use bare::{crc::Mode, prelude::*, rt, sys};
mod command;
mod decode;
mod encode;
mod sort;

pub use command::main;
pub use decode::decode;
pub use encode::Encoder;
pub const MAGIC: &[u8] = b"BZh";
const BLOCK: &[u8; 6] = b"1AY&SY";
const END: &[u8; 6] = b"\x17rE8P\x90";
const GROUP: usize = 50;
const SYMBOLS: usize = 258;
const BUFFER: usize = 64 << 10;

#[derive(Clone, Copy, PartialEq)]
enum Error { Magic, Trailing, Short, Data, Io(i32), Stop }
use Error::*;
type Result<T> = core::result::Result<T, Error>;

fn note(bytes: &[u8]) { let _ = sys::write_all(2, bytes); }

struct Input { fd: i32, range: Option<(usize, usize)> }
impl Input {
    fn read(&mut self, dst: &mut [u8]) -> Result<usize> {
        let (offset, size) = match self.range {
            None => (None, dst.len()),
            Some((pos, end)) => (Some(pos), dst.len().min(end - pos)),
        };
        if size == 0 { return Ok(0); }
        let n = bare::fs::read_some(self.fd, offset, &mut dst[..size]).map_err(Io)?;
        if let Some((pos, _)) = &mut self.range {
            if n == 0 { return Err(Short); }
            *pos += n;
        }
        Ok(n)
    }
}

#[inline(always)]
fn move_front(list: &mut [u8], i: usize) -> u8 {
    let b = list[i];
    list.copy_within(..i, 1);
    list[0] = b;
    b
}

fn alphabet(masks: [u16; 16]) -> ([u8; 256], usize) {
    let mut letters = [0; 256];
    let mut n = 0;
    for (i, mut mask) in masks.into_iter().enumerate() {
        while mask != 0 {
            let j = mask.leading_zeros() as usize;
            letters[n] = (16 * i + j) as u8;
            n += 1;
            mask ^= 0x8000 >> j;
        }
    }
    (letters, n)
}
