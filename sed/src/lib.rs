// sed: GNU sed's options, commands and output, on our own library. See ../README.md.
#![no_std]
#[macro_use]
extern crate alloc;
mod parse;
mod run;

use bare::{cli::{self, Long, Options}, locale, prelude::*, sys};

const HELP: &[u8] = b"Usage: sed [OPTION]... SCRIPT [FILE]...
Edits the lines of each FILE as SCRIPT says, and prints them. FILE - is standard input, the default.

  -n, --quiet, --silent    print only what the script prints
  -e, --expression=SCRIPT  -f, --file=FILE   add to the script
  -E, -r, --regexp-extended  extended regular expressions
  -i[SUFFIX], --in-place[=SUFFIX]  change the files; keep the old ones with SUFFIX
  -s, --separate           files are not one long text
  -z, --null-data          lines end in a 0 byte
  -l, --line-length=N      where the l command breaks lines
  -u, --unbuffered         read and write as little at a time as possible
      --follow-symlinks    with -i, change what links point to
      --posix  --sandbox   no extensions; no e, r and w
  -b, --binary             ignored

Commands, after an address like 3, $, /RE/, 2,5 or /RE/,+4 and perhaps a !:
  s/RE/NEW/FLAGS  y/ABC/XYZ/  d D  p P  n N  g G h H x  a i c TEXT  r R w W FILE  = l F z  e [COMMAND]
  { }  b t T LABEL  :LABEL  q Q [STATUS]
";
const LONG: &[Long] = &[Long("binary", b'b' as u32, 0), Long("regexp-extended", b'r' as u32, 0), Long("in-place", b'i' as u32, 2), Long("expression", b'e' as u32, 1), Long("file", b'f' as u32, 1), Long("line-length", b'l' as u32, 1), Long("null-data", b'z' as u32, 0), Long("zero-terminated", b'z' as u32, 0), Long("quiet", b'n' as u32, 0), Long("posix", 300, 0), Long("silent", b'n' as u32, 0), Long("sandbox", 301, 0), Long("separate", b's' as u32, 0), Long("unbuffered", b'u' as u32, 0), Long("follow-symlinks", 302, 0), Long("debug", 303, 0), Long("version", 257, 0), Long("help", 256, 0)];
fn usage() -> ! { let _ = sys::write_all(2, HELP); cli::exit(1) }

#[derive(Default)]
pub struct Opts { quiet: bool, ere: bool, separate: bool, unbuffered: bool, posix: bool, sandbox: bool, follow: bool, eol: u8, wrap: usize, /** Suffix or pattern for a copy. */ in_place: Option<Vec<u8>> }

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut o = Opts { eol: b'\n', wrap: 70, posix: false, ..Default::default() };
    let mut script = parse::Script::new();
    let mut p = Options::new(args, b"efl", b"i", LONG, usage);
    let mut any = false;
    // What a script means can depend on later options.
    let mut parts: Vec<(bool, &'static [u8])> = vec![];
    while let Some((c, a)) = p.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => { cli::write(concat!("sed (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU sed 4.10\n").as_bytes()); return 0; }
            300 => o.posix = true, 301 => o.sandbox = true, 302 => o.follow = true, 303 => {}
            _ => match c as u8 {
                b'n' => o.quiet = true, b'E' | b'r' => o.ere = true, b's' => o.separate = true, b'z' => o.eol = 0, b'u' => o.unbuffered = true, b'b' => {}
                b'i' => { o.in_place = Some(a.unwrap_or(b"").to_vec()); o.separate = true; }
                b'l' => o.wrap = core::str::from_utf8(a.unwrap()).ok().and_then(|s| s.parse().ok()).unwrap_or_else(|| cli::die(1, &[b"invalid line length: ", a.unwrap()])),
                b'e' | b'f' => { any = true; parts.push((c as u8 == b'f', a.unwrap())); }
                _ => p.invalid(c),
            },
        }
    }
    let mut files = p.free;
    if !any { if files.is_empty() { usage() } parts.push((false, files.remove(0))); }
    for (file, t) in parts { if file { script.file(&o, t) } else { script.text(&o, t) } }
    let quiet = script.finish();
    o.quiet |= quiet;
    let _ = locale::cur(0);
    run::Run::new(o, script, files).all()
}
