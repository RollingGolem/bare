// File, text and system tools. The dispatcher checks the locale before entering a tool.
#![no_std]
#[macro_use]
extern crate alloc;
mod login;
pub mod cat;
pub mod checksum;
pub mod column;
pub mod comm;
pub mod cpio;
pub mod cut;
pub mod date;
pub mod df;
pub mod dircolors;
pub mod du;
pub mod exec;
pub mod expand;
pub mod file;
pub mod head;
pub mod identity;
pub mod join;
pub mod journal;
pub mod lines;
pub mod ls;
pub mod lscpu;
pub mod lsof;
pub mod mode;
pub mod mounts;
pub mod names;
pub mod nvidia;
pub mod objdump;
pub mod objects;
pub mod pager;
pub mod paste;
pub mod patch;
pub mod paths;
pub mod procs;
pub mod psmisc;
pub mod readelf;
pub mod rsync;
pub mod sessions;
pub mod sleep;
pub mod sockets;
pub mod sort;
pub mod stat;
pub mod streams;
pub mod strings;
pub mod tail;
pub mod terminal;
pub mod touch;
pub mod tr;
pub mod transfer;
pub mod tree;
pub mod unexpand;
pub mod uniq;
pub mod util;
pub mod values;
pub mod wc;
pub mod which;
pub mod xxd;

use bare::{cli, prelude::*, quote::{quote, Style}, rt, sys};

use cli::quote as quoted;

fn directory(path: &[u8]) -> Option<Vec<u8>> { bare::fs::entries(path, true).ok() }

fn category(k: &[u8]) -> &'static [u8] {
    [b"LC_ALL".as_slice(), k, b"LANG"].iter().find_map(|n| rt::getenv(n).filter(|s| !s.is_empty())).unwrap_or(b"C")
}
/// GNU options that take a word allow unambiguous prefixes, including prefixes shared by synonyms.
fn choice(opt: &[u8], value: &[u8], groups: &[&[&[u8]]]) -> usize {
    let mut first = None;
    let mut ambiguous = false;
    for (i, g) in groups.iter().enumerate() {
        if g.contains(&value) { return i; }
        if g.iter().any(|s| s.starts_with(value)) { ambiguous |= first.replace(i).is_some(); }
    }
    if let Some(i) = first.filter(|_| !ambiguous) { return i; }
    say(&[if first.is_some() { b"ambiguous" } else { b"invalid" }, b" argument ", &quoted(value), b" for ", &quoted(opt)]);
    let mut m = b"Valid arguments are:\n".to_vec();
    for g in groups {
        for (i, s) in g.iter().enumerate() { m.extend(if i == 0 { &b"  - "[..] } else { b", " }); m.extend(quoted(s)); }
        m.push(b'\n');
    }
    let _ = sys::write_all(2, &m);
    usage1()
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Backup { #[default] Off, Simple, Existing, Numbered }
impl Backup {
    fn parse(arg: Option<&[u8]>) -> Self {
        let explicit = arg.filter(|v| !v.is_empty());
        let Some(v) = explicit.or_else(|| rt::getenv(b"VERSION_CONTROL").filter(|s| !s.is_empty())) else { return Self::Existing };
        let key = if explicit.is_some() { &b"backup type"[..] } else { b"$VERSION_CONTROL" };
        [Self::Off, Self::Simple, Self::Existing, Self::Numbered][choice(key, v,
            &[&[b"none", b"off"], &[b"simple", b"never"], &[b"existing", b"nil"], &[b"numbered", b"t"]])]
    }
}
/// GNU ignores leading zeros. Increment digits in place, even past u64::MAX.
fn next_backup(digits: &mut Vec<u8>) {
    for d in digits.iter_mut().rev() {
        if *d != b'9' { *d += 1; return; }
        *d = b'0';
    }
    digits.insert(0, b'1');
}

/// Messages name the program without its folder, but not those about options.
fn say(m: &[&[u8]]) { let _ = sys::write_all(2, &[cli::base(cli::name()), b": ", &m.concat(), b"\n"].concat()); }
fn die(st: i32, m: &[&[u8]]) -> ! { say(m); cli::exit(st) }
/// For a mistake in the options.
fn usage(st: i32) -> ! { let _ = sys::write_all(2, &[b"Try '", cli::name(), b" --help' for more information.\n"].concat()); cli::exit(st) }
fn usage1() -> ! { usage(1) }
fn info(text: &[u8], help: bool) {
    if let Err(e) = sys::write_all(1, text) {
        let n = cli::base(cli::name());
        // These tools can detect a buffered write failure only when closing stdout.
        let deferred = n.ends_with(b"sum") || n == b"wc" || n == b"sort" && help;
        cli::write_error(if deferred && e != 9 { 0 } else { e });
    }
}
fn about() -> i32 { info(&[cli::base(cli::name()), concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU coreutils 9.11\n").as_bytes()].concat(), false); 0 }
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
fn copy(fd: i32, b: &mut Buf, n: u64) -> Result<(), i32> { copy_bytes(fd, b, n, true) }
fn copy_bytes(fd: i32, b: &mut Buf, mut n: u64, check_writes: bool) -> Result<(), i32> {
    let kind = |fd| sys::do_fstat(fd).map_or((0, 0), |s| (s.mode & sys::S_IFMT, s.size));
    let ((from, size), (to, _)) = (kind(fd), kind(1));
    let file = to == sys::S_IFREG && from == sys::S_IFREG;
    if n > SMALL && (file || check_writes && to == sys::S_IFIFO && (from == sys::S_IFIFO || from == sys::S_IFREG && size > SMALL as i64)) {
        // A file's pages are gathered in a pipe of our own, because the reader has to wait while they go straight into its.
        let mut own = [-1i32; 2];
        if !file { unsafe { sys::fcntl(1, 1031, ROOM as i32); if from == sys::S_IFREG && sys::pipe2(own.as_mut_ptr(), sys::O_CLOEXEC) == 0 { sys::fcntl(own[1], 1031, ROOM as i32); } } } // F_SETPIPE_SZ
        let splice = |a: i32, b: i32, n: usize| unsafe { rt::call(275, a as usize, 0, b as usize, 0, n, 0) };
        let mut any = false;
        let mut end = false;
        while n > 0 {
            let r = if file { unsafe { rt::call(326, fd as usize, 0, 1, 0, n.min(1 << 30) as usize, 0) } } else { splice(fd, if own[1] >= 0 { own[1] } else { 1 }, n.min(ROOM) as usize) }; // copy_file_range
            // Nothing at all may also mean that this kind of file can't be copied so.
            if r <= 0 { end = r == 0 && any; break; }
            let mut left = if own[1] >= 0 { r } else { 0 };
            while left > 0 { let k = splice(own[0], 1, left as usize); if k <= 0 { die(1, &[b"write error: ", &sys::strerr(-k as i32)]); } left -= k; }
            any = true;
            n -= r as u64;
        }
        close(own[0]);
        close(own[1]);
        if end { return Ok(()); }
    }
    while n > 0 {
        let t = b.fill(fd, n.min(b.0.capacity() as u64) as usize)?;
        if t.is_empty() { break; }
        if check_writes { cli::write(t); } else { let _ = sys::write_all(1, t); }
        n -= t.len() as u64;
    }
    Ok(())
}
const SMALL: u64 = 64 << 10;
const ROOM: u64 = 512 << 10;
