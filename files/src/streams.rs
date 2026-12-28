// Byte streams: base32, base64, basenc, dd, od, sync and tee.
use crate::*;
use bare::cli::{Long, Options};

mod codec;
mod dd;
mod od;

pub fn main(args: &[&'static [u8]]) -> i32 {
    let tool = cli::base(args[0]);
    if !locale_supported(tool) { cli::original(args); }
    let status = match tool {
        b"base32" | b"base64" | b"basenc" => codec::run(args),
        b"dd" => return dd::run(args),
        b"od" => od::run(args),
        b"sync" => sync(args),
        b"tee" => tee(args),
        _ => cli::original(args),
    };
    if unsafe { sys::close(1) } < 0 && sys::errno() != 9 { die(1, &[b"write error: ", &sys::strerr(sys::errno())]); }
    status
}

// Byte case conversions, printable bytes, decimal separators and translated diagnostics.
fn locale_supported(tool: &[u8]) -> bool {
    let env = |k: &[u8]| rt::getenv(k).filter(|v| !v.is_empty());
    let all = env(b"LC_ALL");
    let locale = |key: &[u8]| all.or_else(|| env(key)).or_else(|| env(b"LANG")).unwrap_or(b"C");
    let plain = |v: &[u8]| matches!(v, b"C" | b"POSIX") || v.starts_with(b"C.");
    let messages = locale(b"LC_MESSAGES");
    if !plain(messages) && (!messages.starts_with(b"en_") || env(b"LANGUAGE").is_some_and(|v|
        v.split(|&b| b == b':').any(|s| !s.is_empty() && !plain(s) && !s.starts_with(b"en")))) { return false; }
    let kind = locale(b"LC_CTYPE");
    if !plain(kind) && !(kind.starts_with(b"en_") && bare::locale::cur(0).utf8) { return false; }
    if !matches!(tool, b"dd" | b"od") { return true; }
    let numbers = locale(b"LC_NUMERIC");
    plain(numbers) || numbers.starts_with(b"en_") && !numbers.starts_with(b"en_DK") && !numbers.starts_with(b"en_SE")
}

fn trim_space(mut s: &[u8]) -> &[u8] { while matches!(s.first(), Some(b' ' | 9..=13)) { s = &s[1..]; } s }
fn unit(s: &[u8]) -> Option<usize> {
    match s { [c, b'D'] => number(&[*c, b'B']), _ => number(s) }.map(|n| n as usize)
}
fn quoted(s: &[u8]) -> Vec<u8> { let mut b = vec![]; quote(s, Style::Locale, &mut b); b }
fn write(s: &[u8]) { if let Err(e) = sys::write_all(1, s) { die(1, &[b"write error: ", &sys::strerr(e)]); } }
fn help(s: &[u8]) -> i32 { write(s); 0 }
fn warning(m: &[&[u8]]) -> bool {
    sys::write_all(2, &[cli::base(cli::name()), b": ", &m.concat(), b"\n"].concat()).is_err()
}

/// A word that may be shortened until it would be ambiguous.
fn choice(option: &[u8], v: &[u8], words: &[&[u8]]) -> usize {
    let mut matches = words.iter().enumerate().filter(|(_, w)| w.starts_with(v));
    let first = matches.next();
    if let Some((k, w)) = first { if *w == v || matches.next().is_none() { return k; } }
    say(&[if first.is_some() { b"ambiguous" } else { b"invalid" }, b" argument ", &quoted(v), b" for ", &quoted(option)]);
    let mut msg = b"Valid arguments are:\n".to_vec();
    for w in words { msg.extend(b"  - "); msg.extend(quoted(w)); msg.push(b'\n'); }
    let _ = sys::write_all(2, &msg);
    usage1()
}

const NONBLOCK: i32 = 0o4000;
const FSYNC: usize = 74;
const FDATASYNC: usize = 75;
const SYNCFS: usize = 306;
fn flush_fd(fd: i32, how: usize) -> Result<(), i32> {
    loop {
        let r = unsafe { rt::call(how, fd as usize, 0, 0, 0, 0, 0) };
        if r != -4 { return if r == 0 { Ok(()) } else { Err(-r as i32) }; }
    }
}

fn sync(args: &[&'static [u8]]) -> i32 {
    const LONG: &[Long] = &[Long("data", b'd' as u32, 0), Long("file-system", b'f' as u32, 0), Long("help", 256, 0), Long("version", 257, 0)];
    let mut o = Options::new(args, b"", b"", LONG, usage1);
    let (mut data, mut fs) = (false, false);
    while let Some((c, _)) = o.next() {
        match c {
            256 => return help(b"Usage: sync [OPTION] [FILE]...\nWrite cached data to storage for each FILE, or for the whole system.\n  -d, --data         write just the data and required metadata\n  -f, --file-system  write the file system containing each FILE\n"),
            257 => return about(),
            _ if c == b'd' as u32 => data = true,
            _ if c == b'f' as u32 => fs = true,
            _ => o.invalid(c),
        }
    }
    if data && fs { die(1, &[b"cannot specify both --data and --file-system"]); }
    if o.free.is_empty() {
        if data { die(1, &[b"--data needs at least one argument"]); }
        unsafe { rt::call(162, 0, 0, 0, 0, 0, 0); } // sync
        return 0;
    }
    let how = if fs { SYNCFS } else if data { FDATASYNC } else { FSYNC };
    let mut status = 0;
    for name in o.free {
        let p = sys::cstr(name);
        let mut error = |msg: &[u8], e| { say(&[msg, &named(name), b": ", &sys::strerr(e)]); status = 1; };
        // Don't wait for a writer when the file is a FIFO. Try write-only files too.
        let mut fd = unsafe { sys::open(p.as_ptr(), NONBLOCK, 0) };
        if fd < 0 {
            let e = sys::errno();
            fd = unsafe { sys::open(p.as_ptr(), sys::O_WRONLY | NONBLOCK, 0) };
            if fd < 0 { error(b"error opening ", e); continue; }
        }
        let flags = unsafe { sys::fcntl(fd, 3, 0) };
        if flags < 0 || unsafe { sys::fcntl(fd, 4, flags & !NONBLOCK) } < 0 {
            error(b"couldn't reset non-blocking mode ", sys::errno());
        } else if let Err(e) = flush_fd(fd, how) { error(b"error syncing ", e); }
        if unsafe { sys::close(fd) } < 0 { error(b"failed to close ", sys::errno()); }
    }
    status
}

fn tee(args: &[&'static [u8]]) -> i32 {
    const LONG: &[Long] = &[Long("append", b'a' as u32, 0), Long("ignore-interrupts", b'i' as u32, 0), Long("output-error", b'p' as u32, 2), Long("help", 256, 0), Long("version", 257, 0)];
    let mut o = Options::new(args, b"", b"", LONG, usage1);
    let (mut append, mut ignore, mut mode) = (false, false, None);
    while let Some((c, v)) = o.next() {
        match c {
            256 => return help(b"Usage: tee [OPTION]... [FILE]...\nCopy standard input to standard output and each FILE.\n  -a, --append           append to each FILE\n  -i, --ignore-interrupts\n  -p, --output-error[=MODE]  warn, warn-nopipe (default with -p), exit or exit-nopipe\n"),
            257 => return about(),
            _ if c == b'a' as u32 => append = true,
            _ if c == b'i' as u32 => ignore = true,
            _ if c == b'p' as u32 => mode = Some(v.map_or(1, |s| choice(b"--output-error", s, &[b"warn", b"warn-nopipe", b"exit", b"exit-nopipe"]))),
            _ => o.invalid(c),
        }
    }
    let nopipe = matches!(mode, Some(1 | 3));
    if ignore { sys::set_signal(sys::SIGINT, 1); }
    if mode.is_some() { sys::set_signal(sys::SIGPIPE, 1); }
    let mut status = 0;
    let mut fail = |name: &[u8], e| {
        if e == 32 && (nopipe || mode.is_none()) { return; }
        say(&[&prefix(name), b": ", &sys::strerr(e)]);
        if matches!(mode, Some(2 | 3)) { cli::exit(1); }
        status = 1;
    };
    let fifo = |fd| sys::do_fstat(fd).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFIFO);
    let watch = nopipe && fifo(0);
    let mut outputs = Vec::with_capacity(o.free.len() + 1);
    outputs.push((1, &b"standard output"[..], fifo(1)));
    let flags = sys::O_WRONLY | sys::O_CREAT | if append { sys::O_APPEND } else { sys::O_TRUNC };
    for name in o.free {
        let mut fd = unsafe { sys::open(sys::cstr(name).as_ptr(), flags, 0o666) };
        if (0..3).contains(&fd) {
            let low = fd;
            fd = unsafe { sys::fcntl(low, sys::F_DUPFD, 3) };
            unsafe { sys::close(low); }
        }
        if fd < 0 { fail(name, sys::errno()); } else { outputs.push((fd, name, fifo(fd))); }
    }
    // A fatal write or duplicate append exposes GNU's order of 8192-byte blocks.
    let ordered = matches!(mode, Some(2 | 3)) || outputs.len() > 1 && (append || mode.is_none() && outputs.iter().any(|x| x.2));
    let size = if ordered { 8192 } else { 128 << 10 };
    let mut buf = Buf::new(size);
    let mut take = 8192;
    while !outputs.is_empty() {
        // With -p even a silent input must not strand us after the last reader exits.
        if watch {
            if let Some(k) = outputs.iter().position(|x| x.2) {
                let mut p = [sys::Pollfd { fd: 0, events: 129, revents: 0 }, sys::Pollfd { fd: outputs[k].0, events: 128, revents: 0 }];
                let n = unsafe { sys::poll(p.as_mut_ptr(), 2, -1) };
                if n < 0 { if sys::errno() == sys::EINTR { continue; } die(1, &[b"iopoll error: ", &sys::strerr(sys::errno())]); }
                if p[0].revents == 0 && p[1].revents & 24 != 0 { close(outputs.remove(k).0); continue; }
            }
        }
        let block = match buf.fill(0, take) {
            Ok([]) => break,
            Ok(b) => b,
            Err(e) => { say(&[b"read error: ", &sys::strerr(e)]); status = 1; break; }
        };
        take = size;
        outputs.retain(|&(fd, name, _)| {
            if let Err(e) = sys::write_all(fd, block) { fail(name, e); close(fd); false } else { true }
        });
    }
    for (fd, name, _) in outputs {
        if fd != 1 && unsafe { sys::close(fd) } < 0 {
            say(&[&prefix(name), b": ", &sys::strerr(sys::errno())]); status = 1;
        }
    }
    if unsafe { sys::close(0) } < 0 { say(&[b"standard input: ", &sys::strerr(sys::errno())]); status = 1; }
    status
}

/// Significant digits of n * 10^-q as in %g.
fn general(neg: bool, mut n: u128, q: i32, precision: i32) -> ([u8; 32], usize) {
    let mut tmp = [0; 32];
    let mut i = tmp.len();
    while n > 0 { i -= 1; tmp[i] = b'0' + (n % 10) as u8; n /= 10; }
    let exp = (tmp.len() - i) as i32 - 1 - q;
    let mut d = &tmp[i..];
    while d.last() == Some(&b'0') { d = &d[..d.len() - 1]; }
    let mut text = [b'0'; 32];
    let mut k = neg as usize;
    if neg { text[0] = b'-'; }
    if exp < -4 || exp >= precision.max(d.len() as i32) {
        text[k] = d[0]; k += 1;
        if d.len() > 1 {
            text[k] = b'.';
            text[k + 1..k + d.len()].copy_from_slice(&d[1..]);
            k += d.len();
        }
        text[k] = b'e';
        text[k + 1] = if exp < 0 { b'-' } else { b'+' };
        k += 2;
        let mut a = [b'0'; 4];
        let start = {
            let mut exponent = exp.unsigned_abs();
            let mut j = 4;
            while exponent != 0 { j -= 1; a[j] += (exponent % 10) as u8; exponent /= 10; }
            j.min(2)
        };
        text[k..k + 4 - start].copy_from_slice(&a[start..]);
        k += 4 - start;
    } else {
        let point = exp + 1;
        if point <= 0 { k += 1; }
        for j in point.min(0)..(d.len() as i32).max(point) {
            if j == point { text[k] = b'.'; k += 1; }
            if j >= 0 && j < d.len() as i32 { text[k] = d[j as usize]; }
            k += 1;
        }
    }
    (text, k)
}
