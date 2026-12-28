// rg: ripgrep's options.
use crate::{ignore::{Filter, Globs, Rules}, search::{Bin, List, Opts, Searcher}, show::{elapsed, Encoding, Link, Paint, Rg}, walk};
use bare::{cli::{self, say, Long, Options}, locale::{self, Coll}, prelude::*, regex::{Mode, Regex, Syn, Whole}, rt, scan::Scan, sys, thread};
use core::sync::atomic::Ordering::Relaxed;

const HELP: &str = include_str!("rg.txt");
fn die(m: &[&[u8]]) -> ! { cli::die(2, m) }
fn usage() -> ! { cli::exit(2) }
const fn l(c: u8) -> u32 { c as u32 }
/// Options without a letter, numbered by their place here. "no-" undoes; those that take a value have a 1.
const WORDS: &[(&str, u8)] = &[
    ("auto-hybrid-regex", 0), ("no-auto-hybrid-regex", 0), ("binary", 0), ("no-binary", 0), ("block-buffered", 0), ("no-block-buffered", 0), ("no-byte-offset", 0), ("color", 1), ("colors", 1), ("column", 0), ("no-column", 0), ("no-config", 0), ("context-separator", 1), ("no-context-separator", 0),
    ("count-matches", 0), ("crlf", 0), ("no-crlf", 0), ("debug", 0), ("dfa-size-limit", 1), ("no-encoding", 0), ("engine", 1), ("field-context-separator", 1), ("field-match-separator", 1), ("files", 0), ("files-without-match", 0), ("no-fixed-strings", 0), ("no-follow", 0), ("generate", 1), ("glob-case-insensitive", 0), ("no-glob-case-insensitive", 0),
    ("heading", 0), ("no-heading", 0), ("no-hidden", 0), ("hostname-bin", 1), ("hyperlink-format", 1), ("iglob", 1), ("ignore-file", 1), ("ignore-file-case-insensitive", 0), ("no-ignore-file-case-insensitive", 0), ("include-zero", 0), ("no-include-zero", 0), ("no-invert-match", 0), ("json", 0), ("no-json", 0), ("line-buffered", 0), ("no-line-buffered", 0),
    ("max-columns-preview", 0), ("no-max-columns-preview", 0), ("max-filesize", 1), ("mmap", 0), ("no-mmap", 0), ("no-multiline", 0), ("multiline-dotall", 0), ("no-multiline-dotall", 0), ("no-ignore", 0), ("ignore", 0), ("no-ignore-dot", 0), ("ignore-dot", 0), ("no-ignore-exclude", 0), ("ignore-exclude", 0), ("no-ignore-files", 0), ("ignore-files", 0), ("no-ignore-global", 0), ("ignore-global", 0),
    ("no-ignore-messages", 0), ("ignore-messages", 0), ("no-ignore-parent", 0), ("ignore-parent", 0), ("no-ignore-vcs", 0), ("ignore-vcs", 0), ("no-messages", 0), ("messages", 0), ("no-pcre2-unicode", 0), ("pcre2-unicode", 0), ("no-require-git", 0), ("require-git", 0), ("no-unicode", 0), ("unicode", 0), ("null-data", 0), ("one-file-system", 0), ("no-one-file-system", 0),
    ("passthru", 0), ("passthrough", 0), ("path-separator", 1), ("no-pcre2", 0), ("pcre2-version", 0), ("pre", 1), ("no-pre", 0), ("pre-glob", 1), ("regex-size-limit", 1), ("no-search-zip", 0), ("sort", 1), ("sortr", 1), ("sort-files", 0), ("no-sort-files", 0), ("stats", 0), ("no-stats", 0), ("stop-on-nonmatch", 0), ("no-text", 0), ("trace", 0), ("trim", 0), ("no-trim", 0), ("type-add", 1), ("type-clear", 1), ("type-list", 0), ("vimgrep", 0),
];
const LETTERS: &[Long] = &[
    Long("after-context", l(b'A'), 1), Long("before-context", l(b'B'), 1), Long("byte-offset", l(b'b'), 0), Long("case-sensitive", l(b's'), 0), Long("context", l(b'C'), 1), Long("count", l(b'c'), 0), Long("encoding", l(b'E'), 1), Long("file", l(b'f'), 1), Long("files-with-matches", l(b'l'), 0), Long("fixed-strings", l(b'F'), 0), Long("follow", l(b'L'), 0), Long("glob", l(b'g'), 1), Long("help", 256, 0), Long("hidden", l(b'.'), 0),
    Long("ignore-case", l(b'i'), 0), Long("invert-match", l(b'v'), 0), Long("line-number", l(b'n'), 0), Long("no-line-number", l(b'N'), 0), Long("line-regexp", l(b'x'), 0), Long("max-columns", l(b'M'), 1), Long("max-count", l(b'm'), 1), Long("max-depth", l(b'd'), 1), Long("maxdepth", l(b'd'), 1), Long("multiline", l(b'U'), 0), Long("no-filename", l(b'I'), 0), Long("null", l(b'0'), 0), Long("only-matching", l(b'o'), 0), Long("pcre2", l(b'P'), 0), Long("pretty", l(b'p'), 0),
    Long("quiet", l(b'q'), 0), Long("regexp", l(b'e'), 1), Long("replace", l(b'r'), 1), Long("search-zip", l(b'z'), 0), Long("smart-case", l(b'S'), 0), Long("text", l(b'a'), 0), Long("threads", l(b'j'), 1), Long("type", l(b't'), 1), Long("type-not", l(b'T'), 1), Long("unrestricted", l(b'u'), 0), Long("version", 257, 0), Long("with-filename", l(b'H'), 0), Long("word-regexp", l(b'w'), 0),
];
const ENCODINGS: &[(&str, &str)] = &[("latin1", "WINDOWS-1252"), ("iso-8859-1", "WINDOWS-1252"), ("windows-1252", "WINDOWS-1252"), ("cp1252", "WINDOWS-1252"), ("ascii", "WINDOWS-1252"), ("us-ascii", "WINDOWS-1252"), ("l1", "WINDOWS-1252"), ("iso-8859-2", "ISO-8859-2"), ("latin2", "ISO-8859-2"), ("iso-8859-3", "ISO-8859-3"), ("latin3", "ISO-8859-3"), ("iso-8859-4", "ISO-8859-4"), ("latin4", "ISO-8859-4"), ("iso-8859-5", "ISO-8859-5"), ("cyrillic", "ISO-8859-5"), ("iso-8859-6", "ISO-8859-6"), ("arabic", "ISO-8859-6"), ("iso-8859-7", "ISO-8859-7"), ("greek", "ISO-8859-7"), ("iso-8859-8", "ISO-8859-8"), ("hebrew", "ISO-8859-8"), ("iso-8859-10", "ISO-8859-10"), ("latin6", "ISO-8859-10"), ("iso-8859-13", "ISO-8859-13"), ("iso-8859-14", "ISO-8859-14"), ("iso-8859-15", "ISO-8859-15"), ("latin9", "ISO-8859-15"), ("iso-8859-16", "ISO-8859-16"),
    ("windows-1250", "WINDOWS-1250"), ("cp1250", "WINDOWS-1250"), ("windows-1251", "WINDOWS-1251"), ("cp1251", "WINDOWS-1251"), ("windows-1253", "WINDOWS-1253"), ("cp1253", "WINDOWS-1253"), ("windows-1254", "WINDOWS-1254"), ("cp1254", "WINDOWS-1254"), ("latin5", "WINDOWS-1254"), ("iso-8859-9", "WINDOWS-1254"), ("windows-1255", "WINDOWS-1255"), ("cp1255", "WINDOWS-1255"), ("windows-1256", "WINDOWS-1256"), ("cp1256", "WINDOWS-1256"), ("windows-1257", "WINDOWS-1257"), ("cp1257", "WINDOWS-1257"), ("windows-1258", "WINDOWS-1258"), ("cp1258", "WINDOWS-1258"), ("windows-874", "WINDOWS-874"), ("tis-620", "WINDOWS-874"), ("iso-8859-11", "WINDOWS-874"), ("koi8-r", "KOI8-R"), ("koi8", "KOI8-R"), ("koi8-u", "KOI8-U"), ("ibm866", "IBM866"), ("cp866", "IBM866"), ("866", "IBM866"), ("macintosh", "MACINTOSH"), ("mac", "MACINTOSH"), ("x-mac-cyrillic", "MAC-CYRILLIC"),
    ("gbk", "GB18030"), ("gb2312", "GB18030"), ("chinese", "GB18030"), ("x-gbk", "GB18030"), ("gb18030", "GB18030"), ("big5", "BIG5-HKSCS"), ("big5-hkscs", "BIG5-HKSCS"), ("cn-big5", "BIG5-HKSCS"), ("euc-jp", "EUC-JP"), ("x-euc-jp", "EUC-JP"), ("iso-2022-jp", "ISO-2022-JP"), ("shift_jis", "CP932"), ("shift-jis", "CP932"), ("sjis", "CP932"), ("ms932", "CP932"), ("ms_kanji", "CP932"), ("windows-31j", "CP932"), ("x-sjis", "CP932"), ("euc-kr", "UHC"), ("korean", "UHC"), ("ks_c_5601-1987", "UHC"), ("windows-949", "UHC")];
