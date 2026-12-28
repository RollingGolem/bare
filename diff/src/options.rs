use super::*;
use bare::{pattern::Pat, regex::{Mode, Regex, Syn, Whole}};

const HELP: &[u8] = b"Usage: diff [OPTION]... FILE1 FILE2
Compare lines of files or the contents of directories. Use - for standard input.

  -q, --brief                 report only whether inputs differ
  -s, --report-identical-files  report equal inputs too
  -u, -U N, --unified[=N]     unified patch with N lines of context (default 3)
  -c, -C N, --context[=N]     separate old and new context
  -p, --show-c-function       show the nearest preceding C function
  -F, --show-function-line=RE  find headings by pattern
  -L, --label=NAME            replace a file name and timestamp (up to twice)
  -y, --side-by-side          show two columns
  -W, --width=N               page width (default 130)
      --left-column           show common lines once
      --suppress-common-lines omit common lines
  -e, --ed                    write commands for ed
  -n, --rcs                   write RCS changes
  -D, --ifdef=NAME            merge with preprocessor directives
      --line-format=FMT       format each line (%L with or %l without newline)
      --TYPE-line-format=FMT  format old, new or unchanged lines
      --TYPE-group-format=FMT format those or changed groups (%<, %>, %=)
  -r, --recursive             descend into common subdirectories
  -N, --new-file              compare missing files as empty
      --unidirectional-new-file  do this only for missing first files
      --no-dereference        compare symbolic links themselves
      --ignore-file-name-case match names regardless of case
  -x, --exclude=GLOB          skip matching names
  -X, --exclude-from=FILE     read exclusions, one per line
  -S, --starting-file=NAME    start at NAME when comparing directories
      --from-file=FILE        compare FILE to each operand
      --to-file=FILE          compare each operand to FILE
  -i, --ignore-case           ignore differences in case
  -w, --ignore-all-space      ignore white space
  -b, --ignore-space-change   ignore changes in amounts of white space
  -Z, --ignore-trailing-space ignore white space at line ends
  -E, --ignore-tab-expansion  compare tabs as spaces
  -B, --ignore-blank-lines    skip entirely blank changes
  -I, --ignore-matching-lines=RE  skip changes matching RE throughout
  -a, --text                  compare binary inputs as text
      --strip-trailing-cr     treat CRLF as LF
  -t, --expand-tabs           write spaces for tabs
  -T, --initial-tab           use a tab after the change marker
      --tabsize=N             set tab stops (default 8)
      --suppress-blank-empty  omit added blanks on empty lines
  -l, --paginate              page through pr
  -d, --minimal               look for the shortest edit script
      --horizon-lines=N       retain N common lines at each end during search
      --speed-large-files     optimize for scattered changes
      --color[=WHEN]          color output (never, always, auto)
      --palette=PALETTE       set colors
  -v, --version               show version
      --help                  show this help

Exit status is 0 for identical inputs, 1 for differences, 2 for trouble.
";

const HELP_OPT: u32 = 256;
const TAB: u32 = 257;
const STRIP: u32 = 258;
const NORMAL: u32 = 259;
const LEFT: u32 = 260;
const SKIP: u32 = 261;
const ASSIST: u32 = 262;
const BLANK: u32 = 263;
const NOFOLLOW: u32 = 264;
const NOCASE: u32 = 265;
const CASE: u32 = 266;
const FROM: u32 = 267;
const TO: u32 = 268;
const HORIZON: u32 = 269;
const COLOR: u32 = 270;
const PALETTE: u32 = 271;
const BINARY: u32 = 272;
const INHIBIT: u32 = 273;
const NODIR: u32 = 274;
const OLD: u32 = 275;
const NEW: u32 = 276;
const SAME: u32 = 277;
const BOTH: u32 = 278;
const OLD_LINE: u32 = 279;
const NEW_LINE: u32 = 280;
const SAME_LINE: u32 = 281;
const ALL_LINE: u32 = 282;
const PROGRAM: u32 = 283;
const TTY: u32 = 284;

