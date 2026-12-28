// What a script writes. For its first tenth of a second nothing leaves, so that the original can still take over as if nothing had
// been. After that output shows when the original's would. Files wait until the end, but in long scripts until they're closed;
// what they held before is kept until then.
use crate::prelude::*;
use crate::{g, over, val::*};
use bare::{cli, rt, sys};

/// What waits, in order, each with where it goes; the part of stdout that the original would hold back, and how much of that is in
/// its second buffer; how much was shown.
pub struct Out { held: Vec<(i32, Vec<u8>)>, late: Vec<u8>, second: usize, open: bool, timed: bool, pub shown: [usize; 3], /** Each line at once, or each piece. */ line: bool, all: bool, start: i64, /** Why nobody takes it any more, if so. */ pub broken: bool, why: i32 }
/// A file, its new text, and how much of that is written.
pub struct New { pub path: Vec<u8>, pub b: Rc<Vec<u8>>, done: usize }
/// The original's first buffer, for text, and its second.
const FULL: [usize; 2] = [8192, 128 << 10];
const WAIT: i64 = 100;
static mut BUSY: bool = false;
fn us() -> i64 { let t = sys::now(1); t.sec * 1_000_000 + t.nsec / 1000 }
impl Out { pub fn new(all: bool) -> Out { Out { held: vec![], late: vec![], second: 0, open: false, timed: false, shown: [0; 3], line: unsafe { sys::isatty(1) } == 1, all: all || rt::getenv(b"PYTHONUNBUFFERED").is_some_and(|v| !v.is_empty()), start: us(), broken: false, why: 0 } } }
pub fn age() -> i64 { (us() - g().out.start) / 1000 }
/// Whether starting over costs next to nothing, though the original may need a hundred times as long, and nobody saw anything.
pub fn cheap() -> bool { rt::getenv(b"BARE_PY_ONLY").is_none() && !g().out.open && g().undo.is_empty() && us() - g().out.start < 3000 }
pub fn print(fd: i32, b: &[u8]) { if fd == 2 { send(2, b); } else { pieces(&[b]); } }
/// To stdout, piece by piece: where they meet decides what goes out first.
pub fn pieces(v: &[&[u8]]) {
    let o = &mut g().out;
    for b in v { if b.len() >= FULL[0] { settle(o); } o.late.extend_from_slice(b); if o.late.len() - o.second >= FULL[0] { settle(o); } }
    if o.all || o.line && v.iter().any(|b| b.contains(&b'\n')) { flush(); }
    if o.why != 0 { let e = core::mem::take(&mut o.why); crate::err::os(e, b""); }
}
/// From the first buffer to the second, which goes out if there's no room.
fn settle(o: &mut Out) { let n = o.late.len() - o.second; if n > FULL[1] - o.second { send(1, &o.late[..o.second]); o.late.drain(..o.second); o.second = 0; } o.second += n; if n > FULL[1] { flush(); } }
pub fn flush() { let o = &mut g().out; o.second = 0; if !o.late.is_empty() { let mut b = core::mem::take(&mut o.late); send(1, &b); b.clear(); o.late = b; } }
fn send(fd: i32, b: &[u8]) {
    if b.is_empty() { return; }
    let o = &mut g().out; if o.open { return put(fd, b); }
    unsafe { BUSY = true; } match o.held.last_mut() { Some(h) if h.0 == fd => h.1.extend_from_slice(b), _ => o.held.push((fd, b.to_vec())) } unsafe { BUSY = false; }
    if age() >= WAIT { release(); } else if !o.timed { o.timed = true; let a = sys::Sigaction { handler: alarm as *const () as usize, flags: 0x14000000, restorer: rt::rt_sigreturn as *const () as usize, mask: 0 }; unsafe { sys::sigaction(14, &a, core::ptr::null_mut()); } timer(WAIT - age().min(WAIT - 1)); }
}
fn timer(ms: i64) { let t = [0i64, 0, 0, ms * 1000]; unsafe { rt::call(38, 0, t.as_ptr() as usize, 0, 0, 0, 0); } } // setitimer
/// The time is up. If something is being put in line just now, the next one lets it go.
extern "C" fn alarm(_: i32) { if unsafe { BUSY } { timer(5); } else { let e = sys::errno(); release(); unsafe { rt::ERRNO = e; } } }
fn put(fd: i32, b: &[u8]) { let o = &mut g().out; if fd == 1 && o.broken { return; } o.shown[fd as usize] += b.len(); if let Err(e) = sys::write_all(fd, b) { if fd == 1 { o.broken = true; o.why = e; } } }
fn release() { let o = &mut g().out; if o.open { return; } o.open = true; for (fd, b) in &o.held { put(*fd, b); } }
/// What's left once all is shown that the original would have shown by now.
pub fn rest() -> Vec<u8> { release(); timer(0); core::mem::take(&mut g().out.late) }
/// Everything out, at the end.
pub fn finish() {
    flush(); release(); timer(0); let o = &g().out; if !o.broken { return; }
    let e = if o.why == 0 { 32 } else { o.why }; let k = match e { 32 => "BrokenPipeError", _ => "OSError" }; let _ = sys::write_all(2, format!("Exception ignored while flushing sys.stdout:\n{k}: [Errno {e}] {}\n", String::from_utf8_lossy(&sys::strerr(e))).as_bytes());
}

