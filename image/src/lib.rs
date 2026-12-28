//! Single-frame PNG workflows on Fedora ImageMagick 7.1.2-38 Q16-HDRI.
#![no_std]
#[macro_use]
extern crate alloc;

use bare::{cli, crc, fs, prelude::*, rt, sys};
mod png;
pub use png::Png;
mod identify;
mod transform;
mod encode;
mod resize;
mod montage;
mod jpeg;

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];
type Pixel = [u16; 4];
const WHITE: Pixel = [65535; 4];
const MAX_PIXELS: usize = 16 << 20;

fn filename(path: &[u8]) -> bool {
    !path.is_empty() && path.len() <= 900 && !matches!(path[0], b'-' | b'+' | b' ') &&
        cli::base(path).iter().rposition(|&c| c == b'.').is_some_and(|i| i > 0) &&
        path.iter().all(|c| c.is_ascii_alphanumeric() || b"_./- ".contains(c))
}

fn limits(resource: i32, min: u64) -> bool {
    let mut lim = [0; 2];
    unsafe { sys::getrlimit(resource, &mut lim) == 0 && lim[0] >= min }
}

fn open_policy(mut s: &[u8]) -> Option<()> {
    while let Some(i) = rt::memchr(s, b'<') {
        s = &s[i+1..];
        if let Some(rest) = s.strip_prefix(b"!--") {
            s = &rest[rt::memmem(rest,b"-->")?+3..];
        } else if !s.starts_with(b"?xml ") && !s.starts_with(b"!DOCTYPE ") && !s.starts_with(b"!ELEMENT ") &&
            !s.starts_with(b"!ATTLIST ") && !s.starts_with(b"policymap>") && !s.starts_with(b"/policymap>") &&
            !s.starts_with(b"policy domain=\"Undefined\" rights=\"none\"/>") { return None; }
    }
    Some(())
}

// Only the stock open policy, before even looking at image files.
fn stock(crc: crc::Mode) -> Option<()> {
    if fs::privileged() || !limits(3, 1 << 20) || !limits(7, 32) || !limits(9, 512 << 20) || !limits(2, 512 << 20) ||
        (0..=2).any(|i| unsafe { sys::fcntl(i, sys::F_GETFD, 0) < 0 }) { return None; }
    unsafe {
        let mut p = rt::ENVP;
        while !(*p).is_null() {
            let var = core::slice::from_raw_parts(*p, sys::strlen(*p));
            if var.starts_with(b"MAGICK") || var.starts_with(b"LD_") || var.starts_with(b"SOURCE_DATE_EPOCH=") { return None; }
            p = p.add(1);
        }
    }
    rt::getenv(b"HOME")?;
    for (var, suffix) in [(b"HOME".as_slice(), b"/.config/ImageMagick".as_slice()), (b"XDG_CONFIG_HOME", b"/ImageMagick")] {
        if let Some(home) = rt::getenv(var) {
            if !home.starts_with(b"/") || home.len() > 900 || !matches!(sys::stat_at(fs::CWD, &[home, suffix, b"\0"].concat(), false), Err(sys::ENOENT)) { return None; }
        }
    }
    let config = b"/usr/lib64/ImageMagick-7.1.2/config-Q16HDRI".as_slice();
    let mut buf = [0;10501];
    for (name, len, check) in [
        (b"/policy.xml".as_slice(), 8876, 0x76cf65cb), (b"/log.xml", 1622, 0x17dd4ed5),
        (b"/colors.xml", 1383, 0xcc19986e), (b"/configure.xml", 10501, 0x512b685a),
    ] {
        let dir = if name == b"/configure.xml" { config } else {
            for dir in [b"/usr/share/ImageMagick-7".as_slice(), config, b"/usr/share/doc/ImageMagick-7"] {
                if !matches!(sys::stat_at(fs::CWD, &[dir, name, b"\0"].concat(), false), Err(sys::ENOENT)) { return None; }
            }
            b"/etc/ImageMagick-7"
        };
        let path = &[dir,name].concat();
        let (file, st) = fs::checked_regular(path, &sys::do_stat(path, false)?).ok()?;
        if st.uid != 0 || st.mode & 0o022 != 0 || st.size != len as i64 { return None; }
        fs::pread(file.0, 0, &mut buf[..len]).ok()?;
        if crc.crc32b(0, &buf[..len]) != check { return None; }
        if name == b"/policy.xml" { open_policy(&buf[..len])?; }
    }
    Some(())
}

fn dispatch(args: Args) -> Option<i32> {
    let (mut name, mut words) = (cli::base(args[0]), &args[1..]);
    if name == b"magick" && matches!(words.first().copied(), Some(b"identify" | b"montage" | b"convert")) {
        (name, words) = (words[0], &words[1..]);
    }
    if words.is_empty() || words.len() > 128 { return None; }
    let crc = crc::Mode::new(false, true);
    stock(crc)?;
    let data = match name {
        b"identify" => identify::run(words,name,crc)?,
        b"magick" | b"convert" if words.last()? == b"info:" => identify::run(&words[..words.len()-1],name,crc)?,
        b"magick" | b"convert" | b"montage" => { transform::run(words,name == b"montage",crc)?; Vec::new() }
        _ => return None,
    };
    if name == b"convert" {
        let _ = sys::write_all(2, b"WARNING: The convert command is deprecated in IMv7, use \"magick\" instead of \"convert\" or \"magick convert\"\n");
    }
    let _ = sys::write_all(1,&data);
    Some(0)
}

pub fn main(args: Args) -> i32 { dispatch(args).unwrap_or_else(|| cli::original(args)) }
