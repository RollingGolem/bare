// Files and paths. What's written stays in memory until the script ends; what's read sees it.
use crate::prelude::*;
use crate::{came, g, iter::*, over, text::{arg, only}, val::*};
use bare::sys;

pub fn utf8(b: Vec<u8>) -> V { if core::str::from_utf8(&b).is_err() { over("text in another encoding") } s(b) }
/// As read from a file in text mode.
fn lines(b: Vec<u8>, as_is: bool) -> Vec<u8> {
    if core::str::from_utf8(&b).is_err() { over("text in another encoding") }
    if !b.contains(&b'\r') { return b; }
    if as_is { over("line ends") }
    let mut o = Vec::with_capacity(b.len()); let mut i = 0;
    while i < b.len() { if b[i] == b'\r' { o.push(b'\n'); if b.get(i + 1) == Some(&b'\n') { i += 1; } } else { o.push(b[i]); } i += 1; }
    o
}
/// The same without a copy, if there's nothing to change.
fn whole(t: Str, as_is: bool) -> Str { if core::str::from_utf8(t.b()).is_err() { over("text in another encoding") } if t.b().contains(&b'\r') { Str::new(&lines(t.b().to_vec(), as_is)) } else { t } }
/// A file, what was read from it but not used, where that starts, and whether it's bytes.
pub struct Big { fd: i32, b: Vec<u8>, at: usize, bin: bool }
const PIECE: usize = 256 << 10;
impl Drop for Big { fn drop(&mut self) { unsafe { sys::close(self.fd); } } }
impl Big {
    /// More of it, behind what's left. False at the end.
    fn more(&mut self) -> bool {
        self.b.drain(..self.at); self.at = 0; let n = self.b.len(); self.b.reserve(PIECE);
        let k = unsafe { sys::read(self.fd, self.b.as_mut_ptr().add(n), PIECE) }; if k < 0 { over("a file that can't be read") }
        unsafe { self.b.set_len(n + k as usize); } if !self.bin && self.b[n..].contains(&b'\r') { over("line ends in a big file") } k > 0
    }
    fn line(&mut self) -> V {
        let mut from = 0;
        let n = loop { match bare::rt::memchr(&self.b[self.at + from..], b'\n') { Some(k) => break from + k + 1, None => { from = self.b.len() - self.at; if !self.more() { break from; } } } };
        let r = &self.b[self.at..self.at + n]; self.at += n; if !self.bin && core::str::from_utf8(r).is_err() { over("text in another encoding") } give(r, self.bin)
    }
}
/// For reading: all of it at once, unless it's big and may be gone through line by line.
fn reader(p: &[u8], bin: bool, nl: bool) -> File {
    if waiting(p).is_none() {
        let st = match sys::do_stat(p, true) { Some(s) if s.mode & 0o170000 == 0o100000 => s, _ => over("no such file") };
        let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), sys::O_CLOEXEC, 0) }; if fd < 0 { over("a file that can't be read") }
        if st.size > PIECE as i64 * 2 { return File::Big(Box::new(Big { fd, b: vec![], at: 0, bin })); }
        let t = Str::read(fd, st.size as usize).unwrap_or_else(|| over("a file that can't be read")); unsafe { sys::close(fd) }; return File::In(if bin { t } else { whole(t, nl) }, 0, bin);
    }
    let b = load(p); File::In(Str::new(&if bin { b } else { lines(b, nl) }), 0, bin)
}
/// All that's left of a big one.
fn rest(l: &Rc<File>) { if let File::Big(f) = l.m() { let size = sys::do_fstat(f.fd).map_or(0, |s| s.size as usize); let (t, bin) = (if f.b.is_empty() { Str::read(f.fd, size) } else { Str::read(f.fd, size).map(|t| Str::cat(&f.b[f.at..], t.b())) }.unwrap_or_else(|| over("a file that can't be read")), f.bin); *l.m() = File::In(if bin { t } else { whole(t, false) }, 0, bin); } }
pub fn plain(v: Option<&V>) { match v { None | Some(V::None) => {} Some(e) if e.bytes().is_some_and(|e| matches!(&e.to_ascii_lowercase()[..], b"utf-8" | b"utf8")) => {} _ => over("another encoding") } }
pub fn name(v: &V) -> Vec<u8> { match v { V::Path(s) => s.b().to_vec(), _ => v.bytes().unwrap_or_else(|| over("such a file")).to_vec() } }
fn key(p: &[u8]) -> Vec<u8> {
    let mut b = [0u8; 4096];
    if unsafe { !sys::realpath(sys::cstr(p).as_ptr(), b.as_mut_ptr()).is_null() } { let n = b.iter().position(|c| *c == 0).unwrap(); return b[..n].to_vec(); }
    if p.first() == Some(&b'/') { p.to_vec() } else { [&sys::cwd().unwrap_or_default()[..], b"/", p].concat() }
}
fn waiting(p: &[u8]) -> Option<&'static Rc<Vec<u8>>> { if g().files.is_empty() { return None; } let k = key(p); g().files.iter().find(|f| f.0 == k).map(|f| &f.1) }
pub fn load(p: &[u8]) -> Vec<u8> {
    if let Some(b) = waiting(p) { return b.to_vec(); }
    match sys::do_stat(p, true) { Some(s) if s.mode & 0o170000 == 0o100000 => {} _ => over("no such file") }
    sys::read_file(p).unwrap_or_else(|_| over("a file that can't be read"))
}
/// Empties it, once the script is done.
fn create(p: &[u8], with: Vec<u8>) -> Rc<Vec<u8>> {
    if let Some(b) = waiting(p) { *b.m() = with; return b.clone(); }
    match sys::do_stat(p, true) {
        Some(s) => if s.mode & 0o170000 != 0o100000 || unsafe { sys::access(sys::cstr(p).as_ptr(), 2) } != 0 { over("a file that can't be written") },
        None => { let d = &p[..p.iter().rposition(|c| *c == b'/').map_or(0, |k| k + 1)]; if p.is_empty() || p.ends_with(b"/") || sys::do_stat(p, false).is_some() || unsafe { sys::access(sys::cstr(if d.is_empty() { b"." } else { d }).as_ptr(), 3) } != 0 { over("a file that can't be written") } }
    }
    let b = Rc::new(with); g().files.push((key(p), b.clone())); b
}
pub fn open(a: &[V], kw: &[(u32, V)]) -> V {
    only(a, 2, kw, &[N::mode, N::encoding, N::errors, N::newline]);
    plain(arg(a, kw, 9, N::encoding));
    let p = name(a.first().unwrap_or_else(|| over("a missing argument")));
    let m = match arg(a, kw, 1, N::mode) { None => b"r".to_vec(), Some(m) => m.bytes().unwrap_or_else(|| over("such a mode")).to_vec() };
    let bin = m.contains(&b'b');
    let nl = match arg(a, kw, 9, N::newline) { None | Some(V::None) => false, _ => true };
    V::File(Rc::new(match &m.iter().copied().filter(|c| !b"bt".contains(c)).collect::<Vec<u8>>()[..] {
        b"r" => reader(&p, bin, nl),
        b"w" => { if nl && arg(a, kw, 9, N::newline).and_then(|v| v.bytes()).is_some_and(|b| b.contains(&b'\r')) { over("line ends") } File::Out(create(&p, vec![]), bin) }
        b"a" => { let b = if waiting(&p).is_some() || sys::do_stat(&p, true).is_some() { load(&p) } else { vec![] }; File::Out(create(&p, b), bin) }
        _ => over("such a mode"),
    }))
}
fn stdin(l: &Rc<File>) { if let File::Stdin = **l { let b = if g().stdin.is_some() { vec![] } else { came().to_vec() }; g().stdin = Some(vec![]); *l.m() = File::In(Str::new(&lines(b, false)), 0, false); } }
fn give(b: &[u8], bin: bool) -> V { if bin { raw(b) } else { s(b) } }
pub fn line(l: &Rc<File>) -> V {
    stdin(l); if let File::Big(f) = l.m() { return f.line(); }
    let File::In(t, at, bin) = l.m() else { over("reading such a file") };
    let r = &t.b()[*at..]; let n = bare::rt::memchr(r, b'\n').map_or(r.len(), |k| k + 1); *at += n; give(&r[..n], *bin)
}
pub fn method(l: &Rc<File>, n: N, a: &[V]) -> V {
    let out = |v: &V| -> usize {
        let Some(t) = v.text() else { let (V::Bytes(b), File::Out(o, true)) = (v, l.m()) else { over("writing such a thing") }; o.m().extend_from_slice(b.b()); return b.b().len(); };
        match l.m() { File::Out(o, false) => o.m().extend_from_slice(t.b), File::Stdout => print(1, t.b), File::Stderr => print(2, t.b), _ => over("writing to such a file") } t.len()
    };
    match n {
        N::read => {
            stdin(l); rest(l); let File::In(t, at, bin) = l.m() else { over("reading such a file") };
            match a.first() { None | Some(V::None | V::Int(-1)) => { let r = if *at == 0 && *bin { V::Bytes(t.clone()) } else if *at == 0 && t.b().len() > 14 { V::Str(t.clone()) } else { give(&t.b()[*at..], *bin) }; *at = t.b().len(); r } Some(V::Int(n)) if *n >= 0 => { let e = if *bin { (*at + *n as usize).min(t.b().len()) } else { *at + Text::from(&t.b()[*at..]).byte(*n as usize) }; let r = give(&t.b()[*at..e], *bin); *at = e; r } _ => over("such an argument") }
        }
        N::readline if a.is_empty() => line(l),
        N::readlines if a.is_empty() => list(all(&V::File(l.clone()))),
        N::write if a.len() == 1 => V::Int(out(&a[0]) as i64),
        N::writelines if a.len() == 1 => { each(&a[0], &mut |x| { out(&x); true }); V::None }
        N::close | N::flush => V::None,
        _ => over("a method of files"),
    }
}
pub fn print(fd: i32, b: &[u8]) { let o = if fd == 1 { &mut g().out } else { &mut g().err }; o.extend_from_slice(b); if o.len() > 64 << 20 { over("a lot of output") } }