const LONG: &[Long] = &[
    Long("binary", BINARY, 0), Long("brief", b'q' as u32, 0),
    Long("changed-group-format", BOTH, 1), Long("color", COLOR, 2), Long("context", b'c' as u32, 2),
    Long("ed", b'e' as u32, 0), Long("exclude", b'x' as u32, 1), Long("exclude-from", b'X' as u32, 1),
    Long("expand-tabs", b't' as u32, 0), Long("forward-ed", b'f' as u32, 0), Long("from-file", FROM, 1),
    Long("help", HELP_OPT, 0), Long("horizon-lines", HORIZON, 1), Long("ifdef", b'D' as u32, 1),
    Long("ignore-all-space", b'w' as u32, 0), Long("ignore-blank-lines", b'B' as u32, 0),
    Long("ignore-case", b'i' as u32, 0), Long("ignore-file-name-case", NOCASE, 0),
    Long("ignore-matching-lines", b'I' as u32, 1), Long("ignore-space-change", b'b' as u32, 0),
    Long("ignore-tab-expansion", b'E' as u32, 0), Long("ignore-trailing-space", b'Z' as u32, 0),
    Long("inhibit-hunk-merge", INHIBIT, 0), Long("initial-tab", b'T' as u32, 0),
    Long("label", b'L' as u32, 1), Long("left-column", LEFT, 0), Long("line-format", ALL_LINE, 1),
    Long("minimal", b'd' as u32, 0), Long("new-file", b'N' as u32, 0), Long("new-group-format", NEW, 1),
    Long("new-line-format", NEW_LINE, 1), Long("no-dereference", NOFOLLOW, 0),
    Long("no-ignore-file-name-case", CASE, 0), Long("normal", NORMAL, 0), Long("old-group-format", OLD, 1),
    Long("old-line-format", OLD_LINE, 1), Long("paginate", b'l' as u32, 0), Long("palette", PALETTE, 1),
    Long("rcs", b'n' as u32, 0), Long("recursive", b'r' as u32, 0), Long("report-identical-files", b's' as u32, 0),
    Long("sdiff-merge-assist", ASSIST, 0), Long("show-c-function", b'p' as u32, 0),
    Long("show-function-line", b'F' as u32, 1), Long("side-by-side", b'y' as u32, 0),
    Long("speed-large-files", b'H' as u32, 0), Long("starting-file", b'S' as u32, 1),
    Long("strip-trailing-cr", STRIP, 0), Long("suppress-blank-empty", BLANK, 0), Long("suppress-common-lines", SKIP, 0),
    Long("tabsize", TAB, 1), Long("text", b'a' as u32, 0), Long("to-file", TO, 1),
    Long("unchanged-group-format", SAME, 1), Long("unchanged-line-format", SAME_LINE, 1),
    Long("unidirectional-new-file", b'P' as u32, 0), Long("unified", b'u' as u32, 2),
    Long("version", b'v' as u32, 0), Long("width", b'W' as u32, 1),
    Long("-no-directory", NODIR, 0), Long("-presume-output-tty", TTY, 0),
];

