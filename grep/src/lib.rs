// grep: GNU grep's options and output, on our own library. See ../README.md.
#![forbid(unsafe_code)]
#![no_std]
#[macro_use]
extern crate alloc;
mod ignore;
pub mod rg;
mod search;
mod show;
mod walk;

use bare::{cli::{self, say, Long, Options}, locale, prelude::*, regex::{Mode, Syn, Whole}, rt, scan::Scan, sys, thread};
use ignore::{Filter, Rules};
use search::{Bin, Colors, List, Opts, Searcher};

const HELP: &str = include_str!("help.txt");
// Options without a letter.
const INCLUDE: u32 = 256;
const EXCLUDE: u32 = 257;
const EXCLUDE_FROM: u32 = 258;
const EXCLUDE_DIR: u32 = 259;
const LABEL: u32 = 260;
const LINE_BUFFERED: u32 = 261;
const NO_IGNORE_CASE: u32 = 262;
const BINARY_FILES: u32 = 263;
const SEP: u32 = 264;
const NO_SEP: u32 = 265;
const COLOR: u32 = 266;
const HELP_: u32 = 267;
const IGNORE_FILES: u32 = 268;
const NOTHING: u32 = 269;
/// The last few let us stand in for ugrep.
const LONG: &[Long] = &[
    Long("basic-regexp", b'G' as u32, 0), Long("extended-regexp", b'E' as u32, 0), Long("fixed-regexp", b'F' as u32, 0), Long("fixed-strings", b'F' as u32, 0), Long("perl-regexp", b'P' as u32, 0),
    Long("after-context", b'A' as u32, 1), Long("before-context", b'B' as u32, 1), Long("context", b'C' as u32, 1), Long("group-separator", SEP, 1), Long("no-group-separator", NO_SEP, 0),
    Long("binary-files", BINARY_FILES, 1), Long("binary", b'U' as u32, 0), Long("byte-offset", b'b' as u32, 0), Long("color", COLOR, 2), Long("colour", COLOR, 2), Long("count", b'c' as u32, 0),
    Long("devices", b'D' as u32, 1), Long("directories", b'd' as u32, 1), Long("exclude", EXCLUDE, 1), Long("exclude-from", EXCLUDE_FROM, 1), Long("exclude-dir", EXCLUDE_DIR, 1), Long("file", b'f' as u32, 1),
    Long("files-with-matches", b'l' as u32, 0), Long("files-without-match", b'L' as u32, 0), Long("help", HELP_, 0), Long("include", INCLUDE, 1), Long("ignore-case", b'i' as u32, 0), Long("no-ignore-case", NO_IGNORE_CASE, 0),
    Long("initial-tab", b'T' as u32, 0), Long("label", LABEL, 1), Long("line-buffered", LINE_BUFFERED, 0), Long("line-number", b'n' as u32, 0), Long("line-regexp", b'x' as u32, 0), Long("max-count", b'm' as u32, 1),
    Long("no-filename", b'h' as u32, 0), Long("no-messages", b's' as u32, 0), Long("null", b'Z' as u32, 0), Long("null-data", b'z' as u32, 0), Long("only-matching", b'o' as u32, 0), Long("quiet", b'q' as u32, 0),
    Long("recursive", b'r' as u32, 0), Long("dereference-recursive", b'R' as u32, 0), Long("regexp", b'e' as u32, 1), Long("invert-match", b'v' as u32, 0), Long("silent", b'q' as u32, 0), Long("text", b'a' as u32, 0),
    Long("version", b'V' as u32, 0), Long("with-filename", b'H' as u32, 0), Long("word-regexp", b'w' as u32, 0),
    Long("ignore-files", IGNORE_FILES, 0), Long("hidden", NOTHING, 0), Long("encoding", NOTHING, 1),
];

