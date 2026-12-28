use crate::*;
use bare::{cli::{Long, Options, Out}, locale, path::{self, Links, Require}};

const BASE: &[Long] = &[Long("multiple", 97, 0), Long("suffix", 115, 1), Long("zero", 122, 0), Long("help", 256, 0), Long("version", 257, 0)];
const PWD: &[Long] = &[Long("logical", 76, 0), Long("physical", 80, 0), Long("help", 256, 0), Long("version", 257, 0)];
const CHECK: &[Long] = &[Long("portability", 258, 0), Long("help", 256, 0), Long("version", 257, 0)];
const LINK: &[Long] = &[
    Long("canonicalize", 102, 0), Long("canonicalize-existing", 101, 0), Long("canonicalize-missing", 109, 0), Long("no-newline", 110, 0),
    Long("quiet", 113, 0), Long("silent", 115, 0), Long("verbose", 118, 0), Long("zero", 122, 0), Long("help", 256, 0), Long("version", 257, 0),
];
const REAL: &[Long] = &[
    Long("canonicalize", 69, 0), Long("canonicalize-existing", 101, 0), Long("canonicalize-missing", 109, 0), Long("logical", 76, 0),
    Long("physical", 80, 0), Long("quiet", 113, 0), Long("relative-to", 259, 1), Long("relative-base", 260, 1),
    Long("strip", 115, 0), Long("no-symlinks", 115, 0), Long("zero", 122, 0), Long("help", 256, 0), Long("version", 257, 0),
];