#[derive(PartialEq, Clone, Copy, Default)]
pub enum Layout { #[default] Normal, Unified, Context, Side, Ed, Forward, Rcs, Format }
use Layout::*;

#[derive(Default)]
pub struct Diff {
    pub rules: Rules, pub brief: bool, pub report: bool, pub text: bool, pub strip: bool,
    pub blank: bool, pub ignore: Option<Box<Regex>>, pub heading: Option<Box<Regex>>,
    pub style: Layout, pub context: usize, pub width: usize,
    pub left: bool, pub skip: bool, pub assist: bool, pub initial: bool, pub expand: bool, pub suppress: bool,
    pub labels: Vec<Arg>, pub color: [Bytes; 5], pub group: [Option<Bytes>; 4], pub line: [Option<Arg>; 3],
    pub recursive: bool, pub nofollow: bool, pub nodir: bool, pub new: [bool; 2], pub nocase: bool,
    pub exclude: Vec<Pat>, pub start: Option<Arg>, pub switches: Bytes,
    pub roots: Option<[Bytes; 2]>, pub used_stdin: bool,
}
impl Diff {
    pub fn full(&self) -> bool { !self.brief && (self.style == Format || self.style == Side && (!self.skip || self.assist)) }
    pub fn exact(&self) -> bool { !self.strip && !self.blank && self.ignore.is_none() && self.rules.plain() }
}

fn number(s: &[u8], name: &[u8], allow_zero: bool) -> usize {
    let v = s.trim_ascii_start();
    let digits = match v { [b'+' | b'-', tail @ ..] => tail, _ => v };
    let invalid = || bad(&[b"invalid ", name, b" ", &q(s)]);
    if !s.is_empty() && digits.is_empty() { invalid(); }
    let mut n = 0usize;
    for &b in digits {
        if !b.is_ascii_digit() { invalid(); }
        n = n.saturating_mul(10).saturating_add((b - b'0') as usize);
    }
    if n == 0 && !allow_zero || n != 0 && v.starts_with(b"-") || name == b"tabsize" && n > i64::MAX as usize - 3 { invalid(); }
    n.min(usize::MAX / 16)
}
fn set<T: AsRef<[u8]>>(slot: &mut Option<T>, name: &[u8], val: T) {
    if slot.as_ref().is_some_and(|prev| prev.as_ref() != val.as_ref()) {
        bad(&[b"conflicting ", name, b" option value ", &q(val.as_ref())]);
    }
    *slot = Some(val);
}
fn regex(p: &[Arg]) -> Option<Box<Regex>> {
    if p.is_empty() { return None; }
    let mode = Mode { utf8: locale::cur(0).utf8, coll: if locale::cur(1).iso { locale::Coll::Iso } else { locale::Coll::Code }, icase: false };
    match Regex::any(p, mode, Syn::Bre, Whole::No) {
        Ok(re) => Some(Box::new(re)),
        Err(errors) => { let (i, msg) = errors[0]; cli::die(2, &[&shell(p[i]), b": ", msg.as_bytes()]); }
    }
}

// fnmatch folds literal letters, but not [:upper:] and [:lower:]. In
// the C locale character classes also exclude bytes above ASCII.
fn exclude(mut p: &[u8], nocase: bool) -> Pat {
    let utf8 = locale::cur(0).utf8;
    if utf8 && !nocase || sys::find(p, b"[:").is_none() { return Pat::name(p, nocase); }
    let mut expanded = vec![];
    let mut sensitive = false;
    while let Some(i) = sys::find(p, b"[:") {
        let Some(j) = sys::find(&p[i + 2..], b":]") else { break; };
        expanded.extend(&p[..i]);
        let end = i + j + 4;
        let class = locale::class(&p[i + 2..end - 2]);
        sensitive |= matches!(class, Some(locale::UPPER | locale::LOWER));
        if let Some(k) = class.filter(|_| !utf8) {
            for c in 1..128u8 {
                if !locale::is(k, c as u32) { continue; }
                if b"[]\\-!^".contains(&c) { expanded.push(b'\\'); }
                expanded.push(c);
            }
        } else { expanded.extend(&p[i..end]); }
        p = &p[end..];
    }
    expanded.extend(p);
    let mut pat = Pat::name(&expanded, nocase && !sensitive);
    if nocase && sensitive {
        for t in &mut pat.toks {
            let bare::pattern::Tok::Ch(c) = *t else { continue; };
            let (lo, hi) = (locale::lower(c), locale::upper(c));
            if lo == hi || !utf8 && c >= 128 { continue; }
            let mut set = vec![b'['];
            for x in [lo, hi] { locale::push_utf8(&mut set, x); }
            set.push(b']');
            *t = Pat::name(&set, false).toks.pop().unwrap();
        }
    }
    pat
}

pub fn diff(args: &[Arg]) -> i32 {
    let mut d = Diff { width: 130, rules: Rules { tab: 8, ..Rules::default() }, ..Diff::default() };
    let mut opt = Options::new(args, b"CDFILSUWXx", b"", LONG, usage);
    let (mut from, mut to, mut explicit) = (None, None, None);
    let (mut hd, mut ignore, mut files) = (vec![], vec![], vec![]);
    let (mut color, mut palette, mut cfunc, mut tty) = (Some(false), &b""[..], false, false);
    let (mut digits, mut digit, mut plain_context, mut counted) = (None, false, false, false);
    while let Some((c, a)) = opt.next() {
        let choose = |style| {
            if explicit.is_some_and(|s| s != style) { bad(&[b"conflicting output style options"]); }
            Some(style)
        };
        let arg = a.unwrap_or_default();
        match c {
            HELP_OPT => {
                if sys::write_all(1, HELP).is_err() { cli::die(2, &[b"write failed"]); }
                return 0;
            }
            NORMAL => explicit = choose(Normal),
            LEFT => d.left = true, SKIP => d.skip = true,
            ASSIST => { explicit = choose(Side); d.assist = true; }
            NODIR => d.nodir = true, NOFOLLOW => d.nofollow = true,
            CASE | NOCASE => d.nocase = c == NOCASE,
            INHIBIT | BINARY => (), TTY => tty = true,
            STRIP => d.strip = true, BLANK => d.suppress = true,
            TAB => d.rules.tab = number(arg, b"tabsize", false),
            HORIZON => d.rules.horizon = number(arg, b"horizon length", true),
            FROM => set(&mut from, b"--from-file", arg), TO => set(&mut to, b"--to-file", arg),
            COLOR => color = match a {
                Some(b"always") => Some(true),
                Some(b"never") => Some(false),
                None | Some(b"auto") => None,
                _ => bad(&[b"invalid color ", &q(arg)]),
            },
            PALETTE => palette = arg,
            OLD..=ALL_LINE => {
                explicit = choose(Format);
                let name = [b"--", LONG.iter().find(|x| x.1 == c).unwrap().0.as_bytes()].concat();
                if c < OLD_LINE { set(&mut d.group[(c - OLD) as usize], &name, arg.to_vec()); }
                else { for k in 0..3 { if c == ALL_LINE || c == OLD_LINE + k { set(&mut d.line[k as usize], &name, arg); } } }
            }
            _ => match c as u8 {
                b'v' => return about(), b'l' => cli::original(args), b'h' => (),
                b'q' => d.brief = true, b's' => d.report = true,
                b'c' | b'C' | b'u' | b'U' => {
                    explicit = choose(if matches!(c as u8, b'u' | b'U') { Unified } else { Context });
                    if a.is_some() { counted = true; d.context = d.context.max(number(arg, b"context length", true)); }
                    else { plain_context = true; }
                }
                b'0'..=b'9' => digits = Some(((if digit { digits.unwrap_or(0usize) } else { 0 }) * 10 + (c as u8 - b'0') as usize).min(usize::MAX / 16)),
                b'e' => explicit = choose(Ed), b'f' => explicit = choose(Forward), b'n' => explicit = choose(Rcs),
                b'y' => explicit = choose(Side), b'W' => d.width = number(arg, b"width", false),
                b'p' => { cfunc = true; hd.push(b"^[[:alpha:]_$]" as Arg); }
                b'F' => hd.push(arg),
                b'L' => { if d.labels.len() == 2 { cli::die(2, &[b"too many file label options"]); } d.labels.push(arg); }
                b't' => d.expand = true, b'T' => d.initial = true,
                b'r' => d.recursive = true, b'N' => d.new = [true; 2], b'P' => d.new[0] = true,
                b'x' => d.exclude.push(exclude(arg, d.nocase)), b'X' => files.push((arg, d.nocase)),
                b'S' => set(&mut d.start, b"-S", arg),
                b'i' => d.rules.case = true, b'E' => d.rules.tabs = true, b'Z' => d.rules.trim = true,
                b'b' => d.rules.spaces = true, b'w' => d.rules.all = true,
                b'B' => d.blank = true, b'I' => ignore.push(arg), b'a' => d.text = true,
                b'd' => d.rules.minimal = true, b'H' => d.rules.speed = true,
                b'D' => {
                    explicit = choose(Format);
                    let groups = [
                        [b"#ifndef ", arg, b"\n%<#endif /* ! ", arg, b" */\n"].concat(),
                        [b"#ifdef ", arg, b"\n%>#endif /* ", arg, b" */\n"].concat(),
                        b"%=".to_vec(),
                        [b"#ifndef ", arg, b"\n%<#else /* ", arg, b" */\n%>#endif /* ", arg, b" */\n"].concat(),
                    ];
                    for (slot, g) in d.group.iter_mut().zip(groups) { set(slot, b"-D", g); }
                }
                _ => opt.invalid(c),
            }
        }
        digit = c < 256 && (c as u8).is_ascii_digit();
    }
    if from.is_some() && to.is_some() { cli::die(2, &[b"--from-file and --to-file both specified"]); }
    let names = opt.free;
    d.style = explicit.unwrap_or(if cfunc { Context } else { Normal });
    d.rules.tabs &= !(d.rules.trim || d.rules.spaces || d.rules.all);
    if matches!(d.style, Unified | Context) {
        d.context = d.context.max(digits.unwrap_or(0));
        if (plain_context || explicit.is_none()) && (counted || digits.is_none()) { d.context = d.context.max(3); }
        d.rules.horizon = d.rules.horizon.max(d.context);
    }
    d.ignore = regex(&ignore);
    d.heading = regex(&hd);
    for (name, nocase) in files {
        let text = if name == b"-" { let mut v = vec![]; sys::read_all(0, &mut v).map(|()| v) } else { sys::read_file(name) };
        let v = match text { Ok(v) => v, Err(e) => cli::die(2, &[name, b": ", &sys::strerr(e)]) };
        for p in v.split(|&b| b == b'\n').map(trim).filter(|p| !p.is_empty()) {
            d.exclude.push(exclude(&p[..rt::memchr(p, 0).unwrap_or(p.len())], nocase));
        }
    }
    if color.unwrap_or_else(|| (tty || unsafe { sys::isatty(1) != 0 }) && rt::getenv(b"TERM") != Some(b"dumb")) { d.color = colors(palette); }
    if from.is_none() && to.is_none() { operands(args, &names, 2, 2); }
    // Recursive headers repeat the switches in command-line order.
    let mut free = names.iter().peekable();
    for &arg in &args[1..] {
        if free.peek().is_some_and(|v| core::ptr::eq(**v, arg)) { free.next(); continue; }
        d.switches.push(b' ');
        quote(arg, super::Style::ShellEscape, &mut d.switches);
    }
    let mut out = Out::default();
    let result = if let Some(f) = from.or(to) {
        let mut status = 0;
        if names.len() > 1 { d.roots = Some(Default::default()); }
        for n in names { status = status.max(d.compare(if from.is_some() { [f, n] } else { [n, f] }, &mut out)); }
        status
    } else { d.compare([names[0], names[1]], &mut out) };
    out.flush();
    result
}

fn colors(palette: &[u8]) -> [Bytes; 5] {
    let mut codes = [b"31" as &[u8], b"32", b"36", b"1", b"0", b"\x1b[", b"m", b""].map(<[u8]>::to_vec);
    let mut s = palette;
    'palette: while !s.is_empty() {
        if s[0] == b':' { s = &s[1..]; continue; }
        let Some(&b'=') = s.get(2) else { break };
        let entry = s;
        let Some(k) = [b"de", b"ad", b"ln", b"hd", b"rs", b"lc", b"rc", b"ec"].iter().position(|&key| key == &s[..2]) else {
            cli::say(&[b"unrecognized prefix: ", &s[..2]]); break;
        };
        s = &s[3..];
        codes[k].clear();
        while let Some((&c, tail)) = s.split_first() {
            s = tail;
            if c == b':' { break; }
            if c == b'\\' && s.is_empty() || c == b'^' && !matches!(s.first(), Some(b'?'..=b'~')) {
                cli::say(&[b"unrecognized prefix: ", &entry[..2]]);
                s = entry;
                break 'palette;
            }
            let byte = if c == b'\\' {
                let x = s[0]; s = &s[1..];
                match x {
                    b'a' => 7, b'b' => 8, b'e' => 27, b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9, b'v' => 11, b'_' => 32, b'?' => 127,
                    b'0'..=b'7' | b'x' | b'X' => {
                        let base = if x.is_ascii_digit() { 8 } else { 16 };
                        let mut n = if base == 8 { x - b'0' } else { 0 };
                        while let Some(d) = s.first().and_then(|&b| (b as char).to_digit(base)) {
                            n = n.wrapping_mul(base as u8).wrapping_add(d as u8); s = &s[1..];
                        }
                        n
                    }
                    _ => x,
                }
            } else if c == b'^' {
                let x = s[0];
                if x == b'?' { 127 } else { s = &s[1..]; x & 31 }
            } else { c };
            codes[k].push(byte);
        }
    }
    if !s.is_empty() { cli::say(&[b"unparsable value for --palette"]); return Default::default(); }
    core::array::from_fn(|i| [&codes[5][..], &codes[i], &codes[6]].concat())
}

