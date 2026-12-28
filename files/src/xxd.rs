// Vim xxd. Keep option handling separate from opening the output, which can truncate a file.
use crate::*;

mod dump;
mod reverse;

#[derive(Default)]
struct Format {
    plain: bool, include: bool, bits: bool, little: bool, reverse: bool, autoskip: bool,
    decimal: bool, upper: bool, caps: bool, ebcdic: bool, zero: bool, color: bool,
    cols: usize, group: usize, limit: usize, offset: u64, seek: Option<(i64, i32)>, name: Option<&'static [u8]>,
}

const VERSION: &[u8] = b"xxd 2026-06-16 by Juergen Weigert et al.";
#[cold]
fn usage() -> ! {
    let name = cli::base(cli::name());
    let _ = sys::write_all(2, &[b"Usage:
       ".as_slice(), name, b" [options] [infile [outfile]]
    or
       ", name, b" -r [-s [-]offset] [-c cols] [-ps] [infile [outfile]]
Options:
    -a          toggle autoskip: A single '*' replaces nul-lines. Default off.
    -b          binary digit dump (incompatible with -ps). Default hex.
    -C          capitalize variable names in C include file style (-i).
    -c cols     format <cols> octets per line. Default 16 (-i: 12, -ps: 30).
    -E          show characters in EBCDIC. Default ASCII.
    -e          little-endian dump (incompatible with -ps,-i,-r).
    -g bytes    number of octets per group in normal output. Default 2 (-e: 4).
    -h          print this summary.
    -i          output in C include file style.
    -t          append terminating zero to C include output (-i).
    -l len      stop after <len> octets.
    -n name     set the variable name used in C include output (-i).
    -o off      add <off> to the displayed file position.
    -ps         output in postscript plain hexdump style.
    -r          reverse operation: convert (or patch) hexdump into binary.
    -r -s off   revert with <off> added to file positions found in hexdump.
    -d          show offset in decimal instead of hex.
    -s [+][-]seek  start at <seek> bytes abs. (or +: rel.) infile offset.
    -u          use upper case hex letters.
    -R when     colorize the output; <when> can be 'always', 'auto' or 'never'. Default: 'auto'.
    -v          show version: \"", VERSION, b"\".\n"].concat());
    cli::exit(1)
}

