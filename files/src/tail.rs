use crate::{head::header, *};
use bare::cli::{Long, Options};

const HELP: &[u8] = b"Usage: tail [OPTION]... [FILE]...
Prints the last 10 lines of each FILE, with a header if there are several. FILE - is standard input, the default.

  -n, --lines=NUM          the last NUM lines; with +NUM, from line NUM on
  -c, --bytes=NUM          the same in bytes
  -NUM                     -n NUM
  -f, --follow[=HOW]       keep printing what is added; HOW is descriptor (default) or name
  -F                       --follow=name --retry
      --retry              keep trying to open a file that can't be opened
      --pid=PID            with -f, stop when process PID ends
  -s, --sleep-interval=N   with -f, check at least every N seconds (default 1)
  -q, --quiet, --silent    no headers
  -v, --verbose            always headers
  -z, --zero-terminated    lines end in a 0 byte

NUM may end in b (512), kB (1000), K (1024), MB, M, GB, G and so on.
";
const LONG: &[Long] = &[Long("bytes", b'c' as u32, 1), Long("lines", b'n' as u32, 1), Long("follow", b'f' as u32, 2), Long("max-unchanged-stats", 258, 1), Long("pid", 259, 1), Long("quiet", b'q' as u32, 0), Long("silent", b'q' as u32, 0), Long("retry", 260, 0), Long("sleep-interval", b's' as u32, 1), Long("verbose", b'v' as u32, 0), Long("zero-terminated", b'z' as u32, 0), Long("debug", 261, 0), Long("help", 256, 0), Long("version", 257, 0)];
const SIZE: usize = 64 << 10;
struct File { name: &'static [u8], fd: i32, at: u64, id: (u64, u64), regular: bool, /** Why it can't be read. */ error: i32 }