const LINKS: &[(&str, &str)] = &[("none", ""), ("", ""), ("default", "file://{host}{path}"), ("file", "file://{host}{path}"), ("cursor", "cursor://file{path}:{line}:{column}"), ("grep+", "grep+://{path}:{line}"), ("kitty", "file://{host}{path}#{line}"), ("macvim", "mvim://open?url=file://{path}&line={line}&column={column}"), ("textmate", "txmt://open?url=file://{path}&line={line}&column={column}"), ("vscode", "vscode://file{path}:{line}:{column}"), ("vscode-insiders", "vscode-insiders://file{path}:{line}:{column}"), ("vscodium", "vscodium://file{path}:{line}:{column}")];

fn option(c: u32) -> Vec<u8> { if c < 256 { vec![b'-', c as u8] } else { [b"--", WORDS[c as usize - 300].0.as_bytes()].concat() } }
fn number(c: u32, a: &[u8]) -> usize {
    if a.is_empty() || !a.iter().all(|c| c.is_ascii_digit()) { die(&[b"error parsing flag ", &option(c), b": value is not a valid number: ", if a.is_empty() { b"cannot parse integer from empty string" } else { b"invalid digit found in string" }]) }
    a.iter().fold(0usize, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as usize))
}
/// \n, \t, \x7F and so on in separators.
fn unescape(s: &[u8]) -> Vec<u8> {
    let (mut o, mut i) = (vec![], 0);
    while i < s.len() {
        if s[i] == b'\\' && i + 1 < s.len() {
            i += 2;
            match s[i - 1] {
                b'n' => o.push(b'\n'), b't' => o.push(9), b'r' => o.push(13), b'0' => o.push(0), b'\\' => o.push(b'\\'),
                b'x' => match s.get(i..i + 2).and_then(|h| core::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) { Some(c) => { o.push(c); i += 2; } None => o.extend(b"\\x") },
                c => o.extend([b'\\', c]),
            }
        } else { o.push(s[i]); i += 1; }
    }
    o
}
/// TYPE:fg:COLOR and the like, in order.
fn paints(specs: &[&[u8]]) -> Paint {
    #[derive(Default, Clone)]
    struct Spec { fg: Option<Vec<u8>>, bg: Option<Vec<u8>>, bold: bool, intense: bool, under: bool, italic: bool }
    const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
    let c = |n: usize| Some(NAMES[n].as_bytes().to_vec());
    let mut s = [Spec { fg: c(5), ..Default::default() }, Spec { fg: c(2), ..Default::default() }, Spec::default(), Spec { fg: c(1), bold: true, ..Default::default() }, Spec::default()];
    for x in specs {
        let p: Vec<&[u8]> = x.split(|c| *c == b':').collect();
        let bad = || -> ! { die(&[b"error parsing flag --colors: invalid color spec format: '", x, b"'. Valid format is '(path|line|column|match|highlight):(fg|bg|style):(value)'."]) };
        if p.len() < 2 { bad() }
        let k = match &p[0].to_ascii_lowercase()[..] { b"path" => 0, b"line" => 1, b"column" => 2, b"match" => 3, b"highlight" => 4, _ => die(&[b"error parsing flag --colors: unrecognized output type '", p[0], b"'. Choose from: path, line, column, match, highlight."]) };
        if p[1] == b"none" { s[k] = Spec::default(); continue; }
        if p.len() < 3 { bad() }
        let v = p[2].to_ascii_lowercase();
        match p[1] {
            b"fg" | b"bg" => {
                let n = |t: &[u8]| { let t = core::str::from_utf8(t).ok()?; if let Some(h) = t.strip_prefix("0x") { u8::from_str_radix(h, 16).ok() } else { t.parse().ok() } };
                let l: Option<Vec<u8>> = v.split(|c| *c == b',').map(n).collect();
                let color = if NAMES.iter().any(|n| n.as_bytes() == v) { v.clone() } else { match l.as_deref() { Some([a]) => format!("8;5;{}", a).into_bytes(), Some([a, b, c]) => format!("8;2;{};{};{}", a, b, c).into_bytes(), _ => die(&[b"error parsing flag --colors: unrecognized color name '", p[2], b"'. Choose from: black, blue, green, red, cyan, magenta, yellow, white"]) } };
                if p[1] == b"fg" { s[k].fg = Some(color); } else { s[k].bg = Some(color); }
            }
            b"style" => match &v[..] { b"bold" => s[k].bold = true, b"nobold" => s[k].bold = false, b"intense" => s[k].intense = true, b"nointense" => s[k].intense = false, b"underline" => s[k].under = true, b"nounderline" => s[k].under = false, b"italic" => s[k].italic = true, b"noitalic" => s[k].italic = false, _ => die(&[b"error parsing flag --colors: unrecognized style attribute '", p[2], b"'. Choose from: nobold, bold, nointense, intense, nounderline, underline, noitalic, italic."]) },
            _ => die(&[b"error parsing flag --colors: unrecognized spec type '", p[1], b"'. Choose from: fg, bg, style, none."]),
        }
    }
    Paint(s.map(|s| {
        let mut o = vec![];
        for (on, c) in [(s.bold, "1"), (s.italic, "3"), (s.under, "4")] { if on { o.extend(format!("\x1b[{}m", c).bytes()); } }
        for (v, base) in [(&s.fg, '3'), (&s.bg, '4')] {
            let Some(v) = v else { continue };
            match NAMES.iter().position(|n| n.as_bytes() == &v[..]) { Some(n) if s.intense => o.extend(format!("\x1b[{}8;5;{}m", base, n + 8).bytes()), Some(n) => o.extend(format!("\x1b[{}{}m", base, n).bytes()), None => { o.extend(format!("\x1b[{}", base).bytes()); o.extend_from_slice(v); o.push(b'm'); } }
        }
        o
    }))
}
/// For -S: whether a pattern has letters, and capitals among them. What follows a backslash is no letter.
fn capitals(p: &[u8], fixed: bool) -> (bool, bool) {
    let (mut any, mut up, mut i) = (false, false, 0);
    while i < p.len() {
        if p[i] == b'\\' && !fixed {
            i += 2;
            if matches!(p.get(i - 1), Some(b'p' | b'P' | b'x' | b'u')) { if p.get(i) == Some(&b'{') { while i < p.len() && p[i] != b'}' { i += 1; } } i += 1; }
            continue;
        }
        if !fixed && p[i..].starts_with(b"[:") { if let Some(k) = sys::find(&p[i..], b":]") { i += k + 2; continue; } }
        let (c, n) = locale::decode(p, i, true);
        any |= !(c < 128 && !(c as u8).is_ascii_alphanumeric() && !fixed);
        up |= locale::lower(c) != c;
        i += n;
    }
    (any, up)
}
fn escape(p: &[u8]) -> Vec<u8> { p.iter().flat_map(|&c| if c < 128 && !c.is_ascii_alphanumeric() && c != b'_' && c > 32 { vec![b'\\', c] } else { vec![c] }).collect() }

