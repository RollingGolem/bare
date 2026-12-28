#![forbid(unsafe_code)]
//! Non-interactive file searches.
#![no_std]
#[macro_use] extern crate alloc;

mod glob;
mod ignore;
mod pattern;
mod walk;

use bare::{cli, fs, prelude::*, rt, sys};
use glob::Glob;
use pattern::{Mode, Patterns};

type Arg = &'static [u8];

#[derive(Default)]
struct Options {
    roots: Vec<Arg>, base: Option<Arg>, absolute: bool, full: bool, follow: bool, xdev: bool,
    hidden: bool, no_ignore: bool, no_vcs: bool, no_parents: bool, no_repo: bool, exclude: Vec<Glob>,
    types: u16, executable: bool, empty: bool, extensions: Vec<Arg>, size: Option<(u64, u64)>, prune: bool,
    markers: Vec<Vec<u8>>, format: Option<Arg>,
    min: usize, max: usize, quiet: bool, null: bool, strip: bool, separator: Option<Arg>, threads: usize,
}

fn number(s: &[u8]) -> Option<usize> {
    core::str::from_utf8(s).ok()?.parse().ok()
}

fn size(s: &[u8], bounds: &mut Option<(u64, u64)>) -> Option<()> {
    let amount = match s { [b'+' | b'-', tail @ ..] => tail, _ => s };
    let k = amount.iter().position(|c| !c.is_ascii_digit())?;
    let unit = amount[k..].to_ascii_lowercase();
    let factor = if unit == b"b" { 1 } else {
        let unit = unit.strip_suffix(b"b").unwrap_or(&unit);
        let power = 1 + rt::memchr(b"kmgt", *unit.first()?)?;
        let base: u64 = match &unit[1..] { b"" => 1000, b"i" => 1024, _ => return None };
        base.pow(power as u32)
    };
    let n = (number(&amount[..k])? as u64).checked_mul(factor)?;
    let (min, max) = bounds.get_or_insert((0, u64::MAX));
    if s[0] != b'-' { *min = (*min).max(n); }
    if s[0] != b'+' { *max = (*max).min(n); }
    Some(())
}