pub fn main(args: &[&'static [u8]]) -> i32 {
    let (mut n, mut bytes, mut on, mut heads, mut eol) = (10u64, false, false, None, b'\n');
    let (mut follow, mut by_name, mut retry, mut pids, mut wait) = (false, false, false, vec![], 1000i32);
    let mut args = args.to_vec();
    // The old way: -NUM, a unit, and f, with at most one file.
    if let Some([s @ b'-', r @ ..]) = args.get(1).copied() {
        let k = r.iter().take_while(|c| c.is_ascii_digit()).count();
        let (u, f) = match &r[k..] { [u @ (b'b' | b'c' | b'l'), f @ ..] => (*u, f), f => (b'l', f) };
        if (k > 0 || matches!(r.first(), Some(b'b' | b'l'))) && matches!(f, b"" | b"f") && args.len() <= 3 {
            n = if k == 0 { 10 } else { number(&r[..k]).unwrap() };
            if u == b'b' { n = n.saturating_mul(512); }
            (bytes, follow, on) = (u != b'l', !f.is_empty(), *s == b'+');
            args.remove(1);
        }
    }
    let mut o = Options::new(&args, b"cns", b"", LONG, usage1);
    while let Some((c, a)) = o.next() {
        let bad = |what: &[u8], a: &[u8]| -> ! { cli::die(1, &[b"invalid ", what, b": ", &cli::quote(a)]) };
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => { if number(a.unwrap()).is_none() { bad(b"maximum number of unchanged stats between opens", a.unwrap()) } }
            259 => pids.push(core::str::from_utf8(a.unwrap()).ok().and_then(|s| s.parse::<i32>().ok()).unwrap_or_else(|| bad(b"PID", a.unwrap()))),
            260 => retry = true, 261 => {}
            0x63 | 0x6e => {
                bytes = c == 0x63;
                let a = a.unwrap();
                let d = match a { [b'+', r @ ..] => { on = true; r } [b'-', r @ ..] => { on = false; r } r => { on = false; r } };
                n = number(d).unwrap_or_else(|| bad(if bytes { b"number of bytes" } else { b"number of lines" }, if a[0] == b'+' { a } else { d }));
            }
            0x66 => { follow = true; by_name = match a { None | Some(b"descriptor") => false, Some(b"name") => true, Some(a) => { cli::say(&[b"invalid argument ", &cli::quote(a), b" for ", &cli::quote(b"--follow"), b"\nValid arguments are:\n  - ", &cli::quote(b"descriptor"), b"\n  - ", &cli::quote(b"name")]); usage(1) } }; }
            0x46 => (follow, by_name, retry) = (true, true, true),
            0x73 => { let (v, k) = bare::num::parse(a.unwrap()); if k != a.unwrap().len() || k == 0 { bad(b"number of seconds", a.unwrap()) } let mut t = vec![]; bare::num::format(&v, bare::num::Flags { left: false, plus: false, space: false, alt: false, zero: false }, 0, Some(3), b'f', &mut t); t.retain(|c| *c != b'.'); wait = number(&t).unwrap_or(1000).min(i32::MAX as u64) as i32; }
            0x71 => heads = Some(false), 0x76 => heads = Some(true), 0x7a => eol = 0,
            0x30..=0x39 => cli::die(1, &[b"option used in invalid context -- ", &[c as u8]]),
            _ => o.invalid(c),
        }
    }
    if retry && !follow { cli::say(&[b"warning: --retry ignored; --retry is useful only when following"]); }
    if !pids.is_empty() && !follow { cli::say(&[b"warning: PID ignored; --pid=PID is useful only when following"]); }
    let names = if o.free.is_empty() { vec![&b"-"[..]] } else { o.free };
    if follow && by_name && names.contains(&&b"-"[..]) { cli::die(1, &[b"cannot follow '-' by name"]) }
    let heads = heads.unwrap_or(names.len() > 1);
    let (mut st, mut first, mut files) = (0, true, vec![]);
    // From line 1 on is from after line 0 on.
    if on { n = n.saturating_sub(1); }
    if n == 0 && !on && !follow { return 0; }
    for f in names {
        let mut e = File { name: f, fd: -1, at: 0, id: (0, 0), regular: false, error: 0 };
        match open(f) {
            Err(x) => { cli::say(&[b"cannot open ", &named(f), b" for reading: ", &sys::strerr(x)]); st = 1; e.error = x; }
            Ok(fd) => {
                if heads { header(f, &mut first); }
                if let Some(s) = sys::do_fstat(fd) { e.id = (s.dev, s.ino); e.regular = s.mode & sys::S_IFMT == sys::S_IFREG; }
                e.fd = fd;
                match last(fd, n, bytes, on, eol, e.regular) {
                    Ok(at) => e.at = at,
                    Err(x) => { cli::say(&[b"error reading ", &named(if f == b"-" { b"standard input" } else { f }), b": ", &sys::strerr(x)]); st = 1; if x == 21 { if follow { cli::say(&[&prefix(f), b": cannot follow end of this type of file", if retry { b"" } else { b"; giving up on this name" }]); } close(fd); e.fd = -1; e.error = x; } }
                }
                if !follow { close(fd); }
            }
        }
        files.push(e);
    }
    if follow {
        // What went wrong before the first line can only be cured by trying again.
        if !retry { files.retain(|f| f.fd >= 0); }
        // The end of a pipe is the end.
        files.retain(|f| f.fd != 0 || f.regular || sys::do_fstat(0).map_or(false, |s| s.mode & sys::S_IFMT != sys::S_IFIFO));
        if files.is_empty() { if st != 0 { cli::say(&[b"no files remaining"]); } return st; }
        watch(files, by_name, retry, &pids, wait, heads, first);
        return st;
    }
    st
}
/// Where the last n lines before `end` start, looking no further back than `start`; None if there are fewer.
pub(crate) fn lines_from_end(fd: i32, start: u64, end: u64, mut n: u64, eol: u8) -> Result<Option<u64>, i32> {
    let mut b: Vec<u8> = Vec::with_capacity(SIZE);
    let mut at = end;
    while at > start {
        // Whole blocks, after the first.
        let from = ((at - 1) & !(SIZE as u64 - 1)).max(start);
        let mut got = 0;
        let want = (at - from) as usize;
        while got < want { let r = unsafe { rt::call(17, fd as usize, b.as_mut_ptr() as usize + got, want - got, from as usize + got, 0, 0) }; if r < 0 { return Err(-r as i32); } if r == 0 { break; } got += r as usize; } // pread64
        unsafe { b.set_len(got) };
        let mut t = &b[..];
        // The last line's own end doesn't count.
        if at == end && t.last() == Some(&eol) { t = &t[..t.len() - 1]; }
        let c = rt::count(t, eol) as u64;
        if c >= n { while n > 0 { let k = rt::memrchr(t, eol).unwrap(); n -= 1; if n == 0 { return Ok(Some(from + k as u64 + 1)); } t = &t[..k]; } }
        n -= c;
        at = from;
    }
    Ok(None)
}
/// Prints the end and returns the place reached.
fn last(fd: i32, n: u64, bytes: bool, on: bool, eol: u8, regular: bool) -> Result<u64, i32> {
    let here = unsafe { sys::lseek(fd, 0, 1) };
    let mut b = Buf::new(SIZE);
    if regular && here >= 0 {
        let size = sys::do_fstat(fd).map_or(0, |s| s.size as u64);
        let start = here as u64;
        // Files in /proc have no size.
        if size > 0 {
            if on && !bytes { skip(fd, n, eol, &mut b)?; } else {
                let to = if on { start.saturating_add(n) } else if bytes { size.saturating_sub(n).max(start) } else if n == 0 { size } else { lines_from_end(fd, start, size, n, eol)?.unwrap_or(start) };
                unsafe { sys::lseek(fd, to.min(i64::MAX as u64) as i64, 0) };
            }
            loop { let t = b.fill(fd, SIZE)?; if t.is_empty() { break; } cli::write(t); }
            return Ok(unsafe { sys::lseek(fd, 0, 1) } as u64);
        }
    }
    if on {
        if bytes { let mut left = n; while left > 0 { let k = b.fill(fd, left.min(SIZE as u64) as usize)?.len(); if k == 0 { break; } left -= k as u64; } } else { skip(fd, n, eol, &mut b)?; }
        let mut any = 0;
        loop { let t = b.fill(fd, SIZE)?; if t.is_empty() { return Ok(any); } any += t.len() as u64; cli::write(t); }
    }
    // Keeps no more than twice what is wanted.
    let (mut held, mut total, mut lines): (Vec<u8>, u64, u64) = (Vec::with_capacity(SIZE), 0, 0);
    let mut low = 0;
    loop {
        if held.capacity() - held.len() < SIZE { if low > held.len() / 2 { held.drain(..low); low = 0; } held.reserve(SIZE); }
        let old = held.len();
        let r = read(fd, unsafe { held.as_mut_ptr().add(old) }, SIZE);
        if r < 0 { return Err(-r as i32); }
        if r == 0 { break; }
        unsafe { held.set_len(old + r as usize) };
        total += r as u64;
        if bytes { low = held.len().saturating_sub(n.min(usize::MAX as u64) as usize); } else {
            lines += rt::count(&held[old..], eol) as u64;
            // One more than wanted, until it's known whether the text ends with a line end.
            while lines > n.saturating_add(1) { low += sys::find_byte(&held[low..], eol).unwrap() + 1; lines -= 1; }
        }
    }
    if !bytes { if held.last() != Some(&eol) && held.len() > low { lines += 1; } while lines > n { low += sys::find_byte(&held[low..], eol).map_or(held.len() - low, |k| k + 1); lines -= 1; } }
    cli::write(&held[low..]);
    Ok(total)
}
/// Reads past n lines and prints what came along.
fn skip(fd: i32, mut n: u64, eol: u8, b: &mut Buf) -> Result<(), i32> {
    while n > 0 {
        let t = b.fill(fd, SIZE)?;
        if t.is_empty() { return Ok(()); }
        let c = rt::count(t, eol) as u64;
        if c < n { n -= c; continue; }
        let mut i = 0;
        while n > 0 { i += sys::find_byte(&t[i..], eol).unwrap() + 1; n -= 1; }
        cli::write(&t[i..]);
    }
    Ok(())
}
/// Follows the files. The kernel says when something may have happened; then everything is looked at.
fn watch(mut files: Vec<File>, by_name: bool, retry: bool, pids: &[i32], wait: i32, heads: bool, mut first: bool) {
    let note = unsafe { rt::call(294, 0o2004000, 0, 0, 0, 0, 0) } as i32; // inotify_init1, CLOEXEC|NONBLOCK
    // MODIFY|ATTRIB|DELETE_SELF|MOVE_SELF on files; for names also what happens in their folders
    let add = |p: &[u8], mask: usize| unsafe { rt::call(254, note as usize, sys::cstr(p).as_ptr() as usize, mask, 0, 0, 0) >= 0 };
    let mut all = note >= 0;
    for f in &files {
        if f.name == b"-" { all = false; continue; }
        if f.fd >= 0 { all &= add(f.name, 0x2 | 0x4 | 0x400 | 0x800); }
        if by_name { let k = rt::memrchr(f.name, b'/'); all &= add(k.map_or(&b"."[..], |k| &f.name[..k.max(1)]), 0x100 | 0x80 | 0x200 | 0x40 | 0x4); }
    }
    if files.iter().any(|f| f.fd >= 0 && !f.regular) { all = false; }
    let mut b = Buf::new(SIZE);
    let mut shown = files.len() - 1;
    loop {
        let alive = pids.iter().any(|p| unsafe { sys::kill(*p, 0) } == 0 || sys::errno() == 1);
        for i in 0..files.len() {
            let f = &mut files[i];
            if by_name || f.fd < 0 && retry {
                let now = sys::do_stat(f.name, true).map(|s| (s.dev, s.ino));
                if now.is_none() && f.fd >= 0 { cli::say(&[&named(f.name), b" has become inaccessible: ", &sys::strerr(sys::errno())]); close(f.fd); f.fd = -1; f.error = 2; if !retry { continue; } }
                if let Some(id) = now { if f.fd < 0 || id != f.id { if let Ok(fd) = open(f.name) {
                    let s = sys::do_fstat(fd);
                    if s.map_or(false, |s| s.mode & sys::S_IFMT == sys::S_IFDIR) { close(fd); if f.error != 21 { f.error = 21; cli::say(&[&named(f.name), b" has been replaced with an untailable file"]); } continue; }
                    cli::say(&[&named(f.name), if f.fd < 0 && f.error != 0 && f.id == (0, 0) { b" has appeared;  following new file" } else if f.fd < 0 { b" has appeared;  following new file" } else { b" has been replaced;  following new file" }]);
                    close(f.fd);
                    (f.fd, f.id, f.at, f.error, f.regular) = (fd, id, 0, 0, s.map_or(false, |s| s.mode & sys::S_IFMT == sys::S_IFREG));
                    all &= add(f.name, 0x2 | 0x4 | 0x400 | 0x800);
                } } }
            }
            if f.fd < 0 { continue; }
            if f.regular {
                let size = sys::do_fstat(f.fd).map_or(0, |s| s.size as u64);
                if size < f.at { cli::say(&[&prefix(f.name), b": file truncated"]); f.at = 0; unsafe { sys::lseek(f.fd, 0, 0) }; }
                if size == f.at { continue; }
            } else if !ready(f.fd, 0) { continue; }
            while let Ok(t) = b.fill(f.fd, SIZE) {
                if t.is_empty() { break; }
                if heads && shown != i { header(f.name, &mut first); shown = i; }
                f.at += t.len() as u64;
                cli::write(t);
                if !f.regular && !ready(f.fd, 0) { break; }
            }
        }
        if by_name && !retry && files.iter().all(|f| f.fd < 0) { cli::die(1, &[b"no files remaining"]) }
        if !pids.is_empty() && !alive { return; }
        // Nobody may be reading any more.
        let mut p = [sys::Pollfd { fd: 1, events: 0, revents: 0 }, sys::Pollfd { fd: note, events: 1, revents: 0 }];
        unsafe { sys::poll(p.as_mut_ptr(), 1 + all as u64, if all && pids.is_empty() { -1 } else { wait }) };
        if p[0].revents & 0x18 != 0 { sys::set_signal(sys::SIGPIPE, 0); unsafe { sys::kill(sys::getpid(), sys::SIGPIPE) }; return; }
        if p[1].revents != 0 { let _ = b.fill(note, SIZE); }
    }
}
fn ready(fd: i32, t: i32) -> bool { let mut p = sys::Pollfd { fd, events: 1, revents: 0 }; unsafe { sys::poll(&mut p, 1, t) > 0 } }
