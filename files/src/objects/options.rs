use super::*;
use cli::{Long, Options};

const SIZE: &[Long] = &[
    Long("common", 256, 0), Long("format", 257, 1), Long("radix", 259, 1), Long("target", 260, 1),
    Long("totals", 116, 0), Long("version", 86, 0), Long("help", 258, 0),
];
const NM: &[Long] = &[
    Long("debug-syms", 97, 0), Long("demangle", 67, 2), Long("dynamic", 68, 0),
    Long("extern-only", 103, 0), Long("format", 102, 1), Long("help", 104, 0),
    Long("ifunc-chars", 256, 1), Long("just-symbols", 106, 0), Long("line-numbers", 108, 0),
    Long("no-cplus", 257, 0), Long("no-demangle", 257, 0), Long("no-recurse-limit", 258, 0),
    Long("no-recursion-limit", 258, 0), Long("no-sort", 112, 0), Long("numeric-sort", 110, 0),
    Long("plugin", 259, 1), Long("portability", 80, 0), Long("print-armap", 115, 0),
    Long("print-file-name", 65, 0), Long("print-size", 83, 0), Long("quiet", 261, 0),
    Long("radix", 116, 1), Long("recurse-limit", 262, 0), Long("recursion-limit", 262, 0),
    Long("reverse-sort", 114, 0), Long("size-sort", 263, 0), Long("special-syms", 264, 0),
    Long("synthetic", 265, 0), Long("target", 260, 1), Long("defined-only", 85, 0),
    Long("undefined-only", 117, 0), Long("unicode", 266, 1), Long("version", 86, 0),
    Long("no-weak", 87, 0), Long("with-symbol-versions", 267, 0), Long("without-symbol-versions", 268, 0),
];

fn is_size() -> bool { cli::base(cli::name()) == b"size" }
fn invalid() -> ! { help(2) }

