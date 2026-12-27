use crate::*;
use bare::cli::{Long, Options};

const HELP: &[u8] = b"Usage: head [OPTION]... [FILE]...
Prints the first 10 lines of each FILE, with a header if there are several. FILE - is standard input, the default.

  -n, --lines=NUM          the first NUM lines; with -NUM, all but the last NUM
  -c, --bytes=NUM          the same in bytes
  -NUM                     -n NUM
  -q, --quiet, --silent    no headers
  -v, --verbose            always headers
  -z, --zero-terminated    lines end in a 0 byte

NUM may end in b (512), kB (1000), K (1024), MB, M, GB, G and so on.
";
const LONG: &[Long] = &[Long("bytes", b'c' as u32, 1), Long("lines", b'n' as u32, 1), Long("quiet", b'q' as u32, 0), Long("silent", b'q' as u32, 0), Long("verbose", b'v' as u32, 0), Long("zero-terminated", b'z' as u32, 0), Long("help", 256, 0), Long("version", 257, 0)];
const SIZE: usize = 64 << 10;

pub fn main(args: &[&'static [u8]]) -> i32 {
    let (mut n, mut bytes, mut but, mut heads, mut eol) = (10u64, false, false, None, b'\n');
    let mut args = args.to_vec();
    // The old way: -NUM and letters.
    if let Some([b'-', r @ ..]) = args.get(1).copied() { if r.first().map_or(false, |c| c.is_ascii_digit()) {
        let k = r.iter().take_while(|c| c.is_ascii_digit()).count();
        let mut unit = vec![];
        for &c in &r[k..] { match c { b'c' => bytes = true, b'b' | b'k' | b'm' => { bytes = true; unit = vec![c]; } b'l' => bytes = false, b'q' => heads = Some(false), b'v' => heads = Some(true), b'z' => eol = 0, _ => { cli::say(&[b"invalid trailing option -- ", &[c]]); usage(1) } } }
        n = number(&[&r[..k], &unit].concat()).unwrap();
        args.remove(1);
    } }
    let mut o = Options::new(&args, b"cn", b"", LONG, usage1);
    while let Some((c, a)) = o.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            0x63 | 0x6e => {
                bytes = c == 0x63;
                let a = a.unwrap();
                let d = match a { [b'-', r @ ..] => { but = true; r } [b'+', r @ ..] => { but = false; r } r => { but = false; r } };
                n = number(d).unwrap_or_else(|| cli::die(1, &[b"invalid number of ", if bytes { b"bytes" } else { b"lines" }, b": ", &cli::quote(d)]));
            }
            0x71 => heads = Some(false), 0x76 => heads = Some(true), 0x7a => eol = 0,
            _ => o.invalid(c),
        }
    }
    let files = if o.free.is_empty() { vec![&b"-"[..]] } else { o.free };
    let heads = heads.unwrap_or(files.len() > 1);
    let (mut st, mut first, mut buf) = (0, true, Buf::new(SIZE));
    for f in files {
        let fd = match open(f) { Ok(fd) => fd, Err(e) => { cli::say(&[b"cannot open ", &named(f), b" for reading: ", &sys::strerr(e)]); st = 1; continue; } };
        if heads { header(f, &mut first); }
        let r = if but { all_but(fd, n, bytes, eol) } else if bytes { first_bytes(fd, n, &mut buf) } else { first_lines(fd, n, eol, &mut buf) };
        if let Err(e) = r { cli::say(&[b"error reading ", &named(if f == b"-" { b"standard input" } else { f }), b": ", &sys::strerr(e)]); st = 1; }
        close(fd);
    }
    st
}
pub(crate) fn header(f: &[u8], first: &mut bool) { cli::write(&[if core::mem::take(first) { &b""[..] } else { b"\n" }, b"==> ", if f == b"-" { b"standard input" } else { f }, b" <==\n"].concat()); }
fn first_bytes(fd: i32, mut n: u64, b: &mut Buf) -> Result<(), i32> {
    while n > 0 { let t = b.fill(fd, n.min(SIZE as u64) as usize)?; if t.is_empty() { break; } cli::write(t); n -= t.len() as u64; }
    Ok(())
}
fn first_lines(fd: i32, mut n: u64, eol: u8, b: &mut Buf) -> Result<(), i32> {
    // Few lines rarely need much, and what isn't read costs nothing.
    let mut size = 8 << 10;
    while n > 0 {
        let t = b.fill(fd, size)?;
        size = SIZE;
        if t.is_empty() { break; }
        let c = rt::count(t, eol) as u64;
        if c < n { n -= c; cli::write(t); continue; }
        let mut i = 0;
        while n > 0 { i += sys::find_byte(&t[i..], eol).unwrap() + 1; n -= 1; }
        // The rest is for whoever reads on from here.
        if i < t.len() { unsafe { sys::lseek(fd, i as i64 - t.len() as i64, 1) }; }
        cli::write(&t[..i]);
    }
    Ok(())
}
/// Everything but the last n: holds back only that much.
fn all_but(fd: i32, n: u64, bytes: bool, eol: u8) -> Result<(), i32> {
    if n == 0 { let mut b = Buf::new(SIZE); return first_bytes(fd, u64::MAX, &mut b); }
    let start = unsafe { sys::lseek(fd, 0, 1) };
    // Of a file, the end is found first.
    if let Some(s) = sys::do_fstat(fd) { if start >= 0 && s.mode & sys::S_IFMT == sys::S_IFREG && s.size > start {
        let end = if bytes { (s.size as u64).saturating_sub(n).max(start as u64) } else { crate::tail::lines_from_end(fd, start as u64, s.size as u64, n, eol)?.unwrap_or(start as u64) };
        unsafe { sys::lseek(fd, start, 0) };
        let mut b = Buf::new(SIZE);
        return first_bytes(fd, end - start as u64, &mut b);
    } }
    let (mut held, mut lines): (Vec<u8>, u64) = (Vec::with_capacity(SIZE), 0);
    loop {
        let old = held.len();
        held.reserve(SIZE);
        let r = read(fd, unsafe { held.as_mut_ptr().add(old) }, SIZE);
        if r < 0 { return Err(-r as i32); }
        unsafe { held.set_len(old + r as usize) };
        // A last line without an end counts too.
        if r == 0 { if !bytes && held.last().map_or(false, |c| *c != eol) { held.push(eol); } else { return Ok(()); } }
        let mut give = 0;
        if bytes { give = held.len().saturating_sub(n.min(usize::MAX as u64) as usize); } else {
            lines += rt::count(&held[old..], eol) as u64;
            while lines > n { give += sys::find_byte(&held[give..], eol).unwrap() + 1; lines -= 1; }
        }
        cli::write(&held[..give]);
        held.drain(..give);
        if r == 0 { return Ok(()); }
    }
}