// Options accept a C integer prefix and ignore any trailing characters.
fn number(mut s: &[u8], signed: bool) -> u64 {
    while matches!(s.first(), Some(b' ' | 9..=13)) { s = &s[1..]; }
    let neg = s.starts_with(b"-");
    if neg || s.starts_with(b"+") { s = &s[1..]; }
    let base = match s {
        [b'0', b'x' | b'X', ..] => { s = &s[2..]; 16 }
        [b'0', b'b' | b'B', ..] => { s = &s[2..]; 2 }
        [b'0', ..] => 8, _ => 10,
    };
    let mut n = 0u64;
    for &c in s {
        let Some(d) = (c as char).to_digit(base) else { break };
        let Some(v) = n.checked_mul(base as u64).and_then(|v| v.checked_add(d as u64)) else {
            if !signed { return u64::MAX; }
            n = u64::MAX;
            break;
        };
        n = v;
    }
    if signed { n = n.min(i64::MAX as u64 + neg as u64); }
    if neg { n.wrapping_neg() } else { n }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut fmt = Format { limit: usize::MAX, ..Format::default() };
    let (mut cols, mut group, mut color) = (None, -1, None);
    let mut i = 1;
    while let Some(&word) = args.get(i) {
        if !word.starts_with(b"-") || word == b"-" { break; }
        i += 1;
        if word == b"--" { break; }
        let opt = word.strip_prefix(b"--").unwrap_or(&word[1..]);
        // Most options are recognized by their first letter. -cols and -c take the next word, -c8 does not.
        let mut value = |long: &[u8]| {
            if opt.len() > 1 && (long.is_empty() || !opt.starts_with(long)) { return &opt[1..]; }
            i += 1;
            args.get(i - 1).copied().unwrap_or_else(|| usage())
        };
        match opt[0] {
            b'a' => fmt.autoskip = !fmt.autoskip, b'b' => fmt.bits = true, b'C' => fmt.caps = true,
            b'd' => fmt.decimal = true, b'e' => fmt.little = true, b'E' => fmt.ebcdic = true,
            b'i' => fmt.include = true, b'p' => fmt.plain = true, b'r' => fmt.reverse = true,
            b't' => fmt.zero = true, b'u' => fmt.upper = true,
            b'c' => cols = Some(number(value(b"cols"), true) as i32),
            b'g' => group = number(value(b"group"), true) as i32,
            b'l' => fmt.limit = number(value(b"len"), true) as usize,
            b'n' => fmt.name = Some(value(b"name")),
            b'o' => {
                let s = value(b"offset");
                fmt.offset = if opt.len() == 1 || opt.starts_with(b"offset") {
                    if let Some(v) = s.strip_prefix(b"-") { number(v, false).wrapping_neg() }
                    else { number(s.strip_prefix(b"+").unwrap_or(s), false) }
                } else { number(s, false) };
            }
            b's' => {
                let s = value(if opt.starts_with(b"skip") { b"skip" } else { b"seek" });
                let rel = s.starts_with(b"+");
                let s = if rel { &s[1..] } else { s };
                let neg = s.starts_with(b"-");
                let n = number(if neg { &s[1..] } else { s }, true) as i64;
                fmt.seek = Some((if neg { n.wrapping_neg() } else { n }, if rel { 1 } else if neg { 2 } else { 0 }));
                if rel && !neg && n == 0 { fmt.seek = None; }
            }
            b'R' => {
                let when = value(b"");
                color = if when.starts_with(b"always") { Some(true) } else if when.starts_with(b"never") { Some(false) }
                    else if when.starts_with(b"auto") { None } else { usage() };
            }
            b'v' => {
                let _ = sys::write_all(2, concat!("xxd (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with xxd 2026-06-16\n").as_bytes());
                return 0;
            }
            _ => usage(),
        }
    }
    if (fmt.bits || fmt.include) as u8 + fmt.little as u8 + fmt.plain as u8 > 1 {
        die(1, &[b"only one of -b, -e, -u, -p, -i can be used"]);
    }
    let cols = cols.filter(|&c| c != 0 || fmt.plain)
        .unwrap_or(if fmt.bits { 6 } else if fmt.include { 12 } else if fmt.plain { 30 } else { 16 });
    if cols < 0 || cols > 256 && !fmt.plain && !fmt.include { die(1, &[b"invalid number of columns (max. 256)."]); }
    fmt.cols = cols as usize;
    if group < 0 { group = if fmt.little { 4 } else if fmt.bits { 1 } else { 2 }; }
    if group == 0 || group > cols { group = cols; }
    else if fmt.little && !(group as u32).is_power_of_two() { die(1, &[b"number of octets per group must be a power of 2 with -e."]); }
    fmt.group = group as usize;
    let files = &args[i..];
    if files.len() > 2 { usage(); }
    let input = files.first().copied().unwrap_or(b"-");
    let output = files.get(1).copied().unwrap_or(b"-");
    fmt.color = color.unwrap_or_else(|| output == b"-" && rt::getenv(b"NO_COLOR").is_none() && unsafe { sys::isatty(1) } != 0);
    if fmt.name.is_none() && input != b"-" { fmt.name = Some(input); }
    // A patch to the dump itself depends on the original's read-ahead and flush boundaries.
    if fmt.reverse {
        let stat = |name: &[u8], fd| if name == b"-" { sys::do_fstat(fd) } else { sys::do_stat(name, true) };
        if let (Some(a), Some(b)) = (stat(input, 0), stat(output, 1)) {
            if a.mode & sys::S_IFMT == sys::S_IFREG && (a.dev, a.ino) == (b.dev, b.ino) { cli::original(args); }
        }
    }
    let fd = open(input).unwrap_or_else(|e| die(2, &[input, b": ", &sys::strerr(e)]));
    let dest = if output == b"-" { 1 } else {
        let flags = sys::O_WRONLY | sys::O_CREAT | if fmt.reverse { 0 } else { sys::O_TRUNC };
        let f = unsafe { sys::open(sys::cstr(output).as_ptr(), flags, 0o666) };
        if f < 0 { die(3, &[output, b": ", &sys::strerr(sys::errno())]); }
        f
    };
    let mut out = Output { fd: dest, buf: Vec::with_capacity(64 << 10) };
    if fmt.reverse { reverse::run(fd, &fmt, &mut out); }
    else { dump::run(fd, &fmt, &mut out); }
    out.flush();
    if unsafe { sys::close(dest) } < 0 { die(3, &[&sys::strerr(sys::errno())]); }
    close(fd);
    0
}

struct Output { fd: i32, buf: Vec<u8> }
impl Output {
    fn flush(&mut self) {
        if let Err(e) = sys::write_all(self.fd, &self.buf) { die(3, &[&sys::strerr(e)]); }
        self.buf.clear();
    }
    fn check(&mut self) { if self.buf.len() >= 48 << 10 { self.flush(); } }
}