pub(super) fn parse(args: &[&'static [u8]]) -> (Config, Vec<&'static [u8]>) {
    if args[1..].iter().any(|a| a.strip_prefix(b"@").is_some_and(|p| sys::do_stat(p, true).is_some())) { cli::original(args); }
    let size = is_size();
    let mut cfg = Config { size, format: b'b', radix: if size { b'd' } else { b'x' },
        target: rt::getenv(b"GNUTARGET").unwrap_or(b"default"), ..Config::default() };
    let mut opts = if size { Options::new(args, b"", b"", SIZE, invalid) }
        else { Options::new(args, b"ftX", b"", NM, invalid) };
    let (mut version, mut show_help, mut demangle) = (false, false, false);
    while let Some((code, value)) = opts.next() {
        let arg = value.unwrap_or_default();
        let first = arg.first().copied().unwrap_or(0);
        if code == 260 { cfg.target = arg; continue; }
        if code == 86 || size && code == 118 { version = true; continue; }
        if size {
            match code {
                256 => cfg.common = true,
                257 => cfg.format = match first.to_ascii_lowercase() {
                    c @ (b's' | b'b' | b'g') => c,
                    _ => { cli::say(&[b"invalid argument to --format: ", arg]); invalid() }
                },
                258 => show_help = true,
                259 => {
                    let mut s = arg;
                    while matches!(s.first(), Some(b' ' | 9..=13)) { s = &s[1..]; }
                    let n = s.strip_prefix(b"+").unwrap_or(s).iter().take_while(|c| c.is_ascii_digit())
                        .fold(0u32, |n, &c| n.wrapping_mul(10).wrapping_add((c - b'0') as u32));
                    cfg.radix = match n {
                        8 => b'o', 10 => b'd', 16 => b'x',
                        _ => { cli::say(&[b"Invalid radix: ", arg, b"\n"]); invalid() }
                    };
                }
                _ => match code as u8 {
                    b'A' => cfg.format = b's', b'B' => cfg.format = b'b', b'G' => cfg.format = b'g',
                    b'o' | b'd' | b'x' => cfg.radix = code as u8,
                    b't' => cfg.totals = true, b'f' => (), b'h' | b'H' => invalid(), _ => opts.invalid(code),
                }
            }
        } else {
            match code {
                256 => cfg.ifunc = arg,
                257 => demangle = false,
                258 | 262 | 264 => (),
                259 | 265 => cli::original(args),
                261 => cfg.quiet = true,
                263 => cfg.sort = b's',
                266 => cfg.unicode = match arg {
                    b"default" | b"d" => 0, b"locale" | b"l" => b'l', b"invalid" | b"i" => b'i',
                    b"hex" | b"x" => b'x', b"escape" | b"e" => b'e', b"highlight" | b"h" => b'h',
                    _ => cli::die(1, &[b"invalid argument to -U/--unicode: ", arg]),
                },
                267 | 268 => cfg.no_versions = code == 268,
                _ => match code as u8 {
                    b'a' => cfg.debug = true, b'A' | b'o' => cfg.prefix = true,
                    b'B' => cfg.format = b'b', b'P' => cfg.format = b'p', b'j' => cfg.format = b'j',
                    b'C' => demangle = match value {
                        Some(b"none") => false,
                        None | Some(b"auto" | b"gnu-v3" | b"java" | b"gnat" | b"dlang" | b"rust") => true,
                        _ => cli::die(1, &[b"unknown demangling style `", arg, b"'"]),
                    },
                    b'D' => cfg.dynamic = true, b'e' => (),
                    b'f' => cfg.format = match first.to_ascii_lowercase() {
                        c @ (b'b' | b'j' | b'p' | b's') => c, _ => cli::die(1, &[arg, b": invalid output format"]),
                    },
                    b'g' => cfg.external = true, b'l' => cli::original(args), b'n' | b'v' => cfg.sort = b'n',
                    b'p' => cfg.sort = b'p', b'r' => cfg.reverse = true,
                    b's' => cfg.armap = true, b'S' => cfg.sizes = true,
                    b't' => if matches!(first, b'd' | b'x' | b'o') { cfg.radix = first; } else { cli::die(1, &[arg, b": invalid radix"]); },
                    b'u' | b'U' => cfg.only = code as u8,
                    b'W' => cfg.no_weak = true,
                    b'X' => if arg != b"32_64" { cli::die(1, &[b"Only -X 32_64 is supported"]); },
                    b'h' | b'H' => help(1), b'J' => invalid(), _ => opts.invalid(code),
                }
            }
        }
    }
    if version {
        let name = cli::base(cli::name());
        cli::write(&[name, concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU ").as_bytes(), name, b" 2.47\n"].concat());
        cli::exit(0);
    }
    if show_help { help(1); }
    if demangle || cfg.unicode == b'h' && unsafe { sys::isatty(1) } != 0 ||
        !matches!(cfg.target, b"default" | b"elf64-x86-64" | b"elf32-x86-64" | b"elf32-i386" | b"elf64-little" | b"elf32-little") {
        cli::original(args);
    }
    if opts.free.is_empty() { opts.free.push(b"a.out"); }
    cfg.multiple = opts.free.len() > 1;
    (cfg, opts.free)
}

#[cold]
fn help(fd: i32) -> ! {
    let size = is_size();
    let _ = sys::write_all(fd, &[b"Usage: ".as_slice(), cli::name(), b" [option(s)] [file(s)]\n",
        if size { br#" Displays the sizes of sections inside binary files
 If no input file(s) are specified, a.out is assumed
 The options are:
  -A|-B|-G  --format={sysv|berkeley|gnu}  Select output style (default is berkeley)
  -o|-d|-x  --radix={8|10|16}         Display numbers in octal, decimal or hex
  -t        --totals                  Display the total sizes (Berkeley only)
  -f                                  Ignored.
            --common                  Display total size for *COM* syms
            --target=<bfdname>        Set the binary file format
            @<file>                   Read options from <file>
  -h|-H|-?  --help                    Display this information
  -v|-V     --version                 Display the program's version

"# } else { br#" List symbols in [file(s)] (a.out by default).
 The options are:
  -a, --debug-syms       Display debugger-only symbols
  -A, --print-file-name  Print name of the input file before every symbol
  -B                     Same as --format=bsd
  -C, --demangle[=STYLE] Decode mangled/processed symbol names
                           STYLE can be "none", "auto", "gnu-v3", "java",
                           "gnat", "dlang", "rust"
      --no-demangle      Do not demangle low-level symbol names
      --recurse-limit    Enable a demangling recursion limit.  (default)
      --no-recurse-limit Disable a demangling recursion limit.
  -D, --dynamic          Display dynamic symbols instead of normal symbols
  -e                     (ignored)
  -f, --format=FORMAT    Use the output format FORMAT.  FORMAT can be `bsd',
                           `sysv', `posix' or 'just-symbols'.
                           The default is `bsd'
  -g, --extern-only      Display only external symbols
    --ifunc-chars=CHARS  Characters to use when displaying ifunc symbols
  -j, --just-symbols     Same as --format=just-symbols
  -l, --line-numbers     Use debugging information to find a filename and
                           line number for each symbol
  -n, --numeric-sort     Sort symbols numerically by address
  -o                     Same as -A
  -p, --no-sort          Do not sort the symbols
  -P, --portability      Same as --format=posix
  -r, --reverse-sort     Reverse the sense of the sort
      --plugin NAME      Load the specified plugin
  -S, --print-size       Print size of defined symbols
  -s, --print-armap      Include index for symbols from archive members
      --quiet            Suppress "no symbols" diagnostic
      --size-sort        Sort symbols by size
      --special-syms     Include special symbols in the output
      --synthetic        Display synthetic symbols as well
  -t, --radix=RADIX      Use RADIX for printing symbol values
      --target=BFDNAME   Specify the target object format as BFDNAME
  -u, --undefined-only   Display only undefined symbols
  -U, --defined-only     Display only defined symbols
      --unicode={default|show|invalid|hex|escape|highlight}
                         Specify how to treat UTF-8 encoded unicode characters
  -W, --no-weak          Ignore weak symbols
      --without-symbol-versions  Do not display version strings after symbol names
  -X 32_64               (ignored)
  @FILE                  Read options from FILE
  -h, --help             Display this information
  -V, --version          Display this program's version number
"# },
        cli::name(), b": supported targets: elf64-x86-64 elf32-i386 elf32-x86-64 pei-i386 pe-x86-64 pei-x86-64 elf64-little elf64-big elf32-little elf32-big pe-bigobj-x86-64 pe-i386 pe-bigobj-i386 pdb elf64-bpfle elf64-bpfbe srec symbolsrec verilog tekhex binary ihex plugin\n",
        if fd == 2 { b"" } else if size { b"Report bugs to <https://bugzilla.redhat.com/>\n" }
        else { b"Report bugs to <https://bugzilla.redhat.com/>.\n" },
    ].concat());
    cli::exit(fd - 1)
}
