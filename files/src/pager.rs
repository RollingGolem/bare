// With redirected output both pagers copy the input without screen formatting.
use crate::*;
use bare::{fs, path};

fn stream(fd: i32, buf: &mut Buf, mut skip: usize) {
    while skip > 0 {
        let Ok(mut data) = buf.fill(fd, 128 << 10) else { return; };
        if data.is_empty() { return; }
        while skip != 0 {
            let Some(k) = rt::memchr(data, b'\n') else { data = &[]; break; };
            data = &data[k+1..];
            skip -= 1;
        }
        let _ = sys::write_all(1, data);
    }
    let _ = copy_bytes(fd, buf, u64::MAX, false);
}

fn more(args: &[&[u8]], tty: bool) -> i32 {
    if rt::getenv(b"MORE").is_some_and(|s| !s.is_empty()) { cli::original(args); }
    let mut skip = 0;
    let mut names = Vec::new();
    let mut options = true;
    let mut words = args[1..].iter().copied();
    while let Some(word) = words.next() {
        let digits = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
        if word.starts_with(b"+") && digits(&word[1..]) {
            skip = number(&word[1..]).filter(|&n| n <= i32::MAX as u64).unwrap_or_else(|| cli::original(args)).saturating_sub(1) as usize;
        } else if word.starts_with(b"+/") { cli::original(args); }
        else if word.starts_with(b"-") && digits(&word[1..]) {
            if number(&word[1..]).unwrap() > 32768 { cli::original(args); }
        } else if options && word.starts_with(b"-") && word.len() > 1 {
            match word {
                b"--" => options = false,
                b"--silent" | b"--logical" | b"--no-pause" | b"--print-over" | b"--clean-print" |
                b"--exit-on-eof" | b"--squeeze" | b"--plain" => (),
                b"-n" | b"--lines" => {
                    if !words.next().is_some_and(|n| digits(n) && number(n).unwrap() <= 65535) { cli::original(args); }
                }
                _ if word[1..].iter().all(|c| b"dflcpseu".contains(c)) => (),
                _ => cli::original(args),
            }
        } else {
            names.push(word);
            if rt::getenv(b"POSIXLY_CORRECT").is_some() { options = false; }
        }
    }
    if tty && names.is_empty() {
        say(&[b"bad usage"]);
        let _ = sys::write_all(2, b"Try 'more --help' for more information.\n");
        return 1;
    }
    let mut buf = Buf::new(128 << 10);
    if !tty { stream(0, &mut buf, 0); }
    let banner = !tty || names.len() > 1;
    for (i, name) in names.into_iter().enumerate() {
        let file = match fs::open(fs::CWD, name, sys::O_RDONLY | sys::O_CLOEXEC, 0) {
            Ok(fd) => fd,
            Err(e) => { say(&[b"cannot open ", name, b": ", &sys::strerr(e)]); continue; }
        };
        let st = match file.stat() {
            Ok(st) => st,
            Err(e) => { say(&[b"stat of ", name, b" failed: ", &sys::strerr(e)]); continue; }
        };
        if fs::kind(&st) == sys::S_IFDIR {
            let _ = sys::write_all(1, &[b"\n*** ".as_slice(), name, b": directory ***\n\n"].concat());
            continue;
        }
        // util-linux on Fedora checks the first word for ELF or a.out.
        let mut tag = [0; 2];
        if st.size >= 2 && fs::pread(file.0, 0, &mut tag).is_ok() &&
            matches!(u16::from_le_bytes(tag), 0o405 | 0o407..=0o411 | 0o413 | 0x457f) {
            let _ = sys::write_all(1, &[b"\n******** ".as_slice(), name, b": Not a text file ********\n\n"].concat());
            continue;
        }
        if banner {
            let _ = sys::write_all(1, &[b"::::::::::::::\n".as_slice(), name, b"\n::::::::::::::\n"].concat());
        }
        stream(file.0, &mut buf, if tty && i == 0 { skip } else { 0 });
    }
    0
}

