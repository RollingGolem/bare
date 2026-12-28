//! Streaming bzip2. A block fits in one 32-bit word per transformed byte.
#![no_std]
#[macro_use]
extern crate alloc;
use bare::{crc::Mode, prelude::*, rt, sys};
mod command;
mod decode;

pub use command::main;
pub use decode::decode;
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
        let (call, pos, size) = match self.range {
            None => (0, 0, dst.len()),
            Some((pos, end)) => (17, pos, dst.len().min(end - pos)),
        };
        if size == 0 { return Ok(0); }
        loop {
            let n = unsafe { rt::call(call, self.fd as usize, dst.as_mut_ptr() as usize, size, pos, 0, 0) };
            if n == -(sys::EINTR as isize) { continue; }
            if n < 0 { return Err(Io(-n as i32)); }
            if let Some((pos, _)) = &mut self.range { *pos += n as usize; }
            return Ok(n as usize);
        }
    }
}
