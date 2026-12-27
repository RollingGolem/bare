// grep: GNU grep's options and output, on our own library. See ../README.md.
#![no_std]
#![no_main]
#[macro_use]
extern crate alloc;
mod ignore;
mod search;
mod walk;

use bare::{locale, prelude::*, regex::{Mode, Regex, Syn, Whole}, rt, scan::Scan, sys, thread};
use ignore::Rules;
use search::{Bin, Colors, List, Opts, Searcher};
bare::program!(main, true);

const HELP: &str = include_str!("help.txt");
#[derive(Clone, Copy, PartialEq)]
enum O { Short(u8), Include, Exclude, ExcludeFrom, ExcludeDir, Label, LineBuffered, NoIgnoreCase, BinaryFiles, Sep, NoSep, Color, Help, IgnoreFiles, Nothing }
use O::*;
/// Whether an option takes an argument: 0 no, 1 yes, 2 perhaps. The last few let us stand in for ugrep.
const LONG: &[(&str, O, u8)] = &[
    ("basic-regexp", Short(b'G'), 0), ("extended-regexp", Short(b'E'), 0), ("fixed-regexp", Short(b'F'), 0), ("fixed-strings", Short(b'F'), 0), ("perl-regexp", Short(b'P'), 0),
    ("after-context", Short(b'A'), 1), ("before-context", Short(b'B'), 1), ("context", Short(b'C'), 1), ("group-separator", Sep, 1), ("no-group-separator", NoSep, 0),
    ("binary-files", BinaryFiles, 1), ("binary", Short(b'U'), 0), ("byte-offset", Short(b'b'), 0), ("color", Color, 2), ("colour", Color, 2), ("count", Short(b'c'), 0),
    ("devices", Short(b'D'), 1), ("directories", Short(b'd'), 1), ("exclude", Exclude, 1), ("exclude-from", ExcludeFrom, 1), ("exclude-dir", ExcludeDir, 1), ("file", Short(b'f'), 1),
    ("files-with-matches", Short(b'l'), 0), ("files-without-match", Short(b'L'), 0), ("help", Help, 0), ("include", Include, 1), ("ignore-case", Short(b'i'), 0), ("no-ignore-case", NoIgnoreCase, 0),
    ("initial-tab", Short(b'T'), 0), ("label", Label, 1), ("line-buffered", LineBuffered, 0), ("line-number", Short(b'n'), 0), ("line-regexp", Short(b'x'), 0), ("max-count", Short(b'm'), 1),
    ("no-filename", Short(b'h'), 0), ("no-messages", Short(b's'), 0), ("null", Short(b'Z'), 0), ("null-data", Short(b'z'), 0), ("only-matching", Short(b'o'), 0), ("quiet", Short(b'q'), 0),
    ("recursive", Short(b'r'), 0), ("dereference-recursive", Short(b'R'), 0), ("regexp", Short(b'e'), 1), ("invert-match", Short(b'v'), 0), ("silent", Short(b'q'), 0), ("text", Short(b'a'), 0),
    ("version", Short(b'V'), 0), ("with-filename", Short(b'H'), 0), ("word-regexp", Short(b'w'), 0),
    ("ignore-files", IgnoreFiles, 0), ("hidden", Nothing, 0), ("encoding", Nothing, 1),
];

static mut NAME: &[u8] = b"grep";
pub fn name() -> &'static [u8] { unsafe { NAME } }
/// Prints "grep: ..." to stderr.
pub fn say(m: &[&[u8]]) { let _ = sys::write_all(2, &[&[name(), b": "], m, &[b"\n"]].concat().concat()); }
fn die(m: &[&[u8]]) -> ! { say(m); unsafe { sys::_exit(2) } }
fn usage() -> ! { let _ = sys::write_all(2, b"Usage: grep [OPTION]... PATTERNS [FILE]...\nTry 'grep --help' for more information.\n"); unsafe { sys::_exit(2) } }
/// A count that is too big to matter is as good as none.
fn number(s: &[u8]) -> Option<i64> { let (neg, d) = match s { [b'-', d @ ..] => (true, d), [b'+', d @ ..] | d => (false, d) }; if d.is_empty() || !d.iter().all(|c| c.is_ascii_digit()) { return None; } let n = d.iter().fold(0i64, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as i64)); Some(if neg { -n } else { n }) }