pub fn main(args: &[&'static [u8]]) -> i32 {
    // It never depends on the locale.
    for k in 0..3 { locale::set(k, b"C.UTF-8"); }
    let start = sys::now(1);
    let env = |n: &[u8]| rt::getenv(n).filter(|v| !v.is_empty());
    let tty = unsafe { sys::isatty(1) } == 1;
    let mut args = args.to_vec();
    if let Some(f) = env(b"RIPGREP_CONFIG_PATH").filter(|_| !args.contains(&&b"--no-config"[..])) {
        match sys::read_file(f) {
            Ok(t) => { let t: &'static [u8] = t.leak(); let more: Vec<&'static [u8]> = t.split(|c| *c == b'\n').map(|l| l.trim_ascii()).filter(|l| !l.is_empty() && l[0] != b'#').collect(); args.splice(1..1, more); }
            Err(e) => say(&[b"failed to read the file specified in RIPGREP_CONFIG_PATH: ", f, b": ", &sys::strerr(e), format!(" (os error {})", e).as_bytes()]),
        }
    }
    let mut o = Opts { invert: false, count: false, list: List::No, quiet: false, only: false, match_eol: false, names: None, nums: tty, bytes: false, null: false, tab: false, before: None, after: None, max: usize::MAX, sep: Some(b"--".to_vec()), color: None, bin: Bin::Report, eol: b'\n', flush: false, silent: false, label: b"<stdin>", utf8: true, stop: false, stdout: None, rg: None };
    let mut g = Rg { heading: tty, column: false, each: false, replace: None, matches: false, zero: false, limit: usize::MAX, preview: false, trim: false, pass: false, json: false, stats: false, multi: false, halt: false, files: false, sep: b":".to_vec(), dash: b"-".to_vec(), slash: None, paint: None, link: None, encoding: Encoding::Auto, pre: None, pre_globs: Globs::default(), zip: false, binary: false, depth: usize::MAX, one_fs: false, max_size: usize::MAX, order: 1 };
    let mut f = Filter { dot: true, vcs: true, exclude: true, parents: true, need_git: true, ..Default::default() };
    let (mut global, mut use_files, mut ignore_files): (bool, bool, Vec<&[u8]>) = (true, true, vec![]);
    let (mut icase, mut smart, mut fixed, mut whole, mut perl, mut unicode, mut dotall, mut crlf) = (false, false, false, Whole::No, false, true, false, false);
    let (mut pats, mut color, mut specs, mut around, mut nums, mut follow, mut loose) = (None::<Vec<Vec<u8>>>, 0u8, vec![], None, None, false, 0);
    let (mut link, mut host, mut threads, mut types, mut sort, mut globs, mut any_case, mut type_list) = (None::<Vec<u8>>, None, 0, vec![], None, vec![], false, false);
    let words: Vec<Long> = LETTERS.iter().map(|w| Long(w.0, w.1, w.2)).chain(WORDS.iter().enumerate().map(|(i, w)| Long(w.0, 300 + i as u32, w.1))).collect();
    let mut p = Options::new(&args, b"ABCEMTdefgjmrt", b"", &words, usage);
    p.exact = true;
    p.strict = false;
    let (mut in_use, mut about) = (false, "");
    let choice = |c: u32, a: &[u8]| -> ! { die(&[b"error parsing flag ", &option(c), b": choice '", a, b"' is unrecognized"]) };
    while let Some((c, a)) = p.next() {
        let a = a.unwrap_or(b"");
        if c < 256 {
            match c as u8 {
                b'A' => { o.after = Some(number(c, a)); g.pass = false; } b'B' => { o.before = Some(number(c, a)); g.pass = false; } b'C' => { around = Some(number(c, a)); g.pass = false; }
                b'b' => o.bytes = true, b's' => (icase, smart) = (false, false), b'i' => (icase, smart) = (true, false), b'S' => (icase, smart) = (false, true), b'c' => { o.count = true; g.matches = false; o.list = List::No; g.json = false; g.files = false; }
                b'l' => { o.list = List::With; o.count = false; g.json = false; g.files = false; } b'F' => fixed = true, b'L' => follow = true, b'g' => globs.push((a, false)), b'.' => f.hidden = true, b'v' => o.invert = true, b'n' => nums = Some(true), b'N' => nums = Some(false), b'x' => whole = Whole::Line, b'w' => whole = Whole::Word,
                b'M' => g.limit = match number(c, a) { 0 => usize::MAX, n => n }, b'm' => o.max = number(c, a), b'd' => g.depth = number(c, a), b'U' => { g.multi = true; g.halt = false; } b'I' => o.names = Some(false), b'H' => o.names = Some(true), b'0' => o.null = true, b'o' => o.only = true, b'P' => perl = true,
                b'p' => { color = 1; g.heading = true; nums = Some(true); } b'q' => o.quiet = true, b'e' => pats.get_or_insert_with(Vec::new).push(a.to_vec()),
                b'f' => {
                    let t = if a == b"-" { in_use = true; let mut t = vec![]; sys::read_all(0, &mut t).map(|_| t) } else { sys::read_file(a) };
                    let mut t = t.unwrap_or_else(|e| die(&[a, b": ", &sys::strerr(e), format!(" (os error {})", e).as_bytes()]));
                    let v = pats.get_or_insert_with(Vec::new);
                    if t.last() == Some(&b'\n') { t.pop(); } else if t.is_empty() { continue; }
                    v.extend(t.split(|c| *c == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l).to_vec()));
                }
                b'r' => g.replace = Some(a.to_vec()), b'z' => { g.zip = true; g.pre = None; } b'a' => o.bin = Bin::Text, b'j' => threads = number(c, a), b't' => types.push((true, a)), b'T' => types.push((false, a)),
                b'u' => { loose += 1; match loose { 1 => (f.dot, f.vcs, f.exclude, global, f.parents) = (false, false, false, false, false), 2 => f.hidden = true, 3 => g.binary = true, _ => die(&[b"error parsing flag -u: flag can only be repeated up to 3 times"]) } }
                b'E' => { let e = a.to_ascii_lowercase(); g.encoding = match &e[..] { b"auto" => Encoding::Auto, b"none" => Encoding::Raw, b"utf-8" | b"utf8" | b"unicode-1-1-utf-8" => Encoding::Auto, b"utf-16" | b"utf-16le" | b"ucs-2" | b"unicode" | b"iso-10646-ucs-2" | b"csunicode" | b"unicodefeff" => Encoding::Utf16(false), b"utf-16be" | b"unicodefffe" => Encoding::Utf16(true), _ => Encoding::Other(ENCODINGS.iter().find(|x| x.0.as_bytes() == &e[..]).unwrap_or_else(|| die(&[b"error parsing flag -E: grep config error: unknown encoding: ", a])).1) }; }
                b'h' => about = HELP,
                b'V' => about = "ripgrep 15.2.0 (bare)\n",
                c => die(&[b"unrecognized flag -", &[c]]),
            }
            continue;
        }
        if c == 256 { about = HELP; continue; }
        if c == 257 { about = concat!("ripgrep 15.2.0 (bare)\n\nA stand-in for ripgrep, version ", env!("CARGO_PKG_VERSION"), " of bare.\n"); continue; }
        match WORDS[c as usize - 300].0 {
            "auto-hybrid-regex" | "no-auto-hybrid-regex" | "debug" | "trace" | "dfa-size-limit" | "regex-size-limit" | "mmap" | "no-mmap" | "no-ignore-messages" | "ignore-messages" | "no-config" => {}
            "no-pre" => g.pre = None,
            "binary" => { g.binary = true; o.bin = Bin::Report; } "no-binary" => g.binary = false, "block-buffered" | "no-line-buffered" => o.flush = false, "line-buffered" => o.flush = true, "no-block-buffered" => {} "no-byte-offset" => o.bytes = false,
            "color" => color = match a { b"always" | b"ansi" => 1, b"never" => 2, b"auto" => 0, _ => choice(c, a) }, "colors" => specs.push(a),
            "column" => g.column = true, "no-column" => g.column = false, "context-separator" => o.sep = Some(unescape(a)), "no-context-separator" => o.sep = None,
            "count-matches" => { o.count = true; g.matches = true; o.list = List::No; g.json = false; g.files = false; } "crlf" => { crlf = true; o.eol = b'\n'; } "no-crlf" => crlf = false, "no-encoding" => g.encoding = Encoding::Auto,
            "engine" => perl = match a { b"default" => false, b"pcre2" => true, b"auto" => false, _ => die(&[b"error parsing flag --engine: unrecognized regex engine '", a, b"'"]) }, "no-pcre2" => perl = false,
            "field-context-separator" => g.dash = unescape(a), "field-match-separator" => g.sep = unescape(a), "files" => g.files = true, "files-without-match" => { o.list = List::Without; o.count = false; g.json = false; g.files = false; }
            "no-fixed-strings" => fixed = false, "no-follow" => follow = false, "generate" => die(&[b"there are no manual and no completions to generate; see --help"]), "glob-case-insensitive" => any_case = true, "no-glob-case-insensitive" => any_case = false,
            "heading" => g.heading = true, "no-heading" => g.heading = false, "no-hidden" => f.hidden = false, "hostname-bin" => host = Some(a), "hyperlink-format" => link = Some(LINKS.iter().find(|x| x.0.as_bytes() == a).map_or(a.to_vec(), |x| x.1.as_bytes().to_vec())),
            "iglob" => globs.push((a, true)), "ignore-file" => ignore_files.push(a), "ignore-file-case-insensitive" => f.icase = true, "no-ignore-file-case-insensitive" => f.icase = false, "include-zero" => g.zero = true, "no-include-zero" => g.zero = false, "no-invert-match" => o.invert = false,
            "json" => { g.json = true; o.count = false; o.list = List::No; g.files = false; } "no-json" => g.json = false, "max-columns-preview" => g.preview = true, "no-max-columns-preview" => g.preview = false,
            "max-filesize" => {
                let k = a.iter().take_while(|c| c.is_ascii_digit()).count();
                let m = match &a[k..] { b"" => 0, b"K" => 10, b"M" => 20, b"G" => 30, _ => 99 };
                if k == 0 || m == 99 { die(&[b"error parsing flag --max-filesize: invalid size: invalid format for size '", a, b"', which should be a non-empty sequence of digits followed by an optional 'K', 'M' or 'G' suffix"]) }
                g.max_size = number(c, &a[..k]).saturating_mul(1 << m);
            }
            "no-multiline" => g.multi = false, "multiline-dotall" => dotall = true, "no-multiline-dotall" => dotall = false,
            "no-ignore" => (f.dot, f.vcs, f.exclude, global, f.parents) = (false, false, false, false, false), "ignore" => (f.dot, f.vcs, f.exclude, global, f.parents) = (true, true, true, true, true),
            "no-ignore-dot" => f.dot = false, "ignore-dot" => f.dot = true, "no-ignore-exclude" => f.exclude = false, "ignore-exclude" => f.exclude = true, "no-ignore-files" => use_files = false, "ignore-files" => use_files = true, "no-ignore-global" => global = false, "ignore-global" => global = true, "no-ignore-parent" => f.parents = false, "ignore-parent" => f.parents = true,
            "no-ignore-vcs" => (f.vcs, f.exclude, global) = (false, false, false), "ignore-vcs" => (f.vcs, f.exclude, global) = (true, true, true), "no-messages" => o.silent = true, "messages" => o.silent = false, "no-pcre2-unicode" | "no-unicode" => unicode = false, "pcre2-unicode" | "unicode" => unicode = true, "no-require-git" => f.need_git = false, "require-git" => f.need_git = true, "null-data" => { o.eol = 0; crlf = false; }
            "one-file-system" => g.one_fs = true, "no-one-file-system" => g.one_fs = false, "passthru" | "passthrough" => { g.pass = true; (o.before, o.after, around) = (None, None, None); }
            "path-separator" => { if a.len() > 1 { die(&[b"error parsing flag --path-separator: A path separator must be exactly one byte, but the given separator is ", a.len().to_string().as_bytes(), b" bytes: ", a, b"\nIn some shells on Windows '/' is automatically expanded. Use '//' instead."]) } g.slash = a.first().copied(); }
            "pcre2-version" => { cli::write(b"PCRE2 is not used; -P has its syntax.\n"); return 0; } "pre" => { g.pre = if a.is_empty() { None } else { Some(a.to_vec()) }; g.zip = false; } "pre-glob" => if let Err(e) = g.pre_globs.add(a, false) { die(&[b"error parsing glob '", a, b"': ", e.as_bytes()]) },
            "no-search-zip" => g.zip = false, n @ ("sort" | "sortr") => { sort = Some((match a { b"none" => 0, b"path" => 1, b"modified" => 2, b"accessed" => 3, b"created" => 4, _ => choice(c, a) }, n == "sortr")); } "sort-files" => sort = Some((1, false)), "no-sort-files" => sort = None,
            "stats" => g.stats = true, "no-stats" => g.stats = false, "stop-on-nonmatch" => { g.halt = true; g.multi = false; } "no-text" => o.bin = Bin::Report, "trim" => g.trim = true, "no-trim" => g.trim = false,
            "type-add" => if !f.types.define(a) { die(&[b"invalid definition (format is type:glob, e.g., html:*.html)"]) }, "type-clear" => { let n = a; f.types.table().retain(|t| t.0 != n); } "type-list" => type_list = true,
            "vimgrep" => { g.each = true; g.column = true; o.names = o.names.or(Some(true)); g.heading = false; color = if color == 0 { 2 } else { color }; }
            _ => {}
        }
    }
    if !about.is_empty() { cli::write(about.as_bytes()); return 0; }
    let mut files = core::mem::take(&mut p.free);
    if type_list { let mut t = vec![]; for x in f.types.table().iter() { t.extend_from_slice(&x.0); t.extend_from_slice(b": "); t.extend_from_slice(&x.1.join(&b", "[..])); t.push(b'\n'); } cli::write(&t); return 0; }
    if pats.is_none() && !g.files { if files.is_empty() { die(&[b"ripgrep requires at least one pattern to execute a search"]) } pats = Some(vec![files.remove(0).to_vec()]); }
    // Lines are patterns of their own unless matches may span them.
    let pats: Vec<Vec<u8>> = pats.unwrap_or_default().iter().flat_map(|p| p.split(|c| *c == b'\n' && !g.multi)).map(|p| p.to_vec()).collect();
    // What was asked for later wins, and some things rule out others.
    if g.each { g.heading = false; nums = nums.or(Some(true)); }
    o.nums = nums.unwrap_or(o.nums || g.column || g.json) && !(o.count || o.list != List::No);
    if o.count && o.only { g.matches = true; }
    if g.json { g.heading = false; o.bytes = false; g.replace = g.replace.take(); }
    if o.count && o.invert { g.matches = false; }
    let ctx = |v: Option<usize>| v.or(around).filter(|n| *n > 0);
    (o.before, o.after) = if g.pass { (None, None) } else { (ctx(o.before), ctx(o.after)) };
    let color = color == 1 || color == 0 && tty && !g.json && env(b"TERM").map_or(false, |t| t != b"dumb") && rt::getenv(b"NO_COLOR").is_none();
    if color && !g.json {
        g.paint = Some(paints(&specs));
        if let Some(l) = link.filter(|l| !l.is_empty()) {
            let mut b = [0u8; 256];
            unsafe { sys::gethostname(b.as_mut_ptr(), 256) };
            let _ = host;
            g.link = Some(Link { format: l, host: unsafe { sys::from_c(b.as_ptr()) }, cwd: [sys::cwd().unwrap_or_default(), b"/".to_vec()].concat() });
        }
    } else { paints(&specs); }

    // Where to look.
    if any_case { for x in &mut globs { x.1 = true; } }
    for (x, icase) in &globs { if let Err(e) = f.globs.add(x, *icase) { die(&[b"error parsing glob '", x, b"': ", e.as_bytes()]) } }
    for (only, t) in &types { if !f.types.pick(t, *only) { die(&[b"unrecognized file type: ", t]) } }
    if use_files { for x in &ignore_files { match sys::read_file(x) { Ok(t) => f.extra.push(Globs::read(&t, f.icase)), Err(e) => { if !o.silent { say(&[x, b": ", &sys::strerr(e), format!(" (os error {})", e).as_bytes()]) } } } } }
    if global { f.global = git_list(&env).map_or(Globs::default(), |t| Globs::read(&t, f.icase)); }
    f.cwd = sys::cwd().unwrap_or_default();
    f.cwd.push(b'/');
    let given = !files.is_empty();
    if !given {
        // Something to read on standard input goes before the working folder.
        let ready = sys::do_fstat(0).map_or(false, |s| matches!(s.mode & sys::S_IFMT, sys::S_IFREG | sys::S_IFIFO | 0o140000));
        files.push(if g.files || in_use || !ready { b"." } else { b"-" });
    }
    let one = files.len() == 1 && (files[0] == b"-" || !sys::is_dir(files[0]));
    o.names = Some(o.names.unwrap_or(!one));

    // What to look for.
    if o.max == 0 && !g.files || pats.is_empty() && !g.files && !o.invert { return 1; }
    if smart { let c = pats.iter().map(|p| capitals(p, fixed)).fold((false, false), |a, b| (a.0 | b.0, a.1 | b.1)); icase = c.0 && !c.1; }
    let mode = Mode { utf8: unicode, coll: Coll::Code, icase };
    let mut pats = pats;
    // Of plain texts the first given wins, not the longest; that only matters if one starts with another.
    let mut syn = if perl { Syn::Perl } else { Syn::Rust };
    if fixed { if pats.iter().enumerate().any(|(i, a)| pats[i + 1..].iter().any(|b| b.starts_with(a) && a.len() < b.len())) { for p in &mut pats { *p = escape(p); } } else { syn = Syn::Fixed; } }
    if !fixed && !g.multi && !perl { for p in &pats { if line_end(p) { die(&[b"the literal \"\\n\" is not allowed in a regex\n\nConsider enabling multiline mode with the --multiline flag (or -U for short).\nWhen multiline mode is enabled, new line characters can be matched."]) } } }
    if g.multi && dotall && !fixed { for p in &mut pats { *p = [b"(?s)", &p[..]].concat(); } }
    if crlf && !fixed { for p in &mut pats { *p = line_ends(p); } }
    if pats.is_empty() { pats.push(vec![]); }
    let views: Vec<&[u8]> = pats.iter().map(|p| &p[..]).collect();
    let mut re = Regex::any(&views, mode, syn, whole).unwrap_or_else(|bad| {
        for (i, e) in bad { say(&[b"regex parse error:\n    ", views[i], b"\nerror: ", e.as_bytes()]); }
        cli::exit(2)
    });
    // Without a line end in it, no match can span lines.
    if g.multi { re.lines(); }
    if let Some(s) = sys::do_fstat(1) { if s.mode & sys::S_IFMT == sys::S_IFREG { o.stdout = Some((s.dev, s.ino)); } }
    o.stop = (o.quiet || o.list != List::No) && !g.stats;
    if tty { o.flush = true; }
    if g.heading { o.sep = o.sep.take(); }
    g.order = if matches!(sort, Some((1, true))) { -1 } else { 1 };
    let by_time = sort.filter(|s| s.0 > 1);
    let (json, stats, names, quiet) = (g.json, g.stats, g.files, o.quiet);
    let hears = o.silent;
    o.rg = Some(g);
    let cpus = if threads > 0 { threads } else { thread::cpus() };
    let scan = Scan::new(re, o.eol);
    let mut rules = Rules::default();
    rules.filter = Some(f);
    let mut w = walk::Walk::new(o, rules, true, follow, false, !given, cpus);
    if by_time.is_some() { w.late = Some(thread::Lock::new(vec![])); }
    let w: &'static mut walk::Walk = Box::leak(Box::new(w));
    let ptr = w as *mut walk::Walk;
    let mut st = unsafe { &*ptr }.run(Searcher::new(scan.clone()), &files);
    if let Some((k, down)) = by_time {
        // The walk only made a list; now search it in order.
        let w = unsafe { &mut *ptr };
        let mut l: Vec<((i64, i64), Vec<u8>)> = w.late.take().unwrap().with(core::mem::take).into_iter().map(|p| { let s = sys::do_stat(&p, true); (s.map_or((0, 0), |s| match k { 2 => (s.mtime, s.mtimensec), 3 => (s.atime, s.atimensec), _ => (s.ctime, s.ctimensec) }), p) }).collect();
        l.sort_by(|a, b| a.0.cmp(&b.0));
        if down { l.reverse(); }
        w.walked = true;
        let v: Vec<&'static [u8]> = l.into_iter().map(|x| &*x.1.leak()).collect();
        if !v.is_empty() { st = unsafe { &*ptr }.run(Searcher::new(scan), &v).max(if st == 2 { 2 } else { 0 }); }
    }
    let w = unsafe { &*ptr };
    if !given && !names && !quiet && !hears && st == 1 && !w.any.load(Relaxed) { say(&[b"No files were searched, which means ripgrep probably applied a filter you didn't expect.\nRunning with --debug will show why files are being skipped."]); }
    if (stats || json) && !names {
        let s = w.stats.with(|s| *s);
        let now = sys::now(1);
        let total = ((now.sec - start.sec) * 1_000_000_000 + now.nsec - start.nsec) as u64;
        let ((a, b, h), (x, y, z)) = (elapsed(total), elapsed(s.nanos));
        cli::write(&if json { format!("{{\"data\":{{\"elapsed_total\":{{\"human\":\"{}s\",\"nanos\":{},\"secs\":{}}},\"stats\":{{\"bytes_printed\":{},\"bytes_searched\":{},\"elapsed\":{{\"human\":\"{}s\",\"nanos\":{},\"secs\":{}}},\"matched_lines\":{},\"matches\":{},\"searches\":{},\"searches_with_match\":{}}}}},\"type\":\"summary\"}}\n", h, b, a, s.printed, s.read, z, y, x, s.lines, s.matches, s.searches, s.with) } else { format!("\n{} matches\n{} matched lines\n{} files contained matches\n{} files searched\n{} bytes printed\n{} bytes searched\n{} seconds spent searching\n{} seconds total\n", s.matches, s.lines, s.with, s.searches, s.printed, s.read, z, h) }.into_bytes());
    }
    st
}
/// Whether \n is in a pattern, but for sets.
fn line_end(p: &[u8]) -> bool { let (mut i, mut set) = (0, false); while i < p.len() { match p[i] { b'\\' => { i += 1; if !set && p.get(i) == Some(&b'n') { return true; } } b'[' => set = true, b']' => set = false, _ => {} } i += 1; } false }
/// With --crlf, $ matches before \r\n too.
fn line_ends(p: &[u8]) -> Vec<u8> {
    let (mut o, mut i, mut set) = (vec![], 0, false);
    while i < p.len() {
        match p[i] { b'\\' if i + 1 < p.len() => { o.push(b'\\'); i += 1; } b'[' => set = true, b']' => set = false, b'$' if !set => { o.extend_from_slice(b"(?=\\r?$)(?<!\\r)"); i += 1; continue; } _ => {} }
        o.push(p[i]);
        i += 1;
    }
    o
}
/// The list of git's core.excludesFile, or of its usual place.
fn git_list(env: &dyn Fn(&[u8]) -> Option<&'static [u8]>) -> Option<Vec<u8>> {
    let home = env(b"HOME").unwrap_or(b"");
    let config = env(b"XDG_CONFIG_HOME").map_or([home, b"/.config"].concat(), |c| c.to_vec());
    for c in [[home, b"/.gitconfig"].concat(), [&config[..], b"/git/config"].concat()] {
        let Ok(t) = sys::read_file(&c) else { continue };
        let mut core = false;
        for l in t.split(|c| *c == b'\n').map(|l| l.trim_ascii()) {
            if l.first() == Some(&b'[') { core = l.to_ascii_lowercase().starts_with(b"[core]"); continue; }
            let Some(k) = sys::find_byte(l, b'=').filter(|_| core) else { continue };
            if !l[..k].trim_ascii().eq_ignore_ascii_case(b"excludesfile") { continue; }
            let v = l[k + 1..].trim_ascii();
            let v = v.strip_prefix(b"\"").and_then(|v| v.strip_suffix(b"\"")).unwrap_or(v);
            return sys::read_file(&match v.strip_prefix(b"~/") { Some(r) => [home, b"/", r].concat(), None => v.to_vec() }).ok();
        }
    }
    sys::read_file(&[&config[..], b"/git/ignore"].concat()).ok()
}