const SIDE: &[Long] = &[
    Long("diff-program", PROGRAM, 1), Long("expand-tabs", b't' as u32, 0), Long("help", HELP_OPT, 0),
    Long("ignore-all-space", b'W' as u32, 0), Long("ignore-blank-lines", b'B' as u32, 0),
    Long("ignore-case", b'i' as u32, 0), Long("ignore-matching-lines", b'I' as u32, 1),
    Long("ignore-space-change", b'b' as u32, 0), Long("ignore-tab-expansion", b'E' as u32, 0),
    Long("ignore-trailing-space", b'Z' as u32, 0), Long("left-column", b'l' as u32, 0), Long("minimal", b'd' as u32, 0),
    Long("output", b'o' as u32, 1), Long("speed-large-files", b'H' as u32, 0), Long("strip-trailing-cr", STRIP, 0),
    Long("suppress-common-lines", b's' as u32, 0), Long("tabsize", TAB, 1), Long("text", b'a' as u32, 0),
    Long("version", b'v' as u32, 0), Long("width", b'w' as u32, 1),
];
const SIDE_HELP: &[u8] = b"Usage: sdiff [OPTION]... FILE1 FILE2
Compare files in two columns. Use - for standard input.

  -o, --output=FILE           merge interactively into FILE
  -w, --width=N               set output width (default 130)
  -l, --left-column           show common lines once
  -s, --suppress-common-lines omit common lines
  -W, --ignore-all-space      ignore white space
  -i -E -Z -b -B -I RE -a -t -d -H --tabsize=N --strip-trailing-cr  as in diff
      --diff-program=PROGRAM  use PROGRAM for comparisons
  -v, --version               show version
      --help                  show this help