fn die(m: &[&[u8]]) -> ! { cli::die(2, m) }
const USAGE: &[u8] = b"Usage: grep [OPTION]... PATTERNS [FILE]...\nTry 'grep --help' for more information.\n";
fn usage() -> ! { let _ = sys::write_all(2, USAGE); cli::exit(2) }
fn directories(arg: &[u8]) -> (bool, bool) {
    let actions: [&[u8]; 3] = [b"read", b"recurse", b"skip"];
    let mut choices = actions.into_iter().filter(|a| a.starts_with(arg));
    let kind: &[u8] = match (choices.next(), choices.next()) {
        (Some(a), None) => return (a == b"recurse", a == b"skip"),
        (None, _) => b"invalid",
        _ => b"ambiguous",
    };
    let mut msg = [kind, b" argument ", &cli::quote(arg), b" for ", &cli::quote(b"--directories"), b"\nValid arguments are:"].concat();
    for a in actions { msg.extend(b"\n  - "); msg.extend(cli::quote(a)); }
    say(&[&msg]);
    let _ = sys::write_all(2, USAGE);
    cli::exit(1)
}
/// A count that is too big to matter is as good as none.
fn number(s: &[u8]) -> Option<i64> { let (neg, d) = match s { [b'-', d @ ..] => (true, d), [b'+', d @ ..] | d => (false, d) }; if d.is_empty() || !d.iter().all(|c| c.is_ascii_digit()) { return None; } let n = d.iter().fold(0i64, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as i64)); Some(if neg { -n } else { n }) }

