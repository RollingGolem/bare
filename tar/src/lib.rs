// GNU tar. Only a complete, read-only inspection can enter the native writer or extractor.
#![no_std]
#[macro_use]
extern crate alloc;
use bare::{cli, prelude::*, rt, sys::{self, Stat, S_IFDIR as DIR, S_IFREG as REG}};

mod args;
mod create;
mod extract;
mod fs;
mod gzip;
mod header;
mod read;
mod zstd;
use args::*;
use fs::*;
use header::*;

type Arg = &'static [u8];
const BLOCK: usize = 512;
const BUFFER: usize = 128 << 10;
const MAX_FRAME: usize = 1 << 30;
const CACHE: usize = 8 << 20;
const MAX_PLAN: usize = 32 << 20;
const VERSION: &[u8] = b"tar (GNU tar) 1.35\nCopyright (C) 2023 Free Software Foundation, Inc.\nLicense GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\nThis is free software: you are free to change and redistribute it.\nThere is NO WARRANTY, to the extent permitted by law.\n\nWritten by John Gilmore and Jay Fenlason.\n";
const DEFAULTS: &[u8] = b"--format=gnu -f- -b20 --quoting-style=escape --rmt-command=/etc/rmt --rsh-command=/usr/bin/ssh\n";

pub fn main(args: &[&'static [u8]]) -> i32 {
    if rt::getenv(b"TAR_OPTIONS").is_some() || rt::getenv(b"POSIXLY_CORRECT").is_some()
        || (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) < 0 }) { cli::original(args); }
    if let [_, info] = args {
        let text = match *info { b"--version" => VERSION, b"--show-defaults" => DEFAULTS, _ => b"" };
        if !text.is_empty() {
            if let Err(e) = sys::write_all(1, text) {
                cli::say(&[b"stdout: write error: ", &sys::strerr(e)]);
                return 2;
            }
            return 0;
        }
    }
    let Some(mut f) = parse(args) else { cli::original(args) };
    if f.op != b't' && !f.stdout && privileged() { cli::original(args); }
    if f.utc { bare::time::set_tz(Some(b"UTC0".to_vec())); }
    let result = if f.op == b'c' { create::run(&mut f) } else { read::run(&mut f) };
    result.unwrap_or_else(|| cli::original(args))
}

fn failure() -> i32 {
    cli::say(&[b"Exiting with failure status due to previous errors"]);
    2
}
fn error(f: &Flags, name: &[u8], why: &[u8], e: i32) {
    let mut quoted = Vec::new();
    quote_name(f, name, &mut quoted);
    cli::say(&[&quoted, b": ", why, b": ", &sys::strerr(e)]);
}
fn fatal(f: &Flags, why: &[u8], e: i32) -> i32 {
    error(f, f.archive, why, e);
    cli::say(&[b"Error is not recoverable: exiting now"]);
    2
}
fn trim(mut p: &[u8]) -> &[u8] {
    while p.len() > 1 && p.ends_with(b"/") { p = &p[..p.len() - 1]; }
    p
}
fn padded(size: usize) -> usize { size.next_multiple_of(BLOCK) }