unsafe fn main(argc: i32, argv: *const *const u8, _: *const *const u8) -> i32 {
    let args: Vec<&'static [u8]> = (0..argc as usize).map(|i| { let p = *argv.add(i); core::slice::from_raw_parts(p, sys::strlen(p)) }).collect();
    if let Some(n) = args.first() { NAME = n; }
    let env = |n: &[u8]| rt::getenv(n).filter(|v| !v.is_empty());
    let loc = |n: &[u8]| env(b"LC_ALL").or_else(|| env(n)).or_else(|| env(b"LANG")).unwrap_or(b"C");
    locale::set(0, loc(b"LC_CTYPE"));
    locale::set(1, loc(b"LC_COLLATE"));
    let mut mode = Mode { utf8: locale::cur(0).utf8, coll: if locale::cur(1).iso { locale::Coll::Iso } else { locale::Coll::Code }, icase: false };

    let mut o = Opts { invert: false, count: false, list: List::No, quiet: false, only: false, names: None, nums: false, bytes: false, null: false, tab: false, before: None, after: None, max: usize::MAX, sep: Some(b"--".to_vec()), color: None, bin: Bin::Report, eol: b'\n', flush: false, silent: false, label: b"(standard input)", utf8: mode.utf8, stop: false, stdout: None };
    let mut rules = Rules::default();
    let (mut syn, mut whole, mut keys, mut files): (Option<Syn>, Whole, Option<Vec<u8>>, Vec<&'static [u8]>) = (None, Whole::No, None, vec![]);
    // Its older names say which patterns they mean.
    match name().rsplit(|&c| c == b'/').next() { Some(b"egrep") => syn = Some(Syn::Ere), Some(b"fgrep") => syn = Some(Syn::Fixed), _ => {} }
    let (mut recurse, mut follow, mut skip_dirs, mut color, mut around) = (false, false, false, false, None::<usize>);
    let (mut i, mut only_files, posix) = (1, false, rt::getenv(b"POSIXLY_CORRECT").is_some());
    // Where in keys the patterns of each -e or -f start, and the file.
    let mut sources: Vec<(usize, &[u8])> = vec![];
    let mut keys_add = |keys: &mut Option<Vec<u8>>, p: &[u8], file: &'static [u8]| { let k = keys.get_or_insert_with(Vec::new); sources.push((k.len(), file)); k.extend_from_slice(p); k.push(b'\n'); };
    while i < args.len() {
        let a = args[i];
        i += 1;
        if only_files || a.len() < 2 || a[0] != b'-' { files.push(a); only_files |= posix; continue; }
        if a == b"--" { only_files = true; continue; }
        // One long option, or a run of short ones. Digits in one run make one number.
        let mut run = false;
        let mut rest = &a[1..];
        while !rest.is_empty() {
            let (opt, arg): (O, Option<&'static [u8]>);
            if a[1] == b'-' {
                let (name, val) = match sys::find_byte(a, b'=') { Some(k) => (&a[2..k], Some(&a[k + 1..])), None => (&a[2..], None) };
                rest = &[];
                let mut m: Vec<&(&str, O, u8)> = LONG.iter().filter(|l| l.0.as_bytes().starts_with(name)).collect();
                if let Some(e) = m.iter().find(|l| l.0.as_bytes() == name) { m = vec![*e]; }
                let Some(l) = m.first() else { say(&[b"unrecognized option '--", name, b"'"]); usage() };
                if m.iter().any(|x| x.1 != l.1) { let t: Vec<u8> = m.iter().flat_map(|l| [b" '--", l.0.as_bytes(), b"'"].concat()).collect(); say(&[b"option '--", name, b"' is ambiguous; possibilities:", &t]); usage() }
                if l.2 == 0 && val.is_some() { say(&[b"option '--", l.0.as_bytes(), b"' doesn't allow an argument"]); usage() }
                opt = l.1;
                arg = if l.2 == 1 && val.is_none() { if i == args.len() { say(&[b"option '--", l.0.as_bytes(), b"' requires an argument"]); usage() } i += 1; Some(args[i - 1]) } else { val };
            } else {
                let c = rest[0];
                rest = &rest[1..];
                if c.is_ascii_digit() { around = Some(around.filter(|_| run).unwrap_or(0).saturating_mul(10).saturating_add((c - b'0') as usize)); run = true; continue; }
                opt = Short(c);
                arg = if b"ABCDXdefm".contains(&c) { if rest.is_empty() { if i == args.len() { say(&[b"option requires an argument -- '", &[c], b"'"]); usage() } i += 1; Some(args[i - 1]) } else { Some(core::mem::take(&mut rest)) } }
                    // ugrep's thread count
                    else if c == b'J' { Some(core::mem::take(&mut rest)) } else { None };
            }
            let arg = arg.unwrap_or(b"");
            let context = || match number(arg) { Some(n) if n >= 0 => Some(n as usize), _ => die(&[arg, b": invalid context length argument"]) };
            match opt {
                Short(c) => match c {
                    b'E' | b'F' | b'G' | b'P' => { let new = match c { b'E' => Syn::Ere, b'F' => Syn::Fixed, b'P' => Syn::Perl, _ => Syn::Bre }; if syn.map_or(false, |s| s != new) { die(&[b"conflicting matchers specified"]) } syn = Some(new); }
                    b'A' => o.after = context(), b'B' => o.before = context(), b'C' => around = context(),
                    b'e' => keys_add(&mut keys, arg, b""),
                    b'f' => {
                        let mut t = vec![];
                        let r = if arg == b"-" { sys::read_all(0, &mut t) } else { sys::read_file(arg).map(|v| t = v) };
                        if let Err(e) = r { die(&[arg, b": ", &sys::strerr(e)]) }
                        // An empty file holds no patterns.
                        if t.is_empty() { keys.get_or_insert_with(Vec::new); } else { if t.last() == Some(&b'\n') { t.pop(); } keys_add(&mut keys, &t, arg); }
                    }
                    b'i' | b'y' => mode.icase = true, b'v' => o.invert = true, b'w' => if whole == Whole::No { whole = Whole::Word }, b'x' => whole = Whole::Line, b'z' => o.eol = 0,
                    b's' => o.silent = true, b'c' => o.count = true, b'l' => o.list = List::With, b'L' => o.list = List::Without, b'q' => o.quiet = true, b'o' => o.only = true,
                    b'm' => o.max = match number(arg) { Some(n) => if n < 0 { usize::MAX } else { n as usize }, None => die(&[b"invalid max count"]) },
                    b'b' => o.bytes = true, b'n' => o.nums = true, b'H' => o.names = Some(true), b'h' => o.names = Some(false), b'T' => o.tab = true, b'Z' => o.null = true,
                    b'a' => o.bin = Bin::Text, b'I' => o.bin = Bin::Skip, b'U' | b'u' | b'J' => {}
                    b'r' => { recurse = true; follow = false; } b'R' => { recurse = true; follow = true; }
                    b'd' => match arg { b"read" => (recurse, skip_dirs) = (false, false), b"skip" => (recurse, skip_dirs) = (false, true), b"recurse" => (recurse, skip_dirs) = (true, false), _ => { say(&[b"invalid argument '", arg, b"' for '--directories'\nValid arguments are:\n  - 'read'\n  - 'recurse'\n  - 'skip'"]); usage() } },
                    b'D' => match arg { b"read" => rules.devices = Some(true), b"skip" => rules.devices = Some(false), _ => die(&[b"unknown devices method"]) },
                    b'V' => { let _ = sys::write_all(1, concat!("grep (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU grep 3.12\n").as_bytes()); return 0; }
                    _ => { say(&[b"invalid option -- '", &[c], b"'"]); usage() }
                },
                Include => rules.add(arg, true), Exclude => rules.add(arg, false),
                ExcludeFrom => match sys::read_file(arg) { Ok(t) => for l in t.split(|&c| c == b'\n') { if !l.is_empty() { rules.add(l, false) } }, Err(e) => die(&[arg, b": ", &sys::strerr(e)]) },
                ExcludeDir => rules.dirs.push(Rules::pat(match arg { [d @ .., b'/'] if !d.is_empty() => d, d => d })),
                Label => o.label = arg, LineBuffered => o.flush = true, NoIgnoreCase => mode.icase = false,
                BinaryFiles => o.bin = match arg { b"binary" => Bin::Report, b"text" => Bin::Text, b"without-match" => Bin::Skip, _ => die(&[b"unknown binary-files type"]) },
                Sep => o.sep = Some(arg.to_vec()), NoSep => o.sep = None,
                Color => color = match arg { b"always" | b"yes" | b"force" => true, b"never" | b"no" | b"none" => false, b"" | b"auto" | b"tty" | b"if-tty" => sys::isatty(1) == 1 && env(b"TERM").map_or(false, |t| t != b"dumb"), _ => { let _ = sys::write_all(1, HELP.as_bytes()); return 2; } },
                Help => { let _ = sys::write_all(1, HELP.as_bytes()); return 0; }
                IgnoreFiles => rules.git = true, Nothing => {}
            }
        }
    }
    o.before = o.before.or(around);
    o.after = o.after.or(around);
    let keys = match keys { Some(k) => k, None => { if files.is_empty() { usage() } [files.remove(0), b"\n"].concat() } };
    if color { o.color = Some(Colors::new()); }

    // Patterns end at newlines, and one given twice counts once.
    let mut pats: Vec<&[u8]> = if keys.is_empty() { vec![] } else { keys[..keys.len() - 1].split(|&c| c == b'\n').collect() };
    if pats.len() > 1 { let mut seen = alloc::collections::BTreeSet::new(); pats.retain(|p| seen.insert(*p)); }
    if (o.max == 0 || pats.is_empty() && !o.invert || o.invert && whole == Whole::No && pats == [b""]) && o.list != List::Without { return 1; }
    let mut syn = syn.unwrap_or(Syn::Bre);
    if syn == Syn::Perl && pats.len() > 1 { die(&[b"the -P option only supports a single pattern"]) }
    // No pattern matches nothing, like one that no line can contain.
    let eol = [o.eol];
    if pats.is_empty() { syn = Syn::Fixed; pats.push(&eol); }
    let re = match Regex::any(&pats, mode, syn, whole) {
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
    for w in &re.warn { say(&[b"warning: ", w.as_bytes()]); }

    let out = sys::do_fstat(1);
    let null = out.map_or(false, |s| s.mode & sys::S_IFMT == 0o020000 && s.rdev == 0x103);
    if let Some(s) = out { if s.mode & sys::S_IFMT == sys::S_IFREG { o.stdout = Some((s.dev, s.ino)); } }
    o.stop = o.quiet || o.list != List::No || null;
    o.flush |= out.map_or(false, |s| s.mode & sys::S_IFMT == 0o020000) && !null;
    let dot = files.is_empty() && recurse;
    if files.is_empty() { files.push(if recurse { b"." } else { b"-" }); }
    o.names = Some(o.names.unwrap_or(files.len() > 1 || recurse && sys::is_dir(files[0])));
    let scan = Scan::new(re, o.eol);
    Box::leak(Box::new(walk::Walk::new(o, rules, recurse, follow, skip_dirs, dot, thread::cpus()))).run(Searcher::new(scan), &files)
}
