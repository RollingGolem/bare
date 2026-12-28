// GNU nm and size share the same file, archive and ELF readers.
use crate::*;
use elf::{Elf, Section};
mod archive;
pub(crate) mod elf;
mod nm;
mod options;
mod size;

#[derive(Default)]
struct Config {
    size: bool, format: u8, radix: u8, target: &'static [u8],
    common: bool, totals: bool,
    debug: bool, prefix: bool, dynamic: bool, external: bool, sizes: bool, armap: bool,
    quiet: bool, no_weak: bool, no_versions: bool, reverse: bool, sort: u8, only: u8,
    ifunc: &'static [u8], unicode: u8, multiple: bool,
}

// Positional reads leave shared file offsets alone. All offsets inside a member are relative to it.
#[derive(Clone, Copy)]
pub(crate) struct File { pub fd: i32, pub start: usize, pub len: usize }
impl File {
    pub fn part(self, at: usize, len: usize) -> Option<Self> {
        if len > self.len.checked_sub(at)? { return None; }
        Some(Self { fd: self.fd, start: self.start.checked_add(at)?, len })
    }
    pub fn read(self, at: usize, len: usize) -> Option<Vec<u8>> {
        let part = self.part(at, len)?;
        if len > 64 << 20 || part.start.checked_add(len)? > i64::MAX as usize { return None; }
        let mut b = Vec::<u8>::new();
        b.try_reserve_exact(len).ok()?;
        while b.len() < len {
            let at = b.len();
            let n = unsafe { rt::call(17, self.fd as usize, b.as_mut_ptr().add(at) as usize, len - at, part.start + at, 0, 0) };
            if n == -4 { continue; }
            if n <= 0 { return None; }
            unsafe { b.set_len(at + n as usize) };
        }
        Some(b)
    }
}

#[derive(Clone, Copy)]
struct Name<'a> { path: &'a [u8], archive: Option<&'a [u8]> }

// A late unsupported member must be able to hand the whole invocation back to binutils.
const LIMIT: usize = 128 << 20;
#[derive(Default)]
struct Run {
    cfg: Config, out: Vec<u8>, errors: Vec<(usize, Vec<u8>)>, error_bytes: usize,
    status: i32, total: [u64; 3],
}
impl Run {
    fn message(&mut self, m: &[&[u8]]) -> Option<()> {
        let error = cli::message(m);
        self.error_bytes += error.len();
        if self.errors.len() >= 65536 || self.error_bytes > LIMIT { return None; }
        self.errors.push((self.out.len(), error));
        Some(())
    }
    fn failed(&mut self, code: i32) {
        if self.cfg.size { self.status = code; } else { self.status += 1; }
    }
    fn invalid(&mut self, name: Name) -> Option<()> {
        if self.cfg.size || name.archive.is_none() { self.failed(3); }
        self.message(&[name.path, b": file format not recognized"])
    }
    fn file(&mut self, name: Name) -> Option<()> {
        let path = name.path;
        let Some(st) = sys::do_stat(path, true) else {
            if name.archive.is_some() { return None; }
            let e = sys::errno();
            self.failed(1);
            if e == sys::ENOENT { return self.message(&[b"'", path, b"': No such file"]); }
            return self.message(&[b"Warning: could not locate '", path, b"'.  reason: ", &sys::strerr(e)]);
        };
        let kind = st.mode & sys::S_IFMT;
        if kind != sys::S_IFREG || st.size <= 0 {
            if name.archive.is_some() { return None; }
            if kind != sys::S_IFREG {
                self.message(&[b"Warning: '", path, if kind == sys::S_IFDIR { b"' is a directory" } else { b"' is not an ordinary file" }])?;
            }
            self.failed(1);
            return Some(());
        }
        let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC | 0o4000, 0) }; // O_NONBLOCK
        if fd < 0 {
            if name.archive.is_some() { return None; }
            self.failed(1);
            return self.message(&[path, b": ", &sys::strerr(sys::errno())]);
        }
        let result = self.object(File { fd, start: 0, len: st.size as usize }, name);
        unsafe { sys::close(fd) };
        result
    }
    fn object(&mut self, file: File, name: Name) -> Option<()> {
        if self.out.len() > LIMIT { return None; }
        let h = file.read(0, file.len.min(64))?;
        if h.starts_with(b"\x7fELF") { return self.elf(file, name, &h); }
        let thin = h.starts_with(b"!<thin>\n");
        if (thin || h.starts_with(b"!<arch>\n")) && name.archive.is_none() { return self.archive(file, name.path, thin); }
        // Other BFD targets and plugin formats.
        if h.starts_with(b"!<") || h.starts_with(b"MZ") || h.starts_with(b"BC\xc0\xde")
            || h.starts_with(b"\xde\xc0\x17\x0b") || h.starts_with(b"Microsoft C/C++")
            || matches!(h.as_slice(), [0x4c, 1, ..] | [0x64, 0x86, ..] | [0, 0, 255, 255, ..]
                | [b'S', b'0'..=b'9', ..] | [b':' | b'%' | b'@' | b'$', ..]) { return None; }
        self.invalid(name)
    }
    fn finish(mut self) -> i32 {
        if self.cfg.totals && self.cfg.format != b's' { self.summary(self.total, Name { path: b"(TOTALS)", archive: None }); }
        let mut prev = 0;
        for (pos, err) in self.errors {
            let _ = sys::write_all(1, &self.out[prev..pos]);
            let _ = sys::write_all(2, &err);
            prev = pos;
        }
        let _ = sys::write_all(1, &self.out[prev..]);
        self.status
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let (cfg, files) = options::parse(args);
    if cfg.sort == b's' && cfg.only == b'u' {
        cli::say(&[b"Using the --size-sort and --undefined-only options together"]);
        cli::say(&[b"will produce no output, since undefined symbols have no size."]);
        return 0;
    }
    let mut run = Run { cfg, ..Run::default() };
    for path in files { run.file(Name { path, archive: None }).unwrap_or_else(|| cli::original(args)); }
    run.finish()
}

const HEX: &[u8; 16] = b"0123456789abcdef";
pub(crate) fn digits(mut n: u64, radix: u8, buf: &mut [u8; 24]) -> &[u8] {
    if radix == b'd' { return bare::num::digits(n, (&mut buf[4..]).try_into().unwrap()); }
    let shift = if radix == b'x' { 4 } else { 3 };
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = HEX[n as usize & ((1 << shift) - 1)];
        n >>= shift;
        if n == 0 { return &buf[pos..]; }
    }
}

pub(crate) fn pad(out: &mut Vec<u8>, width: usize, used: usize, ch: u8) {
    if width > used { out.resize(out.len() + (width - used), ch); }
}