// ---- files ----
/// A place for the new text of a file.
/// With: what it holds, and how much of that is on the disk (MAX: it's another text).
pub fn file(path: Vec<u8>, with: Option<(Vec<u8>, usize)>) -> Rc<Vec<u8>> { let g = g(); let i = g.files.iter().position(|f| f.path == path); match (i, with) { (Some(i), None) => { if g.files[i].b.len() < g.files[i].done { g.files[i].done = usize::MAX; } g.files[i].b.clone() } (_, w) => { let (b, done) = w.unwrap_or((vec![], usize::MAX)); let b = Rc::new(b); g.files.push(New { path, b: b.clone(), done }); b } } }
/// A file was closed: in a script that has been running for a while others may be waiting for it.
pub fn closed() { let g = g(); if !g.files.is_empty() && (age() > 1000 || g.files.iter().map(|f| f.b.len()).sum::<usize>() > 64 << 20) { flush_files(); } }
/// Writes what's new, and remembers what was there before.
pub fn flush_files() {
    let g = g();
    for f in &mut g.files {
        if f.done == f.b.len() { continue; }
        let first = !g.undo.iter().any(|u| u.0 == f.path); if first { g.undo.push((f.path.clone(), sys::read_file(&f.path).ok())); }
        let on = f.done <= f.b.len(); let fd = unsafe { sys::open(sys::cstr(&f.path).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_CLOEXEC | if on { sys::O_APPEND } else { sys::O_TRUNC }, 0o666) };
        if fd < 0 || sys::write_all(fd, if on { &f.b[f.done..] } else { &f.b[..] }).is_err() { cli::die(1, &[&f.path, b": ", &sys::strerr(sys::errno())]) }
        unsafe { sys::close(fd); } f.done = f.b.len();
    }
    // Those that nobody writes to any more are read from the disk again.
    g.files.retain(|f| !f.b.alone());
}
/// Everything as it was before the script.
fn undo() { for (p, b) in g().undo.iter().rev() { match b { None => unsafe { rt::call(87, sys::cstr(p).as_ptr() as usize, 0, 0, 0, 0, 0); }, Some(b) => { let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o666) }; if fd >= 0 { let _ = sys::write_all(fd, b); unsafe { sys::close(fd); } } } } } } // unlink
/// Before the original starts over. If some output has been shown, it gets a child for that, whose output is passed on from there.
pub fn give_way() {
    timer(0); undo(); let o = &g().out; if !o.open || o.shown == [0; 3] { return; }
    let (Some(a), Some(b)) = (sys::pipe(), sys::pipe()) else { over("no pipe") };
    // If both go to the same place they need one pipe, to stay in order.
    let one = matches!((sys::do_fstat(1), sys::do_fstat(2)), (Some(x), Some(y)) if (x.dev, x.ino) == (y.dev, y.ino));
    unsafe {
        let pid = sys::fork(); if pid == 0 { sys::dup2(a.1, 1); sys::dup2(if one { a.1 } else { b.1 }, 2); for f in [a.0, a.1, b.0, b.1] { sys::close(f); } return; }
        sys::close(a.1); sys::close(b.1); let mut skip = o.shown; if one { skip[1] += skip[2]; } let mut buf = vec![0u8; 64 << 10]; let mut p = [sys::Pollfd { fd: a.0, events: 1, revents: 0 }, sys::Pollfd { fd: b.0, events: 1, revents: 0 }];
        while p.iter().any(|p| p.fd >= 0) {
            if sys::poll(p.as_mut_ptr(), 2, -1) < 0 { continue; }
            for i in 0..2 { if p[i].fd >= 0 && p[i].revents != 0 { let n = sys::read(p[i].fd, buf.as_mut_ptr(), buf.len()); if n <= 0 { sys::close(p[i].fd); p[i].fd = -1; continue; } let k = skip[i + 1].min(n as usize); skip[i + 1] -= k; let _ = sys::write_all(i as i32 + 1, &buf[k..n as usize]); } }
        }
        let mut st = 0; while sys::waitpid(pid, &mut st, 0) < 0 {} if st & 127 != 0 { sys::set_signal(st & 127, 0); sys::kill(sys::getpid(), st & 127); } cli::exit(st >> 8 & 255)
    }
}
