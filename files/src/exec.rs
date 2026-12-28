// The commands that run a program or inspect its environment or terminal.
use crate::*;
use bare::cli::{Long, Options};

mod env;
mod nohup;
mod signal;
mod stty;
mod timeout;

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];

pub fn main(args: &[&'static [u8]]) -> i32 {
    let run = command(cli::base(args[0])).or_else(|| command(file())).unwrap_or_else(|| cli::original(args));
    run(args)
}

fn command(name: &[u8]) -> Option<fn(Args) -> i32> {
    Some(match name {
        b"env" => env::run,
        b"printenv" => env::printenv,
        b"nice" => nice,
        b"nohup" => nohup::run,
        b"stdbuf" => stdbuf,
        b"timeout" => timeout::run,
        b"tty" => tty,
        b"stty" => stty::run,
        _ => return None,
    })
}

// With exec -a, keep argv[0] for messages but select the command by its file.
fn file() -> Arg { unsafe { cli::file(rt::ENVP) }.map(cli::base).unwrap_or_default() }
fn tool() -> Arg {
    let name = cli::base(cli::name());
    if command(name).is_some() { name } else { file() }
}
fn original(args: Args) -> ! {
    if command(cli::base(cli::name())).is_none() { cli::set_name(file()); }
    cli::original(args)
}

const HELP: Long = Long("help", 256, 0);
const VERSION: Long = Long("version", 257, 0);
const fn opt(s: &'static str, c: u8, n: u8) -> Long { Long(s, c as u32, n) }
fn failure() -> i32 {
    match tool() {
        b"stty" => 1, b"printenv" | b"tty" => 2,
        b"nohup" if rt::getenv(b"POSIXLY_CORRECT").is_some() => 127,
        _ => 125,
    }
}
fn invalid() -> ! { usage(failure()) }
fn mistake(m: &[&[u8]]) -> ! { say(m); invalid() }
fn options<'a>(args: Args<'a>, needs: Arg, long: &'static [Long]) -> Options<'a> {
    let mut o = Options::new(args, needs, b"", long, invalid);
    o.strict = true;
    o
}
fn write(s: &[u8]) {
    if let Err(e) = sys::write_all(1, s) {
        die(if tool() == b"tty" { 3 } else { failure() }, &[b"write error: ", &sys::strerr(e)]);
    }
}
fn info(c: u32, help: &[u8]) -> i32 {
    if c == 256 { write(help); } else { write(&[tool(), concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU coreutils 9.11\n").as_bytes()].concat()); }
    0
}
fn quoted(s: &[u8]) -> Vec<u8> { let mut o = vec![]; quote(s, Style::Locale, &mut o); o }
fn space(c: u8) -> bool { c == b' ' || (9..=13).contains(&c) }
fn trim(s: &[u8]) -> &[u8] { &s[s.iter().take_while(|&&c| space(c)).count()..] }

// glibc leaves ENOENT when it retries a spelling like C.UTF-8 as C.utf8.
fn locale_errno() -> i32 {
    let loc = bare::locale::cur(0);
    if loc.utf8 && !loc.iso && [b"LC_ALL".as_slice(), b"LC_CTYPE", b"LANG"].into_iter()
        .find_map(|k| rt::getenv(k).filter(|v| !v.is_empty())) != Some(b"C.utf8") { sys::ENOENT } else { 0 }
}

/// execvp, including shell scripts without #!. The argument and environment slices
/// end just before the NUL left by the kernel or supplied by the caller.
fn exec(cmd: Args, argv0: Option<Arg>, vars: Option<&[&[u8]]>) -> i32 {
    let name = cmd[0];
    if name.is_empty() { return sys::ENOENT; }
    let mut argv = Vec::with_capacity(cmd.len() + 2);
    argv.push(c"/bin/sh".as_ptr().cast::<u8>());
    argv.push(argv0.unwrap_or(name).as_ptr());
    argv.extend(cmd[1..].iter().map(|a| a.as_ptr()));
    argv.push(core::ptr::null());
    let mut envp = vec![];
    let ep = if let Some(v) = vars {
        envp.reserve_exact(v.len() + 1);
        envp.extend(v.iter().map(|a| a.as_ptr()));
        envp.push(core::ptr::null());
        envp.as_ptr()
    } else { unsafe { rt::ENVP } };
    let mut run = |p: *const u8| unsafe {
        sys::execve(p, argv[1..].as_ptr(), ep);
        if sys::errno() == sys::ENOEXEC {
            argv[1] = p;
            sys::execve(argv[0], argv.as_ptr(), ep);
            argv[1] = argv0.unwrap_or(name).as_ptr();
        }
        sys::errno()
    };
    if name.contains(&b'/') { return run(name.as_ptr()); }
    if name.len() > 255 { return 36; } // execvp checks NAME_MAX before searching PATH.
    let path = match vars {
        Some(v) => v.iter().find_map(|s| s.strip_prefix(b"PATH=")),
        None => rt::getenv(b"PATH"),
    }.unwrap_or(b"/usr/bin");
    let mut p = Vec::with_capacity(name.len() + 64);
    let mut denied = false;
    let mut err = None;
    for dir in path.split(|&c| c == b':') {
        if dir.len() >= 4096 { continue; }
        p.clear();
        if !dir.is_empty() { p.extend(dir); p.push(b'/'); }
        p.extend(name);
        p.push(0);
        let e = run(p.as_ptr());
        err = Some(e);
        match e {
            13 => denied = true,
            2 | 20 | 116 | 19 | 110 => (), // Missing, not a directory, or an unavailable mount.
            _ => return e,
        }
    }
    if denied { 13 } else { err.unwrap_or_else(|| match tool() {
        b"stdbuf" => sys::ENOENT, b"env" => locale_errno(), _ => sys::errno(),
    }) }
}

fn failed(command: &[u8], e: i32) -> i32 {
    let name = if tool() == b"nohup" { named(command) } else { quoted(command) };
    let prefix: &[u8] = if matches!(tool(), b"env" | b"nice") { b"" } else { b"failed to run command " };
    if e == 0 { say(&[prefix, &name]); }
    else { say(&[prefix, &name, b": ", &sys::strerr(e)]); }
    if e == sys::ENOENT { 127 } else { 126 }
}

fn nice(args: Args) -> i32 {
    const LONG: &[Long] = &[opt("adjustment", b'n', 1), HELP, VERSION];
    let mut i = 1;
    let mut adjust = None;
    while let Some(&a) = args.get(i) {
        if a == b"--" { i += 1; break; }
        if a.len() < 2 || a[0] != b'-' { break; }
        // Historic -5, -+5 and --5.
        if a.get(1 + matches!(a[1], b'+' | b'-') as usize).is_some_and(u8::is_ascii_digit) {
            adjust = Some(&a[1..]);
        } else {
            let mut o = options(&args[i - 1..], b"n", LONG);
            match o.next().unwrap() {
                (c @ (256 | 257), _) => return info(c, b"Usage: nice [-n N|--adjustment=N] [COMMAND [ARG]...]\nPrint current niceness, or add N (default 10) and run COMMAND.\n"),
                (0x6e, v) => {
                    adjust = v;
                    if a == b"-n" || a.starts_with(b"--") && !a.contains(&b'=') { i += 1; }
                }
                (c, _) => o.invalid(c),
            }
        }
        i += 1;
    }
    let rest = &args[i..];
    let mut n = 10;
    if let Some(a) = adjust {
        let s = trim(a);
        let digits = match s { [b'+' | b'-', d @ ..] => d, _ => s };
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) { die(125, &[b"invalid adjustment ", &quoted(a)]); }
        n = digits.iter().fold(0, |n, &c| (10 * n + (c - b'0') as i32).min(40));
        if s[0] == b'-' { n = -n; }
        if rest.is_empty() { mistake(&[b"a command must be given with an adjustment"]); }
    }
    let k = unsafe { rt::call(140, 0, 0, 0, 0, 0, 0) }; // getpriority returns 20 - niceness.
    if k < 0 { die(125, &[b"cannot get niceness: ", &sys::strerr(-k as i32)]); }
    let current = 20 - k as i32;
    if rest.is_empty() { write(format!("{current}\n").as_bytes()); return 0; }
    let r = unsafe { rt::call(141, 0, 0, (current + n) as usize, 0, 0, 0) }; // setpriority, self
    if r < 0 {
        say(&[b"cannot set niceness: ", &sys::strerr(-r as i32)]);
        if !matches!(r, -13 | -1) { return 125; }
    }
    failed(rest[0], exec(rest, None, None))
}

fn tty(args: Args) -> i32 {
    const LONG: &[Long] = &[opt("silent", b's', 0), HELP, VERSION, opt("quiet", b's', 0)];
    let (mut silent, mut extra) = (false, None);
    for (i, &a) in args.iter().enumerate().skip(1) {
        if a == b"--" { extra = extra.or(args.get(i + 1).copied()); break; }
        if a.len() < 2 || a[0] != b'-' {
            extra.get_or_insert(a);
            if rt::getenv(b"POSIXLY_CORRECT").is_some() { break; }
            continue;
        }
        // getopt lists only the first synonym in ambiguous options.
        let long = if a.starts_with(b"--q") { LONG } else { &LONG[..3] };
        let mut o = options(&args[i - 1..=i], b"", long);
        while let Some((c, _)) = o.next() {
            match c {
                256 | 257 => return info(c, b"Usage: tty [-s|--silent|--quiet]\nName the terminal on standard input. -s only sets the exit status.\n"),
                0x73 => silent = true,
                _ => o.invalid(c),
            }
        }
    }
    if let Some(a) = extra { mistake(&[b"extra operand ", &quoted(a)]); }
    let terminal = unsafe { sys::isatty(0) != 0 };
    if silent { return (!terminal) as i32; }
    if !terminal { write(b"not a tty\n"); return 1; }
    let mut buf = [0u8; 4096];
    let n = unsafe { rt::call(89, c"/proc/self/fd/0".as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len() - 1, 0, 0, 0) };
    // In another mount namespace the same path may name a different terminal.
    if n <= 0 { original(args); }
    let n = n as usize;
    let Some((a, b)) = sys::do_fstat(0).zip(sys::do_stat(&buf[..n], true)) else { original(args) };
    if (a.dev, a.ino, a.rdev) != (b.dev, b.ino, b.rdev) { original(args); }
    buf[n] = b'\n';
    write(&buf[..=n]);
    0
}

fn buffer_size(s: &[u8]) -> Result<u64, i32> {
    let d = s.strip_prefix(b"+").unwrap_or(s);
    let digits = d.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 && (s.is_empty() || d.len() != s.len()) { return Err(0); }
    let n = if digits == 0 { Some(1u64) } else {
        d[..digits].iter().try_fold(0u64, |n, c| n.checked_mul(10)?.checked_add((c - b'0') as u64))
    };
    let Some((&unit, tail)) = d[digits..].split_first() else { return n.ok_or(75) };
    let invalid = if n.is_none() { 34 } else { 0 };
    let base = match tail { b"B" => 1000, b"" | b"iB" => 1024, _ => return Err(invalid) };
    let power = b"KMGTPEZYRQ".iter().position(|&c| c == if unit == b'k' { b'K' } else { unit }).ok_or(invalid)?;
    (0..=power).try_fold(n.ok_or(75)?, |n, _| n.checked_mul(base).ok_or(75))
}

fn stdbuf(args: Args) -> i32 {
    const LONG: &[Long] = &[opt("input", b'i', 1), opt("output", b'o', 1), opt("error", b'e', 1), HELP, VERSION];
    let mut o = options(args, b"ioe", LONG);
    let mut modes: [Option<Vec<u8>>; 3] = [None, None, None];
    let mut parsed_number = false;
    while let Some((c, a)) = o.next() {
        if matches!(c, 256 | 257) { return info(c, b"Usage: stdbuf OPTION... COMMAND [ARG]...\n  -i, --input=MODE    standard input\n  -o, --output=MODE   standard output\n  -e, --error=MODE    standard error\nMODE is 0 (unbuffered), L (line buffered, output only), or a byte count with an optional K, KB, MiB, ... suffix.\n"); }
        let Some(i) = b"ioe".iter().position(|&x| c == x as u32) else { o.invalid(c) };
        let s = trim(a.unwrap());
        if i == 0 && s.starts_with(b"L") { mistake(&[b"line buffering standard input is meaningless"]); }
        modes[i] = Some(if s == b"L" {
            vec![b'L']
        } else {
            match buffer_size(s) {
                Ok(n) => { parsed_number = true; n.to_string().into_bytes() }
                Err(0) if s.starts_with(b"-") && !parsed_number && locale_errno() != 0 =>
                    die(125, &[b"invalid mode ", &quoted(s), b": ", &sys::strerr(sys::ENOENT)]),
                Err(0) => die(125, &[b"invalid mode ", &quoted(s)]),
                Err(e) => die(125, &[b"invalid mode ", &quoted(s), b": ", &sys::strerr(e)]),
            }
        });
    }
    let Some(&cmd) = o.free.first() else { mistake(&[b"missing operand"]) };
    if modes.iter().all(Option::is_none) { mistake(&[b"you must specify a buffering mode option"]); }
    // The target's dynamic loader applies the modes to its own C streams.
    let lib = b"/usr/libexec/coreutils/libstdbuf.so";
    if sys::do_stat(lib, true).is_none() { original(args); }
    let mut set = vec![];
    for (i, m) in modes.iter().enumerate() {
        if let Some(m) = m { set.push([&b"_STDBUF_"[..], &[b"IOE"[i]], b"=", m, b"\0"].concat()); }
    }
    let old = rt::getenv(b"LD_PRELOAD");
    set.push([&b"LD_PRELOAD="[..], old.unwrap_or_default(), if old.is_some() { b":" } else { b"" }, lib, b"\0"].concat());
    let vars = env::changed(false, &[], &set.iter().map(|s| &s[..s.len() - 1]).collect::<Vec<_>>());
    failed(cmd, exec(&o.free, None, Some(&vars)))
}