";

// sdiff translates switches before asking diff for the two columns.
pub fn sdiff(args: &[Arg]) -> i32 {
    let mut opt = Options::new(args, b"Iow", b"", SIDE, usage);
    let mut words: Vec<Arg> = vec![b"diff"];
    let mut skip = false;
    while let Some((c, a)) = opt.next() {
        let word: Arg = match c {
            HELP_OPT => { write(SIDE_HELP); return 0; }
            PROGRAM => cli::original(args),
            STRIP => b"--strip-trailing-cr", TAB => b"--tabsize",
            _ => match c as u8 {
                b'o' => cli::original(args), b'v' => return about(),
                b'i' => b"-i", b'E' => b"-E", b'Z' => b"-Z", b'b' => b"-b", b'W' => b"-w",
                b'B' => b"-B", b'I' => b"-I", b'a' => b"-a", b'w' => b"-W", b'l' => b"--left-column",
                b't' => b"-t", b'd' => b"-d", b'H' => b"-H", b's' => { skip = true; continue; }
                _ => opt.invalid(c),
            },
        };
        words.push(word);
        words.extend(a);
    }
    operands(args, &opt.free, 2, 2);
    if skip { words.push(b"--suppress-common-lines"); }
    words.push(b"-y");
    words.push(b"--");
    words.extend(opt.free);
    cli::set_name(b"diff");
    diff(&words)
}
