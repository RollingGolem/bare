// sed: GNU sed's options, commands and output, on our own library. See ../README.md.
#![no_std]
#![forbid(unsafe_code)]
#[macro_use]
extern crate alloc;
mod debug;
mod edit;
mod parse;
mod run;

use bare::{cli::{self, Long, Options}, sys};

const HELP: &[u8] = b" [OPTION]... {script-only-if-no-other-script} [input-file]...

  -n, --quiet, --silent
                 suppress automatic printing of pattern space
      --debug
                 annotate program execution
  -e script, --expression=script
                 add the script to the commands to be executed
  -f script-file, --file=script-file
                 add the contents of script-file to the commands to be executed
  --follow-symlinks
                 follow symlinks when processing in place
  -i[SUFFIX], --in-place[=SUFFIX]
                 edit files in place (makes backup if SUFFIX supplied)
  -c, --copy
                 use copy instead of rename when shuffling files in -i mode
  -b, --binary
                 does nothing; for compatibility with WIN32/CYGWIN/MSDOS/EMX\x20
                 (open files in binary mode; CR+LF are not processed specially)
  -l N, --line-length=N
                 specify the desired line-wrap length for the 'l' command
  --posix
                 disable all GNU extensions.
  -E, -r, --regexp-extended
                 use extended regular expressions in the script
                 (for portability use POSIX -E).
  -s, --separate
                 consider files as separate rather than as a single,
                 continuous long stream.
      --sandbox
                 operate in sandbox mode (disable e/r/w commands).
  -u, --unbuffered
                 load minimal amounts of data from the input files and flush
                 the output buffers more often
  -z, --null-data
                 separate lines by NUL characters
      --help     display this help and exit
      --version  output version information and exit

If no -e, --expression, -f, or --file option is given, then the first
non-option argument is taken as the sed script to interpret.  All
remaining arguments are names of input files; if no input files are
specified, then the standard input is read.

GNU sed home page: <https://www.gnu.org/software/sed/>.
General help using GNU software: <https://www.gnu.org/gethelp/>.
";
const LONG: &[Long] = &[
    Long("binary", b'b' as u32, 0), Long("regexp-extended", b'r' as u32, 0), Long("debug", 303, 0),
    Long("expression", b'e' as u32, 1), Long("file", b'f' as u32, 1), Long("in-place", b'i' as u32, 2),
    Long("line-length", b'l' as u32, 1), Long("copy", b'c' as u32, 0), Long("null-data", b'z' as u32, 0),
    Long("zero-terminated", b'z' as u32, 0), Long("quiet", b'n' as u32, 0), Long("posix", 300, 0),
    Long("silent", b'n' as u32, 0), Long("sandbox", 301, 0), Long("separate", b's' as u32, 0),
    Long("unbuffered", b'u' as u32, 0), Long("version", 257, 0), Long("help", 256, 0), Long("follow-symlinks", 302, 0),
];

#[cold]
fn stdout(t: &[u8]) {
    if let Err(e) = sys::write_all(1, t) { cli::die(4, &[b"couldn't flush stdout: ", &sys::strerr(e)]) }
}
#[cold]
fn help(status: i32) -> ! {
    let mut t = [b"Usage: ".as_slice(), cli::name(), HELP].concat();
    if status == 0 { t.extend(b"E-mail bug reports to: <bug-sed@gnu.org>.\n"); stdout(&t); }
    else { let _ = sys::write_all(2, &t); }
    cli::exit(status)
}
fn usage() -> ! { help(1) }

#[derive(Default)]
pub struct Opts {
    quiet: bool, ere: bool, separate: bool, unbuffered: bool, posix: bool, sandbox: bool,
    follow: bool, copy: bool, debug: bool, eol: u8, wrap: usize, in_place: Option<&'static [u8]>,
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut o = Opts { eol: b'\n', wrap: 70, ..Default::default() };
    let mut script = parse::Script::new();
    let mut p = Options::new(args, b"eflV", b"i", LONG, usage);
    let mut positional = true;
    while let Some((c, a)) = p.next() {
        match c {
            256 => help(0),
            257 => { stdout(concat!("sed (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU sed 4.10\n").as_bytes()); return 0; }
            300 => o.posix = true, 301 => { o.sandbox = true; script.sandbox(); } 302 => o.follow = true, 303 => o.debug = true,
            _ => match c as u8 {
                b'n' => o.quiet = true, b'E' | b'r' => o.ere = true, b's' => o.separate = true, b'z' => o.eol = 0, b'u' => o.unbuffered = true, b'b' => {}
                b'i' => { o.in_place = Some(a.unwrap_or(b"")); o.separate = true; }
                b'c' => o.copy = true,
                b'l' => {
                    let v = a.unwrap().trim_ascii_start();
                    o.wrap = v.strip_prefix(b"+").unwrap_or(v).iter().take_while(|c| c.is_ascii_digit())
                        .fold(0usize, |n, &c| n.saturating_mul(10).saturating_add((c - b'0') as usize));
                }
                b'e' => { positional = false; script.text(&o, a.unwrap()); }
                b'f' => { positional = false; script.file(&o, a.unwrap()); }
                b'V' => usage(),
                _ => p.invalid(c),
            },
        }
    }
    let mut files = p.free;
    if o.copy && o.in_place.is_none() {
        let _ = sys::write_all(2, b"Error: -c used without -i.\n");
        help(4)
    }
    if positional { if files.is_empty() { usage() } script.text(&o, files.remove(0)); }
    o.quiet |= script.finish();
    run::Run::new(o, script, files).all()
}