/// PCRE validates the pattern before parsing it. With -w it ends in an ASCII assertion.
fn invalid_utf8(s: &[u8], word: bool) -> ! {
    let n = s[0].leading_ones() as usize;
    let error = match n {
        1 => "isolated byte with 0x80 bit set".into(),
        7.. => "illegal byte (0xfe or 0xff)".into(),
        _ if !word && n > s.len() => match n - s.len() { 1 => "1 byte missing at end".into(), k => format!("{k} bytes missing at end") },
        _ => {
            let bad = (1..n).find(|&k| !matches!(s.get(k), Some(0x80..=0xbf)));
            if let Some(k) = bad { format!("byte {} top bits not 0x80", k + 1) }
            else { match (s[0], s[1]) {
                (0xc0 | 0xc1, _) | (0xe0, ..=0x9f) | (0xf0, ..=0x8f) | (0xf8, ..=0x87) | (0xfc, ..=0x83) => format!("overlong {n}-byte sequence"),
                (0xed, _) => "code points 0xd800-0xdfff are not defined".into(),
                _ if n > 4 => format!("{n}-byte character is not allowed (RFC 3629)"),
                _ => "code points greater than 0x10ffff are not defined".into(),
            } }
        }
    };
    die(&[b"UTF-8 error: ", error.as_bytes()])
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let env = |n: &[u8]| rt::getenv(n).filter(|v| !v.is_empty());
    let mut mode = Mode { utf8: locale::cur(0).utf8, coll: if locale::cur(1).iso { locale::Coll::Iso } else { locale::Coll::Code }, icase: false };

    let mut o = Opts { invert: false, count: false, list: List::No, quiet: false, only: false, match_eol: false, names: None, nums: false, bytes: false, null: false, tab: false, before: None, after: None, max: usize::MAX, sep: Some(b"--".to_vec()), color: None, bin: Bin::Report, eol: b'\n', flush: false, silent: false, label: b"(standard input)", utf8: mode.utf8, stop: false, stdout: None, rg: None };
    let mut rules = Rules::default();
    let (mut syn, mut whole, mut keys): (Option<Syn>, Whole, Option<Vec<u8>>) = (None, Whole::No, None);
    // Fedora's wrappers warn once, then all diagnostics come from grep.
    let name = cli::base(cli::name());
    if matches!(name, b"egrep" | b"fgrep") {
        let (matcher, flag) = if name == b"egrep" { (Syn::Ere, b"-E") } else { (Syn::Fixed, b"-F") };
        cli::set_name(name);
        say(&[b"warning: ", name, b" is obsolescent; using grep ", flag]);
        cli::set_name(b"grep");
        syn = Some(matcher);
    }
    let (mut recurse, mut follow, mut skip_dirs, mut color, mut around) = (false, false, false, false, None::<usize>);
    let mut max = i64::MAX;
    // Where in keys the patterns of each -e or -f start, and the file.
    let mut sources: Vec<(usize, &[u8])> = vec![];
    let mut keys_add = |keys: &mut Option<Vec<u8>>, p: &[u8], file: &'static [u8]| { let k = keys.get_or_insert_with(Vec::new); sources.push((k.len(), file)); k.extend_from_slice(p); k.push(b'\n'); };
    // ugrep's -J may have a number.
    let mut opts = Options::new(args, b"ABCDXdefm", b"J", LONG, usage);
    let mut fresh = false;
    while let Some((opt, arg)) = opts.next() {
            fresh |= opts.fresh;
            // Digits in one argument make one number.
            if opt < 256 && (opt as u8).is_ascii_digit() { around = Some(around.filter(|_| !fresh).unwrap_or(0).saturating_mul(10).saturating_add(opt as usize - 48)); fresh = false; continue; }
            let arg = arg.unwrap_or(b"");
            let context = || match number(arg) { Some(n) if n >= 0 => Some(n as usize), _ => die(&[arg, b": invalid context length argument"]) };
            match opt {
                ..=255 => match opt as u8 {
                    b'E' | b'F' | b'G' | b'P' => { let new = match opt as u8 { b'E' => Syn::Ere, b'F' => Syn::Fixed, b'P' => Syn::Perl, _ => Syn::Bre }; if syn.map_or(false, |s| s != new) { die(&[b"conflicting matchers specified"]) } syn = Some(new); }
                    b'A' => o.after = context(), b'B' => o.before = context(), b'C' => around = context(),
                    b'e' => keys_add(&mut keys, arg, b""),
                    b'f' => {
                        let mut t = vec![];
                        let r = if arg == b"-" { sys::read_all(0, &mut t) } else { sys::read_file(arg).map(|v| t = v) };
                        if let Err(e) = r { die(&[arg, b": ", &sys::strerr(e)]) }
                        // An empty file holds no patterns.
                        if t.is_empty() { keys.get_or_insert_with(Vec::new); } else { if t.last() == Some(&b'\n') { t.pop(); } keys_add(&mut keys, &t, arg); }
                    }
                    b'i' | b'y' => mode.icase = true, b'v' => o.invert = true, b'w' => { o.match_eol = true; if whole == Whole::No { whole = Whole::Word } }, b'x' => whole = Whole::Line, b'z' => o.eol = 0,
                    b's' => o.silent = true, b'c' => o.count = true, b'l' => o.list = List::With, b'L' => o.list = List::Without, b'q' => o.quiet = true, b'o' => o.only = true,
                    b'm' => max = number(arg).unwrap_or_else(|| die(&[b"invalid max count"])),
                    b'b' => o.bytes = true, b'n' => o.nums = true, b'H' => o.names = Some(true), b'h' => o.names = Some(false), b'T' => o.tab = true, b'Z' => o.null = true,
                    b'a' => o.bin = Bin::Text, b'I' => o.bin = Bin::Skip, b'U' | b'u' | b'J' => {}
                    b'r' | b'R' => { recurse = true; follow |= opt == b'R' as u32; }
                    b'd' => (recurse, skip_dirs) = directories(arg),
                    b'D' => match arg { b"read" => rules.devices = Some(true), b"skip" => rules.devices = Some(false), _ => die(&[b"unknown devices method"]) },
                    b'V' => { let _ = sys::write_all(1, concat!("grep (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU grep 3.12\n").as_bytes()); return 0; }
                    _ => opts.invalid(opt),
                },
                INCLUDE => rules.add(arg, true), EXCLUDE => rules.add(arg, false),
                EXCLUDE_FROM => match sys::read_file(arg) { Ok(t) => for l in t.split(|&c| c == b'\n') { if !l.is_empty() { rules.add(l, false) } }, Err(e) => die(&[arg, b": ", &sys::strerr(e)]) },
                EXCLUDE_DIR => rules.dirs.push(Rules::pat(match arg { [d @ .., b'/'] if !d.is_empty() => d, d => d })),
                LABEL => o.label = arg, LINE_BUFFERED => o.flush = true, NO_IGNORE_CASE => mode.icase = false,
                BINARY_FILES => o.bin = match arg { b"binary" => Bin::Report, b"text" => Bin::Text, b"without-match" => Bin::Skip, _ => die(&[b"unknown binary-files type"]) },
                SEP => o.sep = Some(arg.to_vec()), NO_SEP => o.sep = None,
                COLOR => color = match arg { b"always" | b"yes" | b"force" => true, b"never" | b"no" | b"none" => false, b"" | b"auto" | b"tty" | b"if-tty" => 1 == sys::isatty(1) && env(b"TERM").map_or(false, |t| t != b"dumb"), _ => { let _ = sys::write_all(1, HELP.as_bytes()); return 2; } },
                HELP_ => { let _ = sys::write_all(1, HELP.as_bytes()); return 0; }
                IGNORE_FILES => rules.filter = Some(Filter { vcs: true, hidden: true, ..Default::default() }), _ => {}
            }
    }
    let mut files = opts.free;
    let out = if o.quiet { None } else { sys::do_fstat(1) };
    let null = out.is_some_and(|s| s.mode & sys::S_IFMT == 0o020000 && s.rdev == 0x103);
    if o.quiet || null { o.list = List::No; }
    if o.quiet || null || o.list != List::No { o.count = false; }
    o.before = o.before.or(around);
    o.after = o.after.or(around);
    let keys = match keys { Some(k) => k, None => { if files.is_empty() { usage() } [files.remove(0), b"\n"].concat() } };
    if color { o.color = Some(Colors::new()); }

    // Patterns end at newlines, and one given twice counts once.
    let mut pats: Vec<&[u8]> = if keys.is_empty() { vec![] } else { keys[..keys.len() - 1].split(|&c| c == b'\n').collect() };
    if pats.len() > 1 { let mut seen = alloc::collections::BTreeSet::new(); pats.retain(|p| seen.insert(*p)); }
    if (max == 0 || pats.is_empty() && !o.invert || o.invert && whole == Whole::No && pats == [b""]) && o.list != List::Without { return 1; }
    // GNU counts inverted runs up to the signed limit. Listing tests for a hit first.
    o.max = match max { i64::MAX => usize::MAX, ..0 if o.invert && o.list == List::No => 0, ..0 => i64::MAX as usize, n => n as usize };
    let mut syn = syn.unwrap_or(Syn::Bre);
    if syn == Syn::Perl && pats.len() > 1 { die(&[b"the -P option only supports a single pattern"]) }
    // No pattern matches nothing, like one that no line can contain.
    let eol = [o.eol];
    if pats.is_empty() { syn = Syn::Fixed; pats.push(&eol); }
    if syn == Syn::Perl && mode.utf8 {
        if let Err(e) = core::str::from_utf8(pats[0]) { invalid_utf8(&pats[0][e.valid_up_to()..], whole == Whole::Word); }
    }
    // `\-` is how many a script keeps a pattern from looking like an option.
    if sources.is_empty() && matches!(syn, Syn::Bre | Syn::Ere) && pats[0].starts_with(b"\\-") { pats[0] = &pats[0][1..]; }
    let scan = match Scan::grep(&pats, mode, syn, whole, o.only || color, o.eol) {
        Ok(r) => r,
        Err(bad) => {
            for (i, e) in bad {
                // Patterns from a file are named by their line.
                let at = pats[i].as_ptr() as usize - keys.as_ptr() as usize;
                let from = sources.iter().rev().find(|s| s.0 <= at).filter(|s| !s.1.is_empty()).map_or(vec![], |s| [s.1, format!(":{}: ", 1 + rt::count(&keys[s.0..at], b'\n')).as_bytes()].concat());
                say(&[&from, e.as_bytes()]);
            }
            return 2;
        }
    };
    // With both -w and -x, GNU's regex matcher includes the record terminator.
    o.match_eol &= whole == Whole::Line && syn != Syn::Perl && !scan.re.keywords();
    for w in &scan.re.warn { say(&[b"warning: ", w.as_bytes()]); }

    if let Some(s) = out { if s.mode & sys::S_IFMT == sys::S_IFREG { o.stdout = Some((s.dev, s.ino)); } }
    o.stop = o.quiet || o.list != List::No || null && o.max == usize::MAX;
    o.flush |= out.map_or(false, |s| s.mode & sys::S_IFMT == 0o020000) && !null;
    let dot = files.is_empty() && recurse;
    if files.is_empty() { files.push(if recurse { b"." } else { b"-" }); }
    o.names = Some(o.names.unwrap_or(files.len() > 1 || recurse && sys::is_dir(files[0])));
    Box::leak(Box::new(walk::Walk::new(o, rules, recurse, follow, skip_dirs, dot, thread::cpus()))).run(Searcher::new(scan), &files)
}
