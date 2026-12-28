// Sort records in memory, merge sorted runs on disk and check order with the same comparisons.
use crate::*;
use bare::{cli::{quote as quoted, Long, Options}, locale as loc, thread};
use core::cmp::Ordering;

pub(crate) mod lines;
mod key;
mod runs;
mod debug;
use key::*;

const HELP: &[u8] = b"Usage: sort [OPTION]... [FILE]...
Sort all lines together. A missing FILE or - means standard input.

  -b, --ignore-leading-blanks     skip blanks at the beginning of a key
  -d, --dictionary-order          compare only letters, digits and blanks
  -f, --ignore-case               fold lower case to upper case
  -g, --general-numeric-sort      floating point numbers
  -h, --human-numeric-sort        sizes like 2K or 1.5G
  -i, --ignore-nonprinting        compare only printable characters
  -M, --month-sort                month abbreviations, JAN through DEC
  -n, --numeric-sort              exact decimal numbers
  -R, --random-sort               shuffle, grouping equal keys
      --random-source=FILE        read random bytes from FILE
  -r, --reverse                   reverse the order
  -V, --version-sort              compare runs of digits as numbers
      --sort=WORD                 general-numeric, human-numeric, month, numeric, random, version

  -c, --check[=diagnose-first]    report the first line out of order
  -C, --check=quiet               just return 1 for disorder
  -k, --key=F[.C][OPTS][,F[.C][OPTS]]   key from field F, character C (both start at 1)
  -m, --merge                     merge sorted files
  -o, --output=FILE               write to FILE
  -s, --stable                    keep ties in input order
  -S, --buffer-size=SIZE          memory in KiB, or use b, K, M, G, ... or %
  -t, --field-separator=SEP       separate fields with SEP
  -T, --temporary-directory=DIR   keep temporary files in DIR
  -u, --unique                    keep just the first of each set of equal keys
  -z, --zero-terminated           lines end in a 0 byte
      --batch-size=N              merge at most N inputs at once
      --compress-program=PROG     compress temporary files
      --debug                     show keys and warn about suspect options
      --files0-from=FILE          read NUL-terminated file names from FILE
      --parallel=N                use up to N workers