// ---- paths ----
fn tidy(p: &[u8]) -> V {
    let root = p.first() == Some(&b'/'); if p.starts_with(b"//") { over("such a path") }
    let v: Vec<&[u8]> = p.split(|c| *c == b'/').filter(|c| !c.is_empty() && *c != b".").collect();
    let b = v.join(&b'/'); V::Path(Str::new(&if root { [b"/", &b[..]].concat() } else if b.is_empty() { b".".to_vec() } else { b }))
}
pub fn make(a: &[V]) -> V { let mut p = b"".to_vec(); for x in a { let x = name(x); p = if x.first() == Some(&b'/') || p.is_empty() { x } else { [&p[..], b"/", &x].concat() }; } tidy(&p) }
pub fn join(p: &V, q: &V) -> V { make(&[p.clone(), q.clone()]) }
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
fn stat(p: &[u8]) -> sys::Stat { if waiting(p).is_some() { over("the size of a changed file") } sys::do_stat(p, true).unwrap_or_else(|| over("no such file")) }
fn names(p: &[u8]) -> Vec<Vec<u8>> {
    if !g().files.is_empty() { over("a folder that may have changed") }
    let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) }; if fd < 0 { over("no such folder") }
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
            for n in names(from) { if (hidden || c[0] == b'.' || n[0] != b'.') && fits(c, &n) { let p = with(&n); if end || sys::is_dir(&p) { o.push(p); } } }
        }
        v = o;
    }
    v
}
fn text(p: &Str, bin: bool, nl: bool) -> V { let l = Rc::new(reader(p.b(), bin, nl)); method(&l, N::read, &[]) }
pub fn path(p: &Str, n: N, a: &[V], kw: &[(u32, V)]) -> V {
    let b = p.b();
    let read = |k: usize| { only(a, k, kw, &[N::encoding, N::errors, N::newline]); plain(arg(a, kw, 0, N::encoding)); };
    match n {
        N::read_text => { read(1); text(p, false, arg(a, kw, 9, N::newline).is_some()) }
        N::read_bytes => text(p, true, false),
        N::write_text => { only(a, 2, kw, &[N::encoding, N::errors, N::newline]); plain(arg(a, kw, 1, N::encoding)); if arg(a, kw, 9, N::newline).is_some_and(|v| v.bytes().is_none_or(|b| b.contains(&b'\r'))) { over("line ends") } let Some(t) = a.first().and_then(|v| v.text()) else { over("writing such a thing") }; create(b, t.b.to_vec()); V::Int(t.len() as i64) }
        N::write_bytes => { let Some(V::Bytes(t)) = a.first() else { over("writing such a thing") }; create(b, t.b().to_vec()); V::Int(t.b().len() as i64) }
        N::open => { let mut v = vec![V::Path(p.clone())]; v.extend_from_slice(a); open(&v, kw) }
        _ if !kw.is_empty() => over("an argument"),
        N::exists => V::Bool(kind(b) != 0), N::is_file => V::Bool(kind(b) == 0o100000), N::is_dir => V::Bool(kind(b) == 0o040000),
        N::stat => { let t = stat(b); V::Stat(Rc::new((t.size, t.mtime as f64 + t.mtimensec as f64 * 1e-9))) }
        N::expanduser => tidy(&home(b)), N::as_posix => s(b), N::joinpath => { let mut v = vec![V::Path(p.clone())]; v.extend_from_slice(a); make(&v) }
        N::with_name | N::with_suffix => { let l = last(b); let Some(x) = a.first().and_then(|v| v.text()) else { over("such an argument") }; if l.is_empty() || x.b.is_empty() || x.b.contains(&b'/') { over("such a name") } let d = &b[..b.len() - l.len()]; V::Path(Str::new(&if n == N::with_name { [d, x.b].concat() } else { if x.b[0] != b'.' { over("such a name") } [d, &l[..dot(l)], x.b].concat() })) }
        N::iterdir => iter(names(b).into_iter().map(|n| make(&[V::Path(p.clone()), s(n)])).collect()),
        N::glob => { let Some(x) = a.first().and_then(|v| v.text()) else { over("such an argument") }; if x.b.first() == Some(&b'/') || b.iter().any(|c| b"*?[".contains(c)) { over("such a pattern") } iter(glob(&if b == b"." { x.b.to_vec() } else if b == b"/" { [b, x.b].concat() } else { [b, b"/", x.b].concat() }, true).into_iter().map(|p| tidy(&p)).collect()) }
        _ => over("a method of paths"),
    }
}
/// os.path's and os' own.
pub fn of(n: N, a: &[V]) -> V {
    if a.is_empty() && n != N::listdir { over("a missing argument") }
    if a.len() > 1 && n != N::join { over("an argument") }
    let p = a.first().map_or(b".".to_vec(), name); let cut = p.iter().rposition(|c| *c == b'/').map_or(0, |k| k + 1);
    match n {
        N::join => { let mut o = p; for x in &a[1..] { let x = name(x); if x.first() == Some(&b'/') { o = x; } else { if !o.is_empty() && !o.ends_with(b"/") { o.push(b'/'); } o.extend(x); } } s(o) }
        N::exists => V::Bool(kind(&p) != 0), N::isfile => V::Bool(kind(&p) == 0o100000), N::isdir => V::Bool(kind(&p) == 0o040000),
        N::basename => s(&p[cut..]), N::dirname => { let mut d = &p[..cut]; if d.iter().any(|c| *c != b'/') { while d.ends_with(b"/") { d = &d[..d.len() - 1]; } } s(d) }
        N::getsize => V::Int(stat(&p).size), N::expanduser => s(home(&p)), N::listdir => list(names(&p).into_iter().map(utf8).collect()),
        N::splitext => { let l = &p[cut..]; let k = match l.iter().rposition(|c| *c == b'.') { Some(k) if l[..k].iter().any(|c| *c != b'.') => k, _ => l.len() }; tuple(vec![s(&p[..cut + k]), s(&l[k..])]) }
        _ => over("a part of os"),
    }
}