fn parse(args: &[Arg]) -> Option<(Options, Patterns)> {
    let mut o = Options { max: usize::MAX, threads: 4, ..Default::default() };
    let mut mode = Mode::Regex;
    let (mut case, mut strip, mut color) = (None, None, &b"auto"[..]);
    let (mut glob, mut depth, mut unrestricted) = (false, None, false);
    let (mut hidden, mut ignore) = (None, None);
    let (mut positional, mut more) = (vec![], vec![]);
    let mut words = args.iter().copied().skip(1);
    while let Some(word) = words.next() {
        if word == b"--" { positional.extend(words); break; }
        if word.len() < 2 || word[0] != b'-' { positional.push(word); continue; }
        let long = word[1] == b'-';
        let mut rest = &word[1 + long as usize..];
        while !rest.is_empty() {
            let (key, mut value) = if long {
                let key = rest;
                rest = &[];
                rt::memchr(key, b'=').map_or((key, None), |k| (&key[..k], Some(&key[k + 1..])))
            } else {
                let (key, tail) = rest.split_at(1);
                rest = tail;
                (key, None)
            };
            if long && key.len() <= 1 { return None; }
            let mut arg = || {
                if let Some(s) = value.take() { return Some(s); }
                if !rest.is_empty() {
                    let s = core::mem::take(&mut rest);
                    return Some(s.strip_prefix(b"=").unwrap_or(s));
                }
                words.next().filter(|s| !s.starts_with(b"-") || *s == b"-" || matches!(key, b"S" | b"size"))
            };
            match key {
                b"H" | b"hidden" => hidden = Some(true),
                b"no-hidden" => hidden = Some(false),
                b"I" | b"no-ignore" => ignore = Some(false),
                b"ignore" => ignore = Some(true),
                b"no-ignore-vcs" => o.no_vcs = true,
                b"ignore-vcs" => o.no_vcs = false,
                b"no-ignore-parent" => o.no_parents = true,
                b"ignore-parent" => o.no_parents = false,
                b"no-require-git" => o.no_repo = true,
                b"require-git" => o.no_repo = false,
                b"u" | b"unrestricted" => unrestricted = true,
                b"s" | b"case-sensitive" => case = Some(false),
                b"i" | b"ignore-case" => case = Some(true),
                b"g" | b"glob" => glob = true,
                b"regex" => glob = false,
                b"F" | b"fixed-strings" if mode != Mode::Exact => mode = Mode::Fixed,
                b"exact" if mode != Mode::Fixed => mode = Mode::Exact,
                b"and" => more.push(arg()?),
                b"a" | b"absolute-path" => o.absolute = true,
                b"relative-path" => o.absolute = false,
                b"L" | b"follow" => o.follow = true,
                b"no-follow" => o.follow = false,
                b"p" | b"full-path" => o.full = true,
                b"0" | b"print0" => o.null = true,
                b"q" | b"quiet" | b"has-results" => o.quiet = true,
                b"d" | b"max-depth" | b"min-depth" | b"exact-depth" => {
                    let exact = key == b"exact-depth";
                    if depth.replace(exact).is_some_and(|prev| prev != exact) { return None; }
                    let n = number(arg()?)?;
                    if exact || key == b"min-depth" { o.min = n; }
                    if key != b"min-depth" { o.max = n; }
                }
                b"E" | b"exclude" => o.exclude.push(Glob::exclude(arg()?)?),
                b"prune" => o.prune = true,
                b"ignore-contain" => {
                    let marker = arg()?;
                    if marker.is_empty() || marker.contains(&b'/') { return None; }
                    o.markers.push(sys::cstr(marker));
                }
                b"S" | b"size" => size(arg()?, &mut o.size)?,
                b"format" => o.format = Some(arg()?),
                b"one-file-system" => o.xdev = true,
                b"e" | b"extension" => {
                    let ext = arg()?;
                    let ext = &ext[ext.iter().take_while(|&&c| c == b'.').count()..];
                    o.extensions.push(ext);
                }
                b"t" | b"type" => o.types |= 1 << match arg()? {
                    b"f" | b"file" => 8, b"d" | b"dir" | b"directory" => 4, b"l" | b"symlink" => 10,
                    b"s" | b"socket" => 12, b"p" | b"pipe" => 1, b"b" | b"block-device" => 6, b"c" | b"char-device" => 2,
                    b"e" | b"empty" => { o.empty = true; continue; }
                    b"x" | b"executable" => { o.executable = true; 8 }
                    _ => return None,
                },
                b"j" | b"threads" => {
                    o.threads = number(arg()?)?;
                    if !(1..=64).contains(&o.threads) { return None; }
                }
                b"C" | b"base-directory" => o.base = Some(arg()?),
                b"search-path" => o.roots.push(arg()?),
                b"path-separator" => o.separator = Some(arg()?),
                b"strip-cwd-prefix" => strip = Some(value.take().unwrap_or(b"always")),
                b"c" | b"color" => color = arg()?,
                _ => return None,
            }
            if value.is_some() { return None; }
        }
    }
    o.hidden = hidden.unwrap_or(unrestricted);
    o.no_ignore = !ignore.unwrap_or(!unrestricted);
    if o.separator.is_some_and(|s| s.len() > 64 || o.format.is_some()) || o.format.is_some_and(|s| s.len() > 256 || rt::memmem(s, b"{{{").is_some() || rt::memmem(s, b"}}}").is_some()) { return None; }
    if !matches!(color, b"never" | b"auto") || !o.quiet && color == b"auto" && sys::isatty(1) != 0 { return None; }
    if glob {
        if mode != Mode::Regex { return None; }
        mode = Mode::Glob;
    }
    if o.empty && o.types & ((1 << 8) | (1 << 4)) == 0 { o.types |= (1 << 8) | (1 << 4); }

    if positional.len() > 1 {
        if !o.roots.is_empty() { return None; }
        o.roots.extend_from_slice(&positional[1..]);
    }
    if o.base == Some(b"") || o.roots.iter().any(|r| r.is_empty()) || !o.roots.is_empty() && strip.is_some() { return None; }
    o.strip = o.roots.is_empty() && match strip {
        Some(b"always") => true, Some(b"never") => false, Some(b"auto") | None => !o.null, _ => return None,
    };
    if o.roots.is_empty() { o.roots.push(b"./"); }
    if o.quiet { o.threads = 1; }
    if let Some(&pattern) = positional.first() { more.insert(0, pattern); }
    let patterns = Patterns::new(&more, mode, case, &o, !positional.is_empty())?;
    Some((o, patterns))
}

fn search(args: &[Arg]) -> Option<i32> {
    if fs::privileged() || args.len() > 256 || args.iter().any(|a| a.len() >= 4096 || core::str::from_utf8(a).is_err()) { return None; }
    if (0..=2).any(|fd| sys::do_fstat(fd).is_none()) { return None; }
    if matches!(args.get(1..), Some([b"-V" | b"--version"])) {
        sys::set_signal(sys::SIGPIPE, sys::SIG_IGN);
        let _ = sys::write_all(1, b"fd 10.5.2\n");
        return Some(0);
    }
    let (o, patterns) = parse(args)?;
    ignore::environment(&o)?;
    walk::run(o, patterns)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    search(args).unwrap_or_else(|| cli::original(args))
}