Key options bdfghiMnRrV override global ordering options. Without -k the key is the whole line.
Set LC_ALL=C for byte ordering.
";
const fn l(c: u8) -> u32 { c as u32 }
const BUFFER: u32 = l(b'S');
const LONG: &[Long] = &[
    Long("ignore-leading-blanks", l(b'b'), 0), Long("check", 258, 2), Long("compress-program", 259, 1),
    Long("debug", 260, 0), Long("dictionary-order", l(b'd'), 0), Long("ignore-case", l(b'f'), 0),
    Long("files0-from", 261, 1), Long("general-numeric-sort", l(b'g'), 0), Long("ignore-nonprinting", l(b'i'), 0),
    Long("key", l(b'k'), 1), Long("merge", l(b'm'), 0), Long("month-sort", l(b'M'), 0), Long("numeric-sort", l(b'n'), 0),
    Long("human-numeric-sort", l(b'h'), 0), Long("version-sort", l(b'V'), 0), Long("random-sort", l(b'R'), 0),
    Long("random-source", 262, 1), Long("sort", 263, 1), Long("output", l(b'o'), 1), Long("reverse", l(b'r'), 0),
    Long("stable", l(b's'), 0), Long("batch-size", 264, 1), Long("buffer-size", 266, 1), Long("field-separator", l(b't'), 1),
    Long("temporary-directory", l(b'T'), 1), Long("unique", l(b'u'), 0), Long("zero-terminated", l(b'z'), 0),
    Long("parallel", 265, 1), Long("help", 256, 0), Long("version", 257, 0),
];
type Arg = &'static [u8];
struct Sort {
    keys: Vec<Key>, global: u16, explicit: bool, unique: bool, stable: bool,
    tab: Option<Arg>, eol: u8, utf8: bool, iso: bool, fold: bool, comma: bool, seed: [u8; 16],
    debug: bool, out: Option<Arg>, dirs: Vec<Arg>, size: usize, batch: usize, threads: usize,
    compress: Option<Arg>, spools: usize,
}
fn usage2() -> ! { usage(2) }
fn incompatible(s: &[u8]) -> ! { die(2, &[b"options '-", s, b"' are incompatible"]) }
fn error(what: &[u8], f: &[u8], e: i32) -> ! { die(2, &[what, b": ", &prefix(f), b": ", &sys::strerr(e)]) }
fn rlimit(k: i32) -> usize {
    let mut limits = [u64::MAX; 2];
    unsafe { sys::getrlimit(k, &mut limits) };
    limits[0] as usize
}
fn ram() -> usize {
    let mut info = [0usize; 14];
    if unsafe { rt::call(99, info.as_mut_ptr() as usize, 0, 0, 0, 0, 0) } != 0 { return 1 << 30; }
    info[4].saturating_mul(info[13] as u32 as usize)
}
/// Read the leading count. A key position beyond the end still denotes the end.
fn digits(s: &mut &[u8]) -> Option<usize> {
    let t = s.trim_ascii_start();
    let t = t.strip_prefix(b"+").unwrap_or(t);
    let mut n = 0usize;
    let mut i = 0;
    while let Some(c @ b'0'..=b'9') = t.get(i) {
        n = n.saturating_mul(10).saturating_add((c - b'0') as usize);
        i += 1;
    }
    if i == 0 { return None; }
    *s = &t[i..];
    Some(n)
}
fn limit(opt: &[u8], arg: &[u8]) -> usize {
    let mut s = arg;
    let n = digits(&mut s);
    let invalid = |why: &[u8]| -> ! { die(2, &[why, opt, b" argument '", arg, b"'"]) };
    if matches!(opt, b"--parallel" | b"--batch-size") {
        let Some(n) = n else { invalid(b"invalid ") };
        if !s.is_empty() { invalid(b"invalid suffix in "); }
        if opt == b"--parallel" {
            if n == 0 { die(2, &[b"number in parallel must be nonzero"]); }
        } else {
            let max = rlimit(7).saturating_sub(3);
            if n < 2 {
                say(&[b"invalid --batch-size argument ", &quoted(arg)]);
                die(2, &[b"minimum --batch-size argument is ", &quoted(b"2")]);
            }
            if n > max {
                say(&[b"--batch-size argument ", &quoted(arg), b" too large"]);
                die(2, &[b"maximum --batch-size argument with current rlimit is ", max.to_string().as_bytes()]);
            }
        }
        return n;
    }
    let power = match s {
        b"" => Some(1), [c] if b"kmgt".contains(c) => b"kmgt".iter().position(|x| x == c).map(|p| p + 1),
        [c] => b"KMGTPEZYRQ".iter().position(|x| x == c).map(|p| p + 1), _ => None,
    };
    if n.is_none() && (s.is_empty() || power.is_none()) { invalid(b"invalid "); }
    let n = n.unwrap_or(1);
    if n == usize::MAX && matches!(s, b"b" | b"%") &&
        core::str::from_utf8(arg[..arg.len() - 1].trim_ascii_start()).ok().and_then(|v| v.parse::<usize>().ok()).is_none() {
        invalid(b"invalid suffix in ");
    }
    let size = match s {
        b"b" => Some(n as u128), b"%" => Some(n as u128 * ram() as u128 / 100),
        _ => match power { Some(p) => (n as u128).checked_mul(1u128 << (p * 10)), None => invalid(b"invalid suffix in ") },
    };
    size.and_then(|n| usize::try_from(n).ok()).unwrap_or_else(|| die(2, &[opt, b" argument '", arg, b"' too large"]))
}
pub(crate) fn locale_name(category: &[u8]) -> Arg {
    [b"LC_ALL" as &[u8], category, b"LANG"].into_iter().find_map(|v| rt::getenv(v).filter(|s| !s.is_empty())).unwrap_or(b"C")
}
pub(crate) fn supported(cat: &[u8]) -> bool {
    let name = locale_name(cat);
    matches!(name, b"POSIX" | b"C") || [b"C." as &[u8], b"en_US."].iter().any(|base| name.strip_prefix(*base).is_some_and(|cs| cs.eq_ignore_ascii_case(b"utf8") || cs.eq_ignore_ascii_case(b"utf-8")))
}

