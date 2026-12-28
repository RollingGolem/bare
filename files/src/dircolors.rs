use crate::*;
use bare::{cli::{Long, Options}, pattern::Pat};

// GNU's default configuration, also printed verbatim by -p.
const DEFAULT: &[u8] = include_bytes!("dircolors.default");
const LONG: &[Long] = &[
    Long("sh", 98, 0), Long("bourne-shell", 98, 0), Long("csh", 99, 0), Long("c-shell", 99, 0),
    Long("print-database", 112, 0), Long("print-ls-colors", 258, 0), Long("help", 256, 0), Long("version", 257, 0),
];

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut o = Options::new(args, b"", b"", LONG, usage1);
    let (mut db, mut show, mut csh) = (false, false, None);
    while let Some((c, _)) = o.next() {
        match c {
            98 | 99 => csh = Some(c == 99),
            112 => db = true,
            258 => show = true,
            256 => {
                cli::write(b"Usage: dircolors [OPTION]... [FILE]\nSet LS_COLORS from FILE, - for standard input, or the default database.\n  -b, --sh, --bourne-shell   Bourne shell commands\n  -c, --csh, --c-shell       C shell commands\n  -p, --print-database       default configuration\n      --print-ls-colors      display the colors\n");
                return 0;
            }
            257 => return about(),
            _ => o.invalid(c),
        }
    }
    if db && show { say(&[b"options --print-database and --print-ls-colors are mutually exclusive"]); usage1() }
    if (db || show) && csh.is_some() { say(&[b"the options to output non shell syntax,\nand to select a shell syntax are mutually exclusive"]); usage1() }
    if let Some(f) = o.free.get(!db as usize) {
        say(&[b"extra operand ", &cli::quote(f), if db { b"\nfile operands cannot be combined with --print-database (-p)" } else { b"" }]);
        usage1()
    }
    if db { cli::write(DEFAULT); return 0; }
    let csh = csh.unwrap_or_else(|| {
        if show { return false; }
        let shell = rt::getenv(b"SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| die(1, &[b"no SHELL environment variable, and no shell type option given"]));
        matches!(cli::base(shell), b"csh" | b"tcsh")
    });
    let mut file = vec![];
    let data = if let Some(f) = o.free.first() {
        let fd = open(f).unwrap_or_else(|e| die(1, &[&prefix(f), b": ", &sys::strerr(e)]));
        if let Err(e) = sys::read_all(fd, &mut file) { die(1, &[&prefix(f), b": read error: ", &sys::strerr(e)]); }
        close(fd);
        &file[..]
    } else { DEFAULT };
    let term = rt::getenv(b"TERM").unwrap_or(b"");
    let color = rt::getenv(b"COLORTERM").unwrap_or(b"");
    let (mut filter, mut accept, mut global, mut bad) = (false, true, true, false);
    let mut out = vec![];
    if !show { out.extend_from_slice(if csh { b"setenv LS_COLORS '" } else { b"LS_COLORS='" }); }
    for (i, line) in data.split(|&b| b == b'\n').enumerate() {
        let line = line.split(|&b| b == 0).next().unwrap().trim_ascii();
        if line.is_empty() || line[0] == b'#' { continue; }
        let k = line.iter().position(u8::is_ascii_whitespace).unwrap_or(line.len());
        let key = &line[..k];
        let value = line[k..].split(|&b| b == b'#').next().unwrap().trim_ascii();
        let mut error = |s: &[u8]| {
            let name = o.free.first().map_or_else(Vec::new, |f| prefix(f));
            say(&[&name, b":", (i + 1).to_string().as_bytes(), b": ", s]);
            bad = true;
        };
        if value.is_empty() { error(b"invalid line;  missing second token"); continue; }
        if key.eq_ignore_ascii_case(b"TERM") || key.eq_ignore_ascii_case(b"COLORTERM") {
            global = false;
            let s = if key.len() == 4 { term } else { color };
            accept = filter && accept || if value.iter().any(|b| b"*?[\\".contains(b)) { Pat::name(value, false).matches(s) } else { value == s };
            filter = true;
            continue;
        }
        filter = false;
        if !accept { continue; }
        let key = if matches!(key[0], b'.' | b'*') { key } else {
            match &key.to_ascii_uppercase()[..] {
                b"COLOR" | b"OPTIONS" | b"EIGHTBIT" => continue,
                b"NORMAL" => b"no", b"FILE" => b"fi", b"RESET" => b"rs", b"DIR" => b"di",
                b"LINK" | b"LNK" | b"SYMLINK" => b"ln", b"MULTIHARDLINK" => b"mh",
                b"FIFO" | b"PIPE" => b"pi", b"SOCK" => b"so", b"DOOR" => b"do",
                b"BLK" | b"BLOCK" => b"bd", b"CHAR" | b"CHR" => b"cd", b"ORPHAN" => b"or", b"MISSING" => b"mi",
                b"SETUID" => b"su", b"SETGID" => b"sg", b"CAPABILITY" => b"ca", b"EXEC" => b"ex",
                b"STICKY_OTHER_WRITABLE" => b"tw", b"OTHER_WRITABLE" => b"ow", b"STICKY" => b"st",
                b"LEFT" | b"LEFTCODE" => b"lc", b"RIGHT" | b"RIGHTCODE" => b"rc", b"END" | b"ENDCODE" => b"ec", b"CLRTOEOL" => b"cl",
                _ => { if !global { error(&[b"unrecognized keyword ", key].concat()); } continue; }
            }
        };
        if show {
            out.extend(b"\x1b["); out.extend(value); out.push(b'm');
            if key[0] == b'.' { out.push(b'*'); }
            out.extend(key); out.push(b'\t'); out.extend(value); out.extend(b"\x1b[0m\n");
        } else {
            if key[0] == b'.' { out.push(b'*'); }
            escape(&mut out, key); out.push(b'='); escape(&mut out, value); out.push(b':');
        }
    }
    if bad { return 1; }
    if !show { out.extend_from_slice(if csh { b"'\n" } else { b"';\nexport LS_COLORS\n" }); }
    cli::write(&out);
    0
}

fn escape(out: &mut Vec<u8>, s: &[u8]) {
    let mut quoted = false;
    for &c in s {
        if !quoted && matches!(c, b':' | b'=') { out.push(b'\\'); }
        if c == b'\'' { out.extend(b"'\\''"); } else { out.push(c); }
        quoted = !quoted && matches!(c, b'\\' | b'^');
    }
}
