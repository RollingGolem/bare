// Files and paths. What's written stays in memory for a while (see out.rs); what's read sees it.
use crate::prelude::*;
use crate::{came, err::{self, fail, kind as what}, g, iter::*, out, over, text::{arg, only}, val::*};
use bare::sys;

pub fn utf8(b: Vec<u8>) -> V { if core::str::from_utf8(&b).is_err() { over("text in another encoding") } s(b) }
/// What to do with bytes that aren't text: 0 fail, 1 a mark in their place, 2 leave them out.
pub fn soft(v: Option<&V>) -> u8 { match v.map(|v| v.bytes()) { None | Some(None) => 0, Some(Some(b"strict")) => 0, Some(Some(b"replace")) => 1, Some(Some(b"ignore")) => 2, _ => over("another way with errors") } }
pub fn decoded(b: &[u8], how: u8) -> Vec<u8> { let mut o = Vec::with_capacity(b.len()); for c in b.utf8_chunks() { o.extend(c.valid().bytes()); if how == 1 && !c.invalid().is_empty() { o.extend("\u{fffd}".bytes()); } } o }
/// With \n for \r\n and \r.
fn lines(b: &[u8]) -> Vec<u8> { let mut o = Vec::with_capacity(b.len()); let mut i = 0; while i < b.len() { if b[i] == b'\r' { o.push(b'\n'); if b.get(i + 1) == Some(&b'\n') { i += 1; } } else { o.push(b[i]); } i += 1; } o }
/// As a file is read in text mode, without a copy if there's nothing to change.
fn whole(t: Str, as_is: bool, how: u8) -> File {
    let good = core::str::from_utf8(t.b()).is_ok(); let ends = t.b().contains(&b'\r'); if ends && as_is { over("line ends") }
    if !good { if how == 0 { return File::In(t, 0, 0); } let t = decoded(t.b(), how); return File::In(Str::new(&if ends { lines(&t) } else { t }), 0, 2); }
    File::In(if ends { Str::new(&lines(t.b())) } else { t }, 0, 2)
}
/// A file, what was read from it but not used, where that starts, and whether it's bytes.
pub struct Big { fd: i32, b: Vec<u8>, at: usize, bin: bool, how: u8 }
const PIECE: usize = 256 << 10;
impl Drop for Big { fn drop(&mut self) { if self.fd > 0 { unsafe { sys::close(self.fd); } } } }
impl Big {
    /// More of it, behind what's left. False at the end.
    fn more(&mut self) -> bool {
        self.b.drain(..self.at); self.at = 0; let n = self.b.len(); self.b.reserve(PIECE);
        let k = if self.fd == 0 { came(&mut self.b, PIECE) } else { let k = unsafe { sys::read(self.fd, self.b.as_mut_ptr().add(n), PIECE) }; if k > 0 { unsafe { self.b.set_len(n + k as usize); } } k as isize }; if k < 0 { over("a file that can't be read") }
        if !self.bin && self.b[n..].contains(&b'\r') { over("line ends in a big file") } k > 0
    }
    fn line(&mut self) -> V {
        let mut from = 0;
        let n = loop { match bare::rt::memchr(&self.b[self.at + from..], b'\n') { Some(k) => break from + k + 1, None => { from = self.b.len() - self.at; if !self.more() { break from; } } } };
        let r = &self.b[self.at..self.at + n]; self.at += n; if !self.bin && core::str::from_utf8(r).is_err() { if self.how == 0 { over("text in another encoding") } return s(decoded(r, self.how)); } give(r, self.bin)
    }
}
/// For reading: all of it at once, unless it's big and may be gone through line by line.
fn reader(p: &[u8], bin: bool, nl: bool, how: u8) -> File {
    let t = if let Some(b) = waiting(p) { Str::new(b) } else {
        let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), sys::O_CLOEXEC, 0) }; if fd < 0 { err::os(sys::errno(), p) }
        let size = match sys::do_fstat(fd) { Some(s) if s.mode & 0o170000 == 0o100000 => s.size, Some(s) if s.mode & 0o170000 == 0o040000 => { unsafe { sys::close(fd); } err::os(21, p) } _ => over("an odd file") };
        if size > PIECE as i64 * 2 { return File::Big(Box::new(Big { fd, b: vec![], at: 0, bin, how })); }
        let t = Str::read(fd, size as usize).unwrap_or_else(|| over("a file that can't be read")); unsafe { sys::close(fd) }; t
    };
    if bin { File::In(t, 0, 1) } else { whole(t, nl, how) }
}
/// All that's left of a big one.
fn rest(l: &Rc<File>) {
    let File::Big(f) = l.m() else { return }; if f.fd == 0 { while f.more() {} let t = Str::new(&f.b); let bin = f.bin; *l.m() = if bin { File::In(t, 0, 1) } else { whole(t, false, 0) }; return; }
    let size = sys::do_fstat(f.fd).map_or(0, |s| s.size as usize); let (t, bin, how) = (if f.b.is_empty() { Str::read(f.fd, size) } else { Str::read(f.fd, size).map(|t| Str::cat(&f.b[f.at..], t.b())) }.unwrap_or_else(|| over("a file that can't be read")), f.bin, f.how); *l.m() = if bin { File::In(t, 0, 1) } else { whole(t, false, how) };
}
pub fn plain(v: Option<&V>) { match v { None | Some(V::None) => {} Some(e) if e.bytes().is_some_and(|e| matches!(&e.to_ascii_lowercase()[..], b"utf-8" | b"utf8")) => {} _ => over("another encoding") } }
pub fn name(v: &V) -> Vec<u8> { match v { V::Path(s) => s.b().to_vec(), _ => v.bytes().unwrap_or_else(|| if let V::Int(_) | V::Bytes(_) | V::Bool(_) = v { over("such a file") } else { fail!(TypeError, "expected str, bytes or os.PathLike object, not {}", what(v)) }).to_vec() } }
fn key(p: &[u8]) -> Vec<u8> {
    let mut b = [0u8; 4096];
    if unsafe { !sys::realpath(sys::cstr(p).as_ptr(), b.as_mut_ptr()).is_null() } { let n = b.iter().position(|c| *c == 0).unwrap(); return b[..n].to_vec(); }
    if p.first() == Some(&b'/') { p.to_vec() } else { [&sys::cwd().unwrap_or_default()[..], b"/", p].concat() }
}
fn waiting(p: &[u8]) -> Option<&'static Rc<Vec<u8>>> { if g().files.is_empty() { return None; } let k = key(p); g().files.iter().find(|f| f.path == k).map(|f| &f.b) }
/// Empties it, or goes on at its end; really, when the script is done.
fn create(p: &[u8], with: &[u8], on: bool) -> Rc<Vec<u8>> {
    if let Some(b) = waiting(p) { if !on { b.m().clear(); } b.m().extend_from_slice(with); return out::file(key(p), None); }
    let may = |p: &[u8], how: i32| if unsafe { sys::access(sys::cstr(p).as_ptr(), how) } != 0 { Some(sys::errno()) } else { None }; let mut old = None;
    let bad = match sys::do_stat(p, true) {
        Some(s) => match s.mode & 0o170000 { 0o040000 => Some(21), 0o100000 => may(p, 2).or_else(|| { if on { old = sys::read_file(p).ok(); if old.is_none() { over("a file that can't be read") } } None }), _ => over("an odd file") },
        None => { let d = &p[..p.iter().rposition(|c| *c == b'/').map_or(0, |k| k + 1)]; let d = if d.is_empty() { b"." } else { d }; if p.is_empty() { Some(2) } else if p.ends_with(b"/") || sys::do_stat(p, false).is_some() { over("an odd file") } else { may(d, 0).or_else(|| if sys::is_dir(d) { may(d, 3) } else { Some(20) }) } }
    };
    if let Some(e) = bad { err::os(e, p) }
    let done = old.as_ref().map_or(usize::MAX, |o| o.len()); let mut b = old.unwrap_or_default(); b.extend_from_slice(with); out::file(key(p), Some((b, done)))
}
pub fn open(a: &[V], kw: &[(u32, V)]) -> V {
    only(a, 2, kw, &[N::mode, N::encoding, N::errors, N::newline]);
    plain(arg(a, kw, 9, N::encoding));
    let p = name(a.first().unwrap_or_else(|| over("a missing argument")));
    let m = match arg(a, kw, 1, N::mode) { None => b"r".to_vec(), Some(m) => m.bytes().unwrap_or_else(|| over("such a mode")).to_vec() };
    let bin = m.contains(&b'b');
    let nl = match arg(a, kw, 9, N::newline) { None | Some(V::None) => false, _ => true }; let how = soft(arg(a, kw, 9, N::errors));
    V::File(Rc::new(match &m.iter().copied().filter(|c| !b"bt".contains(c)).collect::<Vec<u8>>()[..] {
        b"r" => reader(&p, bin, nl, how),
        b"w" => { if nl && arg(a, kw, 9, N::newline).and_then(|v| v.bytes()).is_some_and(|b| b.contains(&b'\r')) { over("line ends") } File::Out(Writer(create(&p, b"", false)), bin) }
        b"a" => File::Out(Writer(create(&p, b"", true)), bin),
        _ => over("such a mode"),
    }))
}
fn stdin(l: &Rc<File>) { if let File::Stdin = **l { *l.m() = File::Big(Box::new(Big { fd: 0, b: vec![], at: 0, bin: false, how: 0 })); } }
/// Certain that it's text, or bytes.
fn checked(t: &Str, bin: &mut u8, all: bool) -> bool { if *bin == 0 { if !all { over("text in another encoding") } if g().soon.is_none() { g().soon = Some((s("import io; io.TextIOWrapper(io.BytesIO(b'\\xff'), encoding='utf-8').read()"), vec![])); } err::no_text(t.b(), "", vec![]) } *bin == 1 }
fn give(b: &[u8], bin: bool) -> V { if bin { raw(b) } else { s(b) } }
pub fn line(l: &Rc<File>) -> V {
    stdin(l); if let File::Big(f) = l.m() { return f.line(); }
    let File::In(t, at, bin) = l.m() else { unread(l) }; let bin = checked(t, bin, false);
    let r = &t.b()[*at..]; let n = bare::rt::memchr(r, b'\n').map_or(r.len(), |k| k + 1); *at += n; give(&r[..n], bin)
}
fn unread(l: &File) -> ! { if let File::Shut = l { fail!(ValueError, "I/O operation on closed file.") } over("reading such a file") }
pub fn method(l: &Rc<File>, n: N, a: &[V]) -> V {
    let out = |v: &V| -> usize {
        let Some(t) = v.text() else { let (V::Bytes(b), File::Out(o, true)) = (v, l.m()) else { if let (File::Out(_, false), V::None | V::Int(_) | V::Float(_) | V::List(_) | V::Dict(_) | V::Tuple(_) | V::Bool(_)) = (l.m(), v) { fail!(TypeError, "write() argument must be str, not {}", what(v)) } over("writing such a thing") }; o.0.m().extend_from_slice(b.b()); return b.b().len(); };
        match l.m() { File::Out(o, false) => o.0.m().extend_from_slice(t.b), File::Stdout => out::print(1, t.b), File::Stderr => out::print(2, t.b), File::Shut => fail!(ValueError, "I/O operation on closed file."), _ => over("writing to such a file") } t.len()
    };
    match n {
        N::read => {
            stdin(l); rest(l); let File::In(t, at, bin) = l.m() else { unread(l) }; let bin = &checked(t, bin, true);
            match a.first() { None | Some(V::None | V::Int(-1)) => { let r = if *at == 0 && *bin { V::Bytes(t.clone()) } else if *at == 0 && t.b().len() > 14 { V::Str(t.clone()) } else { give(&t.b()[*at..], *bin) }; *at = t.b().len(); r } Some(V::Int(n)) if *n >= 0 => { let e = if *bin { (*at + *n as usize).min(t.b().len()) } else { *at + Text::from(&t.b()[*at..]).byte(*n as usize) }; let r = give(&t.b()[*at..e], *bin); *at = e; r } _ => over("such an argument") }
        }
        N::readline if a.is_empty() => line(l),
        N::readlines if a.is_empty() => list(all(&V::File(l.clone()))),
        N::write if a.len() == 1 => V::Int(out(&a[0]) as i64),
        N::writelines if a.len() == 1 => { each(&a[0], &mut |x| { out(&x); true }); V::None }
        N::flush => { match l.m() { File::Stdout => out::flush(), File::Out(..) if out::age() > 100 => out::flush_files(), _ => {} } V::None } N::close => { if !matches!(**l, File::Stdin | File::Stdout | File::Stderr) { *l.m() = File::Shut; } V::None }
        _ => over("a method of files"),
    }
}