fn seed(file: Option<Arg>) -> [u8; 16] {
    let mut bytes = [0; 16];
    if let Some(f) = file {
        let fd = unsafe { sys::open(sys::cstr(f).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) };
        if fd < 0 { error(b"open failed", f, sys::errno()); }
        let mut at = 0;
        while at < bytes.len() {
            let n = read(fd, bytes[at..].as_mut_ptr(), bytes.len() - at);
            if n < 0 { die(2, &[&quoted(f), b": read error: ", &sys::strerr(-n as i32)]); }
            if n == 0 { die(2, &[&quoted(f), b": end of file"]); }
            at += n as usize;
        }
        close(fd);
    } else if unsafe { sys::getrandom(bytes.as_mut_ptr(), bytes.len(), 0) } != bytes.len() as isize {
        die(2, &[b"cannot read random data"]);
    }
    bytes
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut s = Sort {
        keys: vec![], global: 0, explicit: false, unique: false, stable: false,
        tab: None, eol: b'\n', utf8: loc::cur(0).utf8, iso: loc::cur(1).iso, fold: false, comma: locale_name(b"LC_NUMERIC").starts_with(b"en_US."), seed: [0; 16],
        debug: false, out: None, dirs: vec![], size: 0, batch: 16, threads: 8, compress: None, spools: usize::MAX,
    };
    let (mut check, mut merge, mut names, mut source) = (0, false, None, None);
    let legacy = legacy(args);
    let mut p = Options::new(legacy.as_deref().unwrap_or(args), b"koStTy", b"", LONG, usage2);
    while let Some((c, val)) = p.next() {
        let arg = val.unwrap_or(b"");
        let c = match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => ls::word(val.unwrap_or(b"diagnose-first"), b"--check", &[("quiet", b'C'), ("silent", b'C'), ("diagnose-first", b'c')], |x, y| x == y, 1),
            259 => {
                if s.compress.is_some() && s.compress != val { die(2, &[b"multiple compress programs specified"]); }
                s.compress = val;
                continue;
            }
            260 => { s.debug = true; continue; }
            261 => { names = Some(arg); continue; }
            262 => {
                if source.is_some() && source != val { die(2, &[b"multiple random sources specified"]); }
                source = val;
                continue;
            }
            263 => ls::word(arg, b"--sort", &[("general-numeric", b'g'), ("human-numeric", b'h'), ("month", b'M'), ("numeric", b'n'), ("random", b'R'), ("version", b'V')], |x, y| x == y, 1),
            264 => { s.batch = limit(b"--batch-size", arg); continue; }
            265 => { s.threads = limit(b"--parallel", arg); continue; }
            266 | BUFFER => {
                let n = limit(if c == 266 { b"--buffer-size" } else { b"-S" }, arg);
                s.size = s.size.max(n.max(1));
                continue;
            }
            _ => c as u8,
        };
        match c {
            b'c' | b'C' => { if check != 0 && check != c { incompatible(b"cC"); } check = c; }
            b'm' => merge = true, b's' => s.stable = true, b'u' => { s.unique = true; s.stable = true; }
            b'z' => s.eol = 0,
            b'k' => s.keys.push(Key::parse(arg)),
            b'o' => { if s.out.is_some() && s.out != val { die(2, &[b"multiple output files specified"]); } s.out = val; }
            b'T' => s.dirs.push(arg),
            b't' => {
                if arg.is_empty() { die(2, &[b"empty tab"]); }
                let tab = if arg == b"\\0" { &b"\0"[..] } else { arg };
                if loc::decode(tab, 0, s.utf8).1 != tab.len() { die(2, &[b"multi-character tab ", &quoted(tab)]); }
                if s.tab.is_some_and(|t| t != tab) { die(2, &[b"incompatible tabs"]); }
                s.tab = Some(tab);
            }
            b'y' => {}
            _ => { let f = flag(c); if f == 0 { p.invalid(c as u32); } s.global |= f; if c == b'b' { s.global |= END_BLANK; } }
        }
    }
    s.explicit = !s.keys.is_empty();
    if !s.explicit { s.keys.push(Key::whole()); }
    let mut flags = s.global;
    for k in &mut s.keys {
        if k.flags == 0 { k.flags = s.global; }
        if k.flags & DICT != 0 { k.flags &= !IGNORE; }
        flags |= k.flags;
    }
    if !supported(b"LC_CTYPE") || !supported(b"LC_COLLATE") || flags & NUMBERS != 0 && !supported(b"LC_NUMERIC") || flags & MONTH != 0 && !supported(b"LC_TIME") { cli::original(args); }
    // Count inherited descriptors too. Linux reports the process's open descriptor count on the directory.
    let spare = if merge || s.compress.is_some() {
        let used = sys::do_stat(b"/proc/self/fd", true).map_or(3, |d| d.size.max(3) as usize);
        rlimit(7).saturating_sub(used)
    } else { usize::MAX };
    if merge { s.batch = s.batch.min(spare.saturating_sub(s.dirs.len().max(1) + s.out.is_some() as usize).max(2)); }
    if s.compress.is_some() && check == 0 {
        // A compressed run keeps a descriptor until its decoder is finished. Leave room for both passes and pipes.
        let reserve = 3 + s.out.is_some() as usize + (names.is_some() || p.free.iter().any(|p| *p != b"-")) as usize;
        s.spools = (spare.saturating_sub(reserve) / 2).min(4096);
        if s.spools < 2 { cli::original(args); }
        s.batch = s.batch.min(s.spools).min(16);
    }
    s.fold = flags & FOLD != 0;
    if s.fold && s.utf8 { s.iso = false; }
    let mut paths = vec![];
    let mut files: Vec<&[u8]> = p.free;
    if let Some(f) = names {
        if !files.is_empty() {
            say(&[b"extra operand ", &named(files[0]), b"\nfile operands cannot be combined with --files0-from"]);
            usage2();
        }
        let fd = open(f).unwrap_or_else(|e| error(b"open failed", f, e));
        if sys::read_all(fd, &mut paths).is_err() { die(2, &[b"cannot read file names from ", &named(f)]); }
        close(fd);
        if paths.is_empty() { die(2, &[b"no input from ", &named(f)]); }
        for (i, name) in paths.strip_suffix(b"\0").unwrap_or(&paths).split(|c| *c == 0).enumerate() {
            if name.is_empty() { die(2, &[&prefix(f), b":", (i + 1).to_string().as_bytes(), b": invalid zero-length file name"]); }
            if f == b"-" && name == b"-" { die(2, &[b"when reading file names from standard input, no file name of '-' allowed"]); }
            files.push(name);
        }
    }
    if files.is_empty() { files.push(b"-"); }
    if merge && check == 0 {
        let mut stdin = false;
        files.retain(|f| *f != b"-" || !core::mem::replace(&mut stdin, true));
    }
    for k in &s.keys {
        let modes = k.flags & (NUMBERS | MONTH);
        if modes.count_ones() > 1 || modes != 0 && k.flags & (DICT | IGNORE | RANDOM | VERSION) != 0 {
            incompatible(&letters(k.flags & !(BLANK | REVERSE)));
        }
    }
    if s.debug && (check != 0 || s.out.is_some()) { incompatible(&[&[if check != 0 { check } else { b'o' }][..], b" --debug"].concat()); }
    if s.debug { s.warnings(); }
    if s.keys.iter().any(|k| k.flags & RANDOM != 0) { s.seed = seed(source); }
    if check != 0 {
        if files.len() > 1 { die(2, &[b"extra operand ", &named(files[1]), b" not allowed with -", &[check]]); }
        if s.out.is_some() { incompatible(&[check, b'o']); }
        return s.check(files[0], check == b'c');
    }
    if s.size == 0 { s.size = (ram() / 8).min(512 << 20); }
    s.size = s.size.min(rlimit(9) / 3).clamp(4 << 10, 2 << 30);
    s.batch = s.batch.min((s.size / 8192).max(16));
    if s.dirs.is_empty() { s.dirs.push(rt::getenv(b"TMPDIR").unwrap_or(b"/tmp")); }
    s.run(&files, merge);
    0
}