fn configured() -> bool {
    let present = |p: &[u8]| sys::do_stat(p, false).is_some() || sys::errno() != sys::ENOENT;
    if rt::getenv(b"LESSNOCONFIG").is_some_and(|s| !s.is_empty()) { return false; }
    if [b"LESSKEY".as_slice(), b"LESSKEYIN", b"LESSKEY_SYSTEM", b"LESSKEYIN_SYSTEM"].iter().any(|s| rt::getenv(s).is_some())
        || present(b"/etc/syslesskey") || present(b"/etc/sysless") { return true; }
    let Some(home) = rt::getenv(b"HOME") else { return true; };
    if present(&[home, b"/.lesskey"].concat()) || present(&[home, b"/.less"].concat()) { return true; }
    if let Some(cfg) = rt::getenv(b"XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        present(&[cfg, b"/lesskey"].concat()) || present(&[cfg, b"/less"].concat())
    } else { present(&[home, b"/.config/lesskey"].concat()) || present(&[home, b"/.config/less"].concat()) }
}

fn less(args: &[&[u8]], tty: bool) -> i32 {
    let mut names = Vec::new();
    let mut options = true;
    let mut preprocess = true;
    if [b"LESS".as_slice(), b"LESS_IS_MORE", b"LESSSECURE_ALLOW", b"LESSSECURE_DISALLOW", b"LESSMSG", b"POSIXLY_CORRECT"]
        .iter().any(|s| rt::getenv(s).is_some_and(|v| !v.is_empty())) || configured() { cli::original(args); }
    for &word in &args[1..] {
        if options && word == b"--" { options = false; }
        else if options && word.starts_with(b"-") && word.len() > 1 {
            if word == b"--no-lessopen" { preprocess = false; }
            else if word[1..].iter().all(|c| b"rRsSNnqQXeiIFMmKgGwWEL".contains(c)) {
                if word.contains(&b'L') { preprocess = false; }
            } else { cli::original(args); }
        } else if options && word.starts_with(b"+") {
            if word.len() < 2 || !word[1..].iter().all(u8::is_ascii_digit) { cli::original(args); }
        } else { names.push(word); }
    }
    if names.is_empty() {
        if tty { let _ = sys::write_all(2, b"Missing filename (\"less --help\" for help)\n"); return 1; }
        names.push(b"-");
    }
    if preprocess && rt::getenv(b"LESSOPEN").is_some_and(|s| !s.is_empty() &&
        (names.iter().any(|&w| w != b"-") || s.iter().skip_while(|&&c| c == b'|').next() == Some(&b'-'))) {
        cli::original(args);
    }
    let mut buf = Buf::new(128 << 10);
    let mut seen = alloc::collections::BTreeSet::new();
    let many = names.len() > 1;
    let mut any = false;
    for name in names {
        let stdin = name == b"-";
        if many {
            let id = if stdin { name.to_vec() } else {
                path::resolve(name, path::Require::All, path::Links::Physical).unwrap_or_else(|_| name.to_vec())
            };
            if !seen.insert(id) { continue; }
        }
        // Before the first successful edit less sends diagnostics to stderr, then stdout.
        let message = |why: &[u8]| {
            let _ = sys::write_all(if any { 1 } else { 2 }, &[name, why, b"\n"].concat());
        };
        if stdin {
            if tty { message(b" is a terminal (use -f to open it)"); continue; }
        } else if let Some(st) = sys::do_stat(name, true) {
            match fs::kind(&st) {
                sys::S_IFREG => (),
                sys::S_IFDIR => { message(b" is a directory"); continue; }
                _ => { message(b" is not a regular file (use -f to see it)"); continue; }
            }
        }
        match open(name) {
            Ok(fd) => { stream(fd, &mut buf, 0); close(fd); any = true; }
            Err(e) => message(&[b": ".as_slice(), &sys::strerr(e)].concat()),
        }
    }
    i32::from(!any)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    if unsafe { sys::isatty(1) != 0 } || (0..=2).any(|n| unsafe { sys::fcntl(n, sys::F_GETFD, 0) < 0 }) {
        cli::original(args);
    }
    let tty = unsafe { sys::isatty(0) != 0 };
    if cli::base(args[0]) == b"less" { less(args, tty) } else { more(args, tty) }
}