pub fn main(args: &[&'static [u8]]) -> i32 {
    let tool = cli::base(args[0]);
    let (long, flags, usage): (_, &[u8], &str) = match tool {
        b"basename" => (BASE, b"asz", "[-az] [-s SUFFIX] NAME...\nRemove leading directories and an optional suffix. A second NAME without -a or -s is a suffix."),
        b"dirname" => (&BASE[2..], b"z", "[-z] NAME...\nRemove the last component of each name."),
        b"pwd" => (PWD, b"LP", "[-L|-P]\nPrint the working directory. -L keeps a valid PWD, -P resolves symlinks."),
        b"pathchk" => (CHECK, b"pP", "[-pP] NAME...\nCheck names. -p checks portable characters and lengths. -P rejects empty names and leading dashes. --portability does both."),
        b"readlink" => (LINK, b"femnqsvz", "[-fem] [-nqsvz] FILE...\nPrint symlink targets or canonical names. Require all parents (-f), every component (-e), or none (-m). -v reports errors, -q and -s silence them, -n omits the delimiter."),
        _ => (REAL, b"EemLPqsz", "[-Eem] [-LPsqz] [--relative-to=DIR] [--relative-base=DIR] FILE...\nResolve paths physically (-P), logically (-L) or without following links (-s). Require all parents (-E), every component (-e), or none (-m). -q silences errors."),
    };
    let mut opt = Options::new(args, if tool == b"basename" { b"s" } else { b"" }, b"", long, usage1);
    let (mut multiple, mut suffix, mut zero, mut omit) = (false, None, false, false);
    let (mut portable, mut strict, mut logical) = (false, false, opt.strict);
    let mut quiet = tool == b"readlink" && !opt.strict;
    let mut raw = tool == b"readlink";
    let (mut require, mut links, mut from, mut root) = (Require::Parents, Links::Physical, None, None);
    while let Some((c, v)) = opt.next() {
        match c {
            256 => {
                cli::write(&[&b"Usage: "[..], tool, b" ", usage.as_bytes(), if flags.contains(&b'z') { b" -z ends each name with NUL." } else { b"" }, b"\n"].concat());
                return 0;
            }
            257 => return about(),
            258 => { portable = true; strict = true; }
            259 => from = v,
            260 => root = v,
            _ if !flags.contains(&(c as u8)) => opt.invalid(c),
            _ => match c as u8 {
                b'a' => multiple = true,
                b's' if tool == b"basename" => { multiple = true; suffix = v; }
                b'z' => zero = true,
                b'n' => omit = true,
                b'p' => portable = true,
                b'P' if tool == b"pathchk" => strict = true,
                b'L' | b'P' => { logical = c == 76; links = if logical { Links::Logical } else { Links::Physical }; }
                b's' if tool == b"realpath" => links = Links::Keep,
                b's' | b'q' | b'v' => quiet = c != 118 && (tool != b"readlink" || !opt.strict),
                _ => { raw = false; require = match c as u8 { b'e' => Require::All, b'm' => Require::None, _ => Require::Parents }; }
            }
        }
    }
    let mut files = &opt.free[..];
    if tool == b"pwd" {
        if !files.is_empty() { say(&[b"ignoring non-option arguments"]); }
        let pwd = rt::getenv(b"PWD").filter(|p| logical && p.starts_with(b"/") && !p.split(|&c| c == b'/').any(|x| matches!(x, b"." | b"..")))
            .filter(|p| sys::do_stat(p, true).zip(sys::do_stat(b".", true)).is_some_and(|(a,b)| (a.dev, a.ino) == (b.dev, b.ino)));
        let p = pwd.map(<[u8]>::to_vec).or_else(sys::cwd).unwrap_or_else(|| cli::original(args));
        cli::write(&[&p[..], b"\n"].concat());
        return 0;
    }
    if files.is_empty() { say(&[b"missing operand"]); usage1() }
    if tool == b"basename" && !multiple && files.len() > 1 {
        if files.len() > 2 { say(&[b"extra operand ", &cli::quote(files[2])]); usage1() }
        suffix = Some(files[1]);
        files = &files[..1];
    }
    if omit && files.len() > 1 { say(&[b"ignoring --no-newline with multiple arguments"]); omit = false; }
    let resolve_dir = |p: &[u8]| {
        let dir = path::resolve(p, require, links).unwrap_or_else(|e| die(1, &[&prefix(p), b": ", &sys::strerr(e)]));
        if require == Require::All && !sys::is_dir(&dir) { die(1, &[&prefix(p), b": Not a directory"]); }
        dir
    };
    let from = from.map(resolve_dir);
    let root = root.map(resolve_dir);
    let relative = from.as_ref().or(root.as_ref()).filter(|p| root.as_ref().is_none_or(|r| path::below(p, r)));
    let mut out = Out::new();
    let mut status = 0;
    for &f in files {
        match tool {
            b"pathchk" => { if !check(f, portable, strict) { status = 1; } continue; }
            b"dirname" => out.put(path::dir(f)),
            b"basename" => {
                let name = path::base(f);
                out.put(suffix.and_then(|s| name.strip_suffix(s)).filter(|p| !p.is_empty()).unwrap_or(name));
            }
            _ => {
                let p = if raw { path::readlink(f) } else { path::resolve(f, require, links) };
                match p {
                    Err(e) => { if !quiet { say(&[&prefix(f), b": ", &sys::strerr(e)]); } status = 1; continue; }
                    Ok(p) => match relative {
                        Some(d) if root.as_ref().is_none_or(|r| path::below(&p, r)) => out.put(&path::relative(&p, d)),
                        _ => out.put(&p),
                    }
                }
            }
        }
        if !omit { out.put(if zero { b"\0" } else { b"\n" }); }
    }
    out.flush();
    status
}

fn check(f: &[u8], portable: bool, strict: bool) -> bool {
    if f.is_empty() {
        if portable || strict { say(&[b"empty file name"]); } else { say(&[b"'': No such file or directory"]); }
        return false;
    }
    let parts = || f.split(|&b| b == b'/');
    if strict && parts().any(|p| p.starts_with(b"-")) { say(&[b"leading '-' in a component of file name ", &named(f)]); return false; }
    let (limit, component) = if portable {
        if let Some(i) = f.iter().position(|b| !b.is_ascii_alphanumeric() && !b"._-/".contains(b)) {
            let n = locale::decode(f, i, locale::cur(0).utf8).1;
            let q = cli::quote(&f[i..i+n]);
            say(&[b"non-portable character ", &q, b" in file name ", &named(f)]);
            return false;
        }
        (255, 14)
    } else {
        if sys::do_stat(f, false).is_some() { return true; }
        let e = sys::errno();
        if e != sys::ENOENT { say(&[&prefix(f), b": ", &sys::strerr(e)]); return false; }
        (4095, 255)
    };
    if f.len() > limit {
        say(&[format!("limit {limit} exceeded by length {} of file name ", f.len()).as_bytes(), &named(f)]);
        return false;
    }
    if let Some(p) = parts().find(|p| p.len() > component) {
        say(&[format!("limit {component} exceeded by length {} of file name component ", p.len()).as_bytes(), &cli::quote(p)]);
        return false;
    }
    true
}
