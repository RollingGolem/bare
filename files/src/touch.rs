use crate::*;
use bare::{cli::{Long, Options}, sys::Timespec, time};

const HELP: &[u8] = b"Usage: touch [OPTION]... FILE...
Set access and modification times. Create missing files unless -c or -h.
A FILE of - means standard output.

  -a                      change only the access time
  -m                      change only the modification time
  -c, --no-create         skip missing files
  -d, --date=STRING       parse a date, absolute or relative
  -f                      ignored
  -h, --no-dereference    change symbolic links themselves
  -r, --reference=FILE    take times from FILE, also as the origin for -d
  -t [[CC]YY]MMDDhhmm[.ss]  set a numeric date
      --time=WORD         access, atime, use, modify or mtime
";
const LONG: &[Long] = &[Long("time", 258, 1), Long("no-create", b'c' as u32, 0), Long("date", b'd' as u32, 1), Long("reference", b'r' as u32, 1), Long("no-dereference", b'h' as u32, 0), Long("help", 256, 0), Long("version", 257, 0)];
const NOW: Timespec = Timespec { sec: 0, nsec: (1 << 30) - 1 };
const OMIT: Timespec = Timespec { sec: 0, nsec: (1 << 30) - 2 };

fn numeric(s: &[u8], old: bool) -> Option<Timespec> {
    let pair = |s: &[u8]| (s[0] - b'0') as i64 * 10 + (s[1] - b'0') as i64;
    let (s, sec) = match s {
        [p @ .., b'.', a, b] if !old && a.is_ascii_digit() && b.is_ascii_digit() => (p, pair(&[*a, *b])),
        _ => (s, 0),
    };
    if !s.iter().all(u8::is_ascii_digit) { return None; }
    let (y, p) = match s.len() {
        8 => (time::local(sys::now(0).sec).year as i64 + 1900, s),
        10 if old && pair(&s[8..]) >= 69 => (1900 + pair(&s[8..]), s),
        10 if !old => (pair(s) + if pair(s) < 69 { 2000 } else { 1900 }, &s[2..]),
        12 if !old => (100 * pair(s) + pair(&s[2..]), &s[4..]),
        _ => return None,
    };
    let (m, d, h, min) = (pair(p), pair(&p[2..]), pair(&p[4..]), pair(&p[6..]));
    if !(1..=12).contains(&m) || d == 0 || d > time::month(y, m) || h >= 24 || min >= 60 || sec > 60 { return None; }
    let t = time::epoch(y, m, d, h * 3600 + min * 60 + sec.min(59));
    let l = time::local(t);
    if (l.mday as i64, l.hour as i64, l.min as i64) != (d, h, min) { return None; }
    Some(Timespec { sec: t + (sec == 60) as i64, nsec: 0 })
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    if !date::english(b"LC_MESSAGES") { cli::original(args); }
    let (mut which, mut skip, mut link, mut given, mut reference, mut text) = (0, false, false, None, None, None);
    let invalid = |s: &[u8]| die(1, &[b"invalid date format ", &date::quoted(s)]);
    let mut o = Options::new(args, b"drt", b"", LONG, usage1);
    while let Some((c, a)) = o.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => which |= 1 << date::choice(b"--time", a.unwrap(), &[&[b"atime", b"access", b"use"], &[b"mtime", b"modify"]]),
            _ => match c as u8 {
                b'a' => which |= 1, b'm' => which |= 2, b'c' => skip = true, b'h' => link = true, b'f' => (),
                b'r' => reference = a, b'd' => text = a,
                b't' => { let s = a.unwrap(); given = Some(numeric(s, false).unwrap_or_else(|| invalid(s))); }
                _ => o.invalid(c),
            },
        }
    }
    if which == 0 { which = 3; }
    if given.is_some() && (reference.is_some() || text.is_some()) {
        say(&[b"cannot specify times from more than one source"]); usage1();
    }
    let mut files = &o.free[..];
    if files.len() > 1 && given.is_none() && reference.is_none() && text.is_none()
        && rt::getenv(b"_POSIX2_VERSION").and_then(|v| core::str::from_utf8(v).ok()?.parse::<i64>().ok()).is_some_and(|v| v < 200112) {
        if let Some(t) = numeric(files[0], true) {
            if !o.strict {
                let mut f = vec![];
                time::strftime(b"%Y%m%d%H%M.%S", &time::local(t.sec), false, &mut f);
                say(&[b"warning: 'touch ", files[0], b"' is obsolete; use 'touch -t ", &f, b"'"]);
            }
            given = Some(t);
            files = &files[1..];
        }
    }
    let mut times = if let Some(f) = reference {
        let Some(s) = sys::do_stat(f, !link) else { die(1, &[b"failed to get attributes of ", &named(f), b": ", &sys::strerr(sys::errno())]); };
        [Timespec { sec: s.atime, nsec: s.atimensec }, Timespec { sec: s.mtime, nsec: s.mtimensec }]
    } else { [given.unwrap_or(NOW); 2] };
    if let Some(s) = text {
        let parse = |base| bare::date::read(s, base).unwrap_or_else(|| invalid(s));
        if reference.is_some() {
            for (k, t) in times.iter_mut().enumerate() { if which & (1 << k) != 0 { *t = parse(*t); } }
        } else {
            let now = sys::now(0);
            let t = parse(now);
            if which != 3 || (t.sec, t.nsec) != (now.sec, now.nsec) { times = [t; 2]; }
        }
    }
    if which != 3 { times[(which == 1) as usize] = OMIT; }
    if files.is_empty() { say(&[b"missing file operand"]); usage1(); }
    let p = if times[0].nsec == NOW.nsec && which == 3 { 0 } else { times.as_ptr() as usize };
    let mut status = 0;
    for &f in files { if !touch(f, p, skip, link) { status = 1; } }
    status
}

fn touch(f: &[u8], times: usize, skip: bool, link: bool) -> bool {
    let set = |fd: i32, path: usize, flags| unsafe { rt::call(280, fd as usize, path, times, flags, 0, 0) }; // utimensat
    let path = sys::cstr(f);
    let stdout = f == b"-";
    let mut r = if stdout { set(1, 0, 0) } else { set(-100, path.as_ptr() as usize, if link { 0x100 } else { 0 }) };
    if r == 0 || skip && (r == -2 || stdout && r == -9) { return true; }
    if !stdout && !skip && !link {
        let fd = unsafe { sys::open(path.as_ptr(), sys::O_WRONLY | sys::O_CREAT | 0o4400, 0o666) }; // O_NONBLOCK | O_NOCTTY
        if fd >= 0 {
            r = set(fd, 0, 0);
            if unsafe { sys::close(fd) } < 0 { say(&[b"closing ", &named(f), b": ", &sys::strerr(sys::errno())]); return false; }
            if r == 0 { return true; }
        } else {
            let err = sys::errno();
            if err != 21 { say(&[b"cannot touch ", &named(f), b": ", &sys::strerr(err)]); return false; }
        }
    }
    say(&[b"setting times of ", &named(f), b": ", &sys::strerr(-r as i32)]);
    false
}