// ---- paths ----
fn tidy(p: &[u8]) -> V {
    let root = p.first() == Some(&b'/'); if p.starts_with(b"//") { over("such a path") }
    let v: Vec<&[u8]> = p.split(|c| *c == b'/').filter(|c| !c.is_empty() && *c != b".").collect();
    let b = v.join(&b'/'); V::Path(Str::new(&if root { [b"/", &b[..]].concat() } else if b.is_empty() { b".".to_vec() } else { b }))
}
pub fn make(a: &[V]) -> V { odd(a); let mut p = b"".to_vec(); for x in a { let x = name(x); p = if x.first() == Some(&b'/') || p.is_empty() { x } else { [&p[..], b"/", &x].concat() }; } tidy(&p) }
pub fn join(p: &V, q: &V) -> V { make(&[p.clone(), q.clone()]) }
fn odd(a: &[V]) { if a.iter().any(|a| !matches!(a, V::Path(_)) && a.text().is_none()) { over("such a file") } }
fn last(p: &[u8]) -> &[u8] { let n = &p[p.iter().rposition(|c| *c == b'/').map_or(0, |k| k + 1)..]; if n == b"." { b"" } else { n } }
fn dot(n: &[u8]) -> usize { match n.iter().rposition(|c| *c == b'.') { Some(k) if n[..k].iter().any(|c| *c != b'.') && k + 1 < n.len() => k, _ => n.len() } }
fn up(p: &[u8]) -> V { match p.iter().rposition(|c| *c == b'/') { Some(0) => s("/"), Some(k) => s(&p[..k]), None => s(".") } }
pub fn attr(p: &Str, n: N) -> Option<V> {
    let l = last(p.b());
    Some(match n { N::name => s(l), N::stem => s(&l[..dot(l)]), N::suffix => s(&l[dot(l)..]), N::parent => V::Path(Str::new(&name(&up(p.b())))), N::parts => { let mut v: Vec<V> = p.b().split(|c| *c == b'/').filter(|c| !c.is_empty() && *c != b".").map(s).collect(); if p.b().first() == Some(&b'/') { v.insert(0, s("/")); } tuple(v) } N::parents => over("parents"), _ => return None })
}
fn home(p: &[u8]) -> Vec<u8> { if p.first() != Some(&b'~') { return p.to_vec(); } if p.len() > 1 && p[1] != b'/' { over("another home") } [bare::rt::getenv(b"HOME").unwrap_or_else(|| over("no home")), &p[1..]].concat() }
/// 0 if it isn't there, or its kind.
fn kind(p: &[u8]) -> u32 { if waiting(p).is_some() { return 0o100000; } sys::do_stat(p, true).map_or(0, |s| s.mode & 0o170000) }
fn stat(p: &[u8], again: &str) -> sys::Stat { if waiting(p).is_some() { out::flush_files(); } sys::do_stat(p, true).unwrap_or_else(|| err::os_inside(sys::errno(), p, again, vec![s(p)])) }
fn names(p: &[u8], again: &str) -> Vec<Vec<u8>> {
    if !g().files.is_empty() { out::flush_files(); }
    let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) }; if fd < 0 { let e = sys::errno(); if again.is_empty() { err::os(e, p) } err::os_inside(e, p, again, vec![s(p)]) }
    let l = sys::list(fd).unwrap_or_else(|_| over("a folder that can't be read")); unsafe { sys::close(fd) };
    sys::entries(&l).map(|e| e.2[..e.2.len() - 1].to_vec()).filter(|n| n != b"." && n != b"..").collect()
}
fn fits(p: &[u8], n: &[u8]) -> bool { match p.first() { None => n.is_empty(), Some(b'*') => (0..=n.len()).any(|k| fits(&p[1..], &n[k..])), Some(b'?') => !n.is_empty() && fits(&p[1..], &n[n.iter().skip(1).position(|c| c & 0xC0 != 0x80).map_or(n.len(), |k| k + 1)..]), Some(c) => n.first() == Some(c) && fits(&p[1..], &n[1..]) } }
/// Hidden: whether a pattern finds hidden names, as it does for paths.
pub fn glob(pat: &[u8], hidden: bool) -> Vec<Vec<u8>> {
    if bare::sys::find(pat, b"**").is_some() || pat.contains(&b'[') || pat.ends_with(b"/") || bare::sys::find(pat, b"//").is_some() { over("such a pattern") }
    let mut v: Vec<Vec<u8>> = vec![if pat.first() == Some(&b'/') { b"/".to_vec() } else { vec![] }];
    let parts: Vec<&[u8]> = pat.split(|c| *c == b'/').filter(|c| !c.is_empty()).collect();
    for (i, c) in parts.iter().enumerate() {
        let magic = c.iter().any(|c| b"*?".contains(c)); let end = i + 1 == parts.len(); let mut o = vec![];
        for d in v {
            let with = |n: &[u8]| if d.is_empty() || d.ends_with(b"/") { [&d[..], n].concat() } else { [&d[..], b"/", n].concat() };
            if !magic { let p = with(c); if !end || sys::do_stat(&p, false).is_some() { o.push(p); } continue; }
            let from = if d.is_empty() { &b"."[..] } else { &d }; if !sys::is_dir(from) { continue; }
            for n in names(from, "") { if (hidden || c[0] == b'.' || n[0] != b'.') && fits(c, &n) { let p = with(&n); if end || sys::is_dir(&p) { o.push(p); } } }
        }
        v = o;
    }
    v
}
fn text(p: &Str, bin: bool, nl: bool, how: u8) -> V { g().soon = Some((s(if bin { "import pathlib; pathlib.Path(a[0]).read_bytes()" } else { "import pathlib; pathlib.Path(a[0]).read_text()" }), vec![s(p.b())])); let l = Rc::new(reader(p.b(), bin, nl, how)); let r = method(&l, N::read, &[]); g().soon = None; r }
fn put(p: &[u8], b: &[u8]) { g().soon = Some((s("import pathlib; pathlib.Path(a[0]).write_text('')"), vec![s(p)])); let w = Writer(create(p, b, false)); g().soon = None; drop(w); }
pub fn path(p: &Str, n: N, a: &[V], kw: &[(u32, V)]) -> V {
    let b = p.b();
    let read = |k: usize| { only(a, k + 1, kw, &[N::encoding, N::errors, N::newline]); plain(arg(a, kw, 0, N::encoding)); };
    match n {
        N::read_text => { read(1); text(p, false, arg(a, kw, 9, N::newline).is_some(), soft(arg(a, kw, 1, N::errors))) }
        N::read_bytes => text(p, true, false, 0),
        N::write_text => { only(a, 2, kw, &[N::encoding, N::errors, N::newline]); plain(arg(a, kw, 1, N::encoding)); if arg(a, kw, 9, N::newline).is_some_and(|v| v.bytes().is_none_or(|b| b.contains(&b'\r'))) { over("line ends") } let Some(t) = a.first().and_then(|v| v.text()) else { if let Some(V::None | V::Int(_) | V::List(_) | V::Dict(_)) = a.first() { err::inside(N::TypeError, vec![s(format!("data must be str, not {}", what(&a[0])))], "import pathlib; pathlib.Path(a[0]).write_text(a[1])", vec![s(b), V::None]) } over("writing such a thing") }; put(b, t.b); V::Int(t.len() as i64) }
        N::write_bytes => { let Some(V::Bytes(t)) = a.first() else { over("writing such a thing") }; put(b, t.b()); V::Int(t.b().len() as i64) }
        N::open => { let mut v = vec![V::Path(p.clone())]; v.extend_from_slice(a); g().soon = Some((s("import pathlib; pathlib.Path(a[0]).open(a[1])"), vec![s(b), arg(a, kw, 0, N::mode).cloned().unwrap_or(s("r"))])); let r = open(&v, kw); g().soon = None; r }
        _ if !kw.is_empty() => over("an argument"),
        N::exists => V::Bool(kind(b) != 0), N::is_file => V::Bool(kind(b) == 0o100000), N::is_dir => V::Bool(kind(b) == 0o040000),
        N::stat => { let t = stat(b, "import pathlib; pathlib.Path(a[0]).stat()"); V::Stat(Rc::new((t.size, t.mtime as f64 + t.mtimensec as f64 * 1e-9))) }
        N::expanduser => tidy(&home(b)), N::as_posix => s(b), N::joinpath => { let mut v = vec![V::Path(p.clone())]; v.extend_from_slice(a); make(&v) }
        N::with_name | N::with_suffix => { let l = last(b); let Some(x) = a.first().and_then(|v| v.text()) else { over("such an argument") }; if l.is_empty() || x.b.is_empty() || x.b.contains(&b'/') { over("such a name") } let d = &b[..b.len() - l.len()]; V::Path(Str::new(&if n == N::with_name { [d, x.b].concat() } else { if x.b[0] != b'.' { over("such a name") } [d, &l[..dot(l)], x.b].concat() })) }
        N::iterdir => iter(names(b, "import pathlib; pathlib.Path(a[0]).iterdir()").into_iter().map(|n| make(&[V::Path(p.clone()), s(n)])).collect()),
        N::glob => { let Some(x) = a.first().and_then(|v| v.text()) else { over("such an argument") }; if x.b.first() == Some(&b'/') || b.iter().any(|c| b"*?[".contains(c)) { over("such a pattern") } iter(glob(&if b == b"." { x.b.to_vec() } else if b == b"/" { [b, x.b].concat() } else { [b, b"/", x.b].concat() }, true).into_iter().map(|p| tidy(&p)).collect()) }
        _ => over("a method of paths"),
    }
}
/// os.path's and os' own.
pub fn of(n: N, a: &[V]) -> V {
    if a.is_empty() && n != N::listdir { over("a missing argument") }
    if a.len() > 1 && n != N::join { over("an argument") }
    odd(a);
    let p = a.first().map_or(b".".to_vec(), name); let cut = p.iter().rposition(|c| *c == b'/').map_or(0, |k| k + 1);
    match n {
        N::join => { let mut o = p; for x in &a[1..] { let x = name(x); if x.first() == Some(&b'/') { o = x; } else { if !o.is_empty() && !o.ends_with(b"/") { o.push(b'/'); } o.extend(x); } } s(o) }
        N::exists => V::Bool(kind(&p) != 0), N::isfile => V::Bool(kind(&p) == 0o100000), N::isdir => V::Bool(kind(&p) == 0o040000),
        N::basename => s(&p[cut..]), N::dirname => { let mut d = &p[..cut]; if d.iter().any(|c| *c != b'/') { while d.ends_with(b"/") { d = &d[..d.len() - 1]; } } s(d) }
        N::getsize => V::Int(stat(&p, "import os; os.path.getsize(a[0])").size), N::getmtime => { let t = stat(&p, "import os; os.path.getmtime(a[0])"); V::Float(t.mtime as f64 + t.mtimensec as f64 * 1e-9) }, N::expanduser => s(home(&p)), N::listdir => list(names(&p, "").into_iter().map(utf8).collect()),
        N::splitext => { let l = &p[cut..]; let k = match l.iter().rposition(|c| *c == b'.') { Some(k) if l[..k].iter().any(|c| *c != b'.') => k, _ => l.len() }; tuple(vec![s(&p[..cut + k]), s(&l[k..])]) }
        _ => over("a part of os"),
    }
}
