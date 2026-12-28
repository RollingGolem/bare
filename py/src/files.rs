// Files and paths. What's written stays in memory until the VM finishes; what's read sees it.
#![forbid(unsafe_code)]
use crate::err::{Py, Raised};
use crate::prelude::*;
use crate::{err::{self, fail, kind as what}, g, iter::*, out, over, text::{arg, only}, val::*};
use bare::{fs, path, sys};

pub fn utf8(b: Vec<u8>) -> V { if core::str::from_utf8(&b).is_err() { over("text in another encoding") } s(b) }
/// What to do with bytes that aren't text: 0 fail, 1 a mark in their place, 2 leave them out.
pub fn soft(v: Option<&V>) -> u8 {
    match v {
        None | Some(V::None) => 0,
        Some(v) => match v.bytes() {
            Some(b"strict") => 0, Some(b"replace") => 1, Some(b"ignore") => 2,
            _ => over("another way with errors"),
        }
    }
}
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
pub struct Big { fd: fs::Fd, b: Vec<u8>, at: usize, bin: bool, how: u8 }
const PIECE: usize = 256 << 10;
impl Big {
    /// More of it, behind what's left. False at the end.
    fn more(&mut self) -> bool {
        self.b.drain(..self.at); self.at = 0; let n = self.b.len();
        let k = sys::read_more(self.fd.0, &mut self.b, PIECE).unwrap_or_else(|_| over("a file that can't be read"));
        if !self.bin && self.b[n..].contains(&b'\r') { over("line ends in a big file") } k > 0
    }
    fn line(&mut self) -> V {
        let mut from = 0;
        let n = loop { match bare::rt::memchr(&self.b[self.at + from..], b'\n') { Some(k) => break from + k + 1, None => { from = self.b.len() - self.at; if !self.more() { break from; } } } };
        let r = &self.b[self.at..self.at + n]; self.at += n; if !self.bin && core::str::from_utf8(r).is_err() { if self.how == 0 { over("text in another encoding") } return s(decoded(r, self.how)); } give(r, self.bin)
    }
}
// A regular mode alone also admits virtual files with destructive reads.
pub fn ordinary(fd: i32) {
    if !sys::fstatfs(fd).is_ok_and(|s| matches!(s.kind,
        0x9123683e | 0xef53 | 0x01021994 | 0x58465342 | 0xf2f52010 | 0x794c7630)) {
        over("a special filesystem")
    }
}

/// Inspect a path without opening a device or a virtual file, then read that inode.
pub fn input_file(p: &[u8]) -> fs::Io<fs::Fd> {
    let pin = fs::pin(p, 0)?;
    ordinary(pin.0);
    let st = pin.stat()?;
    if fs::kind(&st) != sys::S_IFREG { over("a non-regular file") }
    let path = format!("/proc/self/fd/{}", pin.0);
    let fd = fs::regular(fs::CWD, path.as_bytes(), false)
        .unwrap_or_else(|_| over("an unreadable file"));
    if fs::id(&fd.stat()?) != fs::id(&st) { over("a changed file") }
    Ok(fd)
}

/// For reading: all of it at once, unless it's big and may be gone through line by line.
fn reader(p: &[u8], bin: bool, nl: bool, how: u8) -> Py<File> {
    if p.contains(&0) { over("a NUL in a path") }
    let t = if let Some(f) = waiting(p) {
        if f.append { over("reading after append") }
        Str::new(&f.data)
    } else {
        let fd = match input_file(p) {
            Ok(fd) => fd,
            Err(e @ (2 | 13 | 20)) => return Err(err::os(e, p)),
            Err(_) => over("a non-regular file"),
        };
        let size = fd.stat().unwrap_or_else(|_| over("missing file size")).size;
        if size > PIECE as i64 * 2 { return Ok(File::Big(Box::new(Big { fd, b: vec![], at: 0, bin, how }))); }
        Str::read(fd.0, size as usize).unwrap_or_else(|| over("a file that can't be read"))
    };
    Ok(if bin { File::In(t, 0, 1) } else { whole(t, nl, how) })
}
/// All that's left of a big one.
fn rest(l: &Shared<File>) {
    let mut file = l.m(); let File::Big(f) = &mut *file else { return };
    let size = sys::do_fstat(f.fd.0).map_or(0, |s| s.size as usize); let (t, bin, how) = (if f.b.is_empty() { Str::read(f.fd.0, size) } else { Str::read(f.fd.0, size).map(|t| Str::cat(&f.b[f.at..], t.b())) }.unwrap_or_else(|| over("a file that can't be read")), f.bin, f.how); *file = if bin { File::In(t, 0, 1) } else { whole(t, false, how) };
}
pub fn plain(v: Option<&V>) { match v { None | Some(V::None) => {} Some(e) if e.bytes().is_some_and(|e| matches!(&e.to_ascii_lowercase()[..], b"utf-8" | b"utf8")) => {} _ => over("another encoding") } }
pub fn name(v: &V) -> Py<Vec<u8>> { Ok(match v { V::Path(s) => s.b().to_vec(), _ => v.bytes().ok_or_else(|| if let V::Int(_) | V::Bytes(_) | V::Bool(_) = v { over("such a file") } else { err::error!(TypeError, "expected str, bytes or os.PathLike object, not {}", what(v)) })?.to_vec() }) }
fn key(p: &[u8]) -> Vec<u8> {
    path::resolve(p, path::Require::Parents, path::Links::Physical).unwrap_or_else(|_| over("an unresolved path"))
}
fn waiting(p: &[u8]) -> Option<core::cell::Ref<'static, out::Pending>> {
    let out = g().out.borrow();
    if out.files.is_empty() { return None; }
    let k = key(p);
    core::cell::Ref::filter_map(out, |o| o.files.iter().find(|f| f.path == k)).ok()
}
fn create(p: &[u8], append: bool) -> usize {
    if p.contains(&0) || p.ends_with(b"/") || waiting(p).is_some() { over("a special or repeated destination") }
    let parent = fs::pin(path::dir(p), fs::DIRECTORY)
        .unwrap_or_else(|_| over("a special or inaccessible directory"));
    ordinary(parent.0);
    let leaf = path::base(p);
    let original = match parent.beneath(leaf, fs::PATH, 0) {
        Ok(fd) => {
            let st = fd.stat().unwrap_or_else(|_| over("an inaccessible destination"));
            if fs::kind(&st) != sys::S_IFREG || st.nlink != 1 ||
                (0..3).any(|n| sys::do_fstat(n).is_none_or(|s| fs::id(&s) == fs::id(&st))) {
                over("a special or shared destination")
            }
            if !fd.accessible(2) { over("a protected file") }
            Some(st)
        }
        Err(sys::ENOENT) if parent.accessible(3) => None,
        _ => over("a non-regular or inaccessible destination"),
    };
    let k = key(p);
    if path::base(&k) != leaf { over("a changed destination") }
    out::file(parent, k, original, append)
}
fn options(bin: bool, encoding: Option<&V>, errors: Option<&V>, newline: Option<&V>) -> (bool, u8) {
    if bin && [encoding, errors, newline].iter().any(|v| !matches!(v, None | Some(V::None))) {
        over("text options in binary mode")
    }
    plain(encoding);
    let nl = match newline {
        None | Some(V::None) => false,
        Some(v) if matches!(v.bytes(), Some(b"" | b"\n")) => true,
        _ => over("line ends"),
    };
    (nl, soft(errors))
}
pub fn open(a: &[V], kw: &[(u32, V)]) -> Py<V> {
    only(a, 2, kw, &[N::mode, N::encoding, N::errors, N::newline]);
    let p = name(a.first().unwrap_or_else(|| over("a missing argument")))?;
    let m = arg(a, kw, 1, N::mode).map_or(&b"r"[..], |m| m.bytes().unwrap_or_else(|| over("such a mode")));
    let (op, bin) = match m {
        &[op] | &[op, b't'] | &[b't', op] => (op, false),
        &[op, b'b'] | &[b'b', op] => (op, true),
        _ => over("such a mode"),
    };
    let (nl, how) = options(bin, arg(a, kw, 9, N::encoding), arg(a, kw, 9, N::errors), arg(a, kw, 9, N::newline));
    Ok(V::File(Shared::new(match op {
        b'r' => reader(&p, bin, nl, how)?,
        b'w' | b'a' => File::Out(create(&p, op == b'a'), bin),
        _ => over("such a mode"),
    })))
}
fn stdin(l: &Shared<File>) {
    if !matches!(*l.r(), File::Stdin) { return; }
    let t = if g().out.borrow().input.is_some() {
        // The script itself came from stdin.
        Str::new(b"")
    } else {
        let input = crate::input();
        g().out.borrow_mut().input = Some(input);
        Str::new(&input.data)
    };
    *l.m() = whole(t, false, 0);
}
/// Certain that it's text, or bytes.
fn checked(t: &Str, bin: &mut u8, all: bool) -> Py<bool> { if *bin == 0 { if !all { over("text in another encoding") } g().in_library.set(true); return Err(err::no_text(t.b())) } Ok(*bin == 1) }
fn give(b: &[u8], bin: bool) -> V { if bin { raw(b) } else { s(b) } }
pub fn line(l: &Shared<File>) -> Py<V> {
    stdin(l); if let File::Big(f) = &mut *l.m() { return Ok(f.line()); }
    let mut file = l.m(); let File::In(t, at, bin) = &mut *file else { return Err(unread(&file)) }; let bin = checked(t, bin, false)?;
    let r = &t.b()[*at..]; let n = bare::rt::memchr(r, b'\n').map_or(r.len(), |k| k + 1); *at += n; Ok(give(&r[..n], bin))
}
fn unread(l: &File) -> Raised { if let File::Shut = l { return crate::err::error!(ValueError, "I/O operation on closed file.") } over("reading such a file") }
pub fn method(l: &Shared<File>, n: N, a: &[V]) -> Py<V> {
    let out = |v: &V| -> Py<usize> {
        let Some(t) = v.text() else { let (V::Bytes(b), File::Out(o, true)) = (v, &*l.r()) else { if let (File::Out(_, false), V::None | V::Int(_) | V::Float(_) | V::List(_) | V::Dict(_) | V::Tuple(_) | V::Bool(_)) = (&*l.r(), v) { fail!(TypeError, "write() argument must be str, not {}", what(v)) } over("writing such a thing") }; out::write(*o, b.b()); return Ok(b.b().len()); };
        match &*l.r() { File::Out(o, false) => out::write(*o, t.b), File::Stdout => out::pieces(&[t.b]), File::Stderr => over("live stderr"), File::Shut => fail!(ValueError, "I/O operation on closed file."), _ => over("writing to such a file") } Ok(t.len())
    };
    Ok(match n {
        N::read if a.len() <= 1 => {
            stdin(l); rest(l); let mut file = l.m(); let File::In(t, at, bin) = &mut *file else { return Err(unread(&file)) }; let bin = &checked(t, bin, true)?;
            match a.first() { None | Some(V::None | V::Int(-1)) => { let r = if *at == 0 && *bin { V::Bytes(t.clone()) } else if *at == 0 && t.b().len() > 14 { V::Str(t.clone()) } else { give(&t.b()[*at..], *bin) }; *at = t.b().len(); r } Some(V::Int(n)) if *n >= 0 => { let e = if *bin { (*at + *n as usize).min(t.b().len()) } else { *at + Text::from(&t.b()[*at..]).byte(*n as usize) }; let r = give(&t.b()[*at..e], *bin); *at = e; r } _ => over("such an argument") }
        }
        N::readline if a.is_empty() => line(l)?,
        N::readlines if a.is_empty() => list(all(&V::File(l.clone()))?),
        N::write if a.len() == 1 => V::Int(out(&a[0])? as i64),
        N::writelines if a.len() == 1 => { each(&a[0], &mut |x| { out(&x)?; Ok(true) })?; V::None }
        N::flush => over("an explicit flush"),
        N::close if a.is_empty() => {
            if g().stdin.get().is_some_and(|v| matches!(v, V::File(f) if f.is(l))) ||
                matches!(*l.r(), File::Stdout | File::Stderr) { over("closing a standard stream") }
            *l.m() = File::Shut;
            V::None
        }
        _ => over("a method of files"),
    })
}

// ---- paths ----
fn tidy(p: &[u8]) -> V {
    let root = p.first() == Some(&b'/'); if p.starts_with(b"//") { over("such a path") }
    let v: Vec<&[u8]> = p.split(|c| *c == b'/').filter(|c| !c.is_empty() && *c != b".").collect();
    let b = v.join(&b'/'); V::Path(Str::new(&if root { [b"/", &b[..]].concat() } else if b.is_empty() { b".".to_vec() } else { b }))
}
pub fn make(a: &[V]) -> Py<V> { odd(a); let mut p = b"".to_vec(); for x in a { let x = name(x)?; p = if x.first() == Some(&b'/') || p.is_empty() { x } else { [&p[..], b"/", &x].concat() }; } Ok(tidy(&p)) }
pub fn join(p: &V, q: &V) -> Py<V> { make(&[p.clone(), q.clone()]) }
fn odd(a: &[V]) { if a.iter().any(|a| !matches!(a, V::Path(_)) && a.text().is_none()) { over("such a file") } }
fn last(p: &[u8]) -> &[u8] { let n = &p[p.iter().rposition(|c| *c == b'/').map_or(0, |k| k + 1)..]; if n == b"." { b"" } else { n } }
fn dot(n: &[u8]) -> usize { match n.iter().rposition(|c| *c == b'.') { Some(k) if n[..k].iter().any(|c| *c != b'.') && k + 1 < n.len() => k, _ => n.len() } }
fn up(p: &[u8]) -> V { match p.iter().rposition(|c| *c == b'/') { Some(0) => s("/"), Some(k) => s(&p[..k]), None => s(".") } }
pub fn attr(p: &Str, n: N) -> Py<Option<V>> {
    let l = last(p.b());
    Ok(Some(match n { N::name => s(l), N::stem => s(&l[..dot(l)]), N::suffix => s(&l[dot(l)..]), N::parent => V::Path(Str::new(&name(&up(p.b()))?)), N::parts => { let mut v: Vec<V> = p.b().split(|c| *c == b'/').filter(|c| !c.is_empty() && *c != b".").map(s).collect(); if p.b().first() == Some(&b'/') { v.insert(0, s("/")); } tuple(v) } N::parents => over("parents"), _ => return Ok(None) }))
}
fn home(p: &[u8]) -> Vec<u8> { if p.first() != Some(&b'~') { return p.to_vec(); } if p.len() > 1 && p[1] != b'/' { over("another home") } [bare::rt::getenv(b"HOME").unwrap_or_else(|| over("no home")), &p[1..]].concat() }
/// 0 if it isn't there, or its kind.
fn kind(p: &[u8]) -> u32 { if waiting(p).is_some() { return 0o100000; } sys::do_stat(p, true).map_or(0, |s| s.mode & 0o170000) }
fn stat(p: &[u8]) -> Py<sys::Stat> {
    if waiting(p).is_some() { over("metadata of a pending file") }
    sys::do_stat(p, true).ok_or_else(|| { g().in_library.set(true); err::os(sys::errno(), p) })
}
fn names(p: &[u8], library: bool) -> Py<Vec<Vec<u8>>> {
    if !g().out.borrow().files.is_empty() { over("listing pending files") }
    if p.contains(&0) { over("a NUL in a path") }
    let error = |e| {
        g().in_library.set(library);
        err::os(e, p)
    };
    let pin = fs::pin(p, fs::DIRECTORY).map_err(error)?;
    ordinary(pin.0);
    let dir = pin.beneath(b".", fs::DIRECTORY, 0).map_err(error)?;
    let l = sys::list(dir.0).map_err(|(_, e)| error(e))?;
    Ok(sys::entries(&l).map(|e| e.2[..e.2.len() - 1].to_vec()).filter(|n| n != b"." && n != b"..").collect())
}
fn fits(p: &[u8], n: &[u8]) -> bool { match p.first() { None => n.is_empty(), Some(b'*') => (0..=n.len()).any(|k| fits(&p[1..], &n[k..])), Some(b'?') => !n.is_empty() && fits(&p[1..], &n[n.iter().skip(1).position(|c| c & 0xC0 != 0x80).map_or(n.len(), |k| k + 1)..]), Some(c) => n.first() == Some(c) && fits(&p[1..], &n[1..]) } }
/// Hidden: whether a pattern finds hidden names, as it does for paths.
pub fn glob(pat: &[u8], hidden: bool) -> Py<Vec<Vec<u8>>> {
    if !g().out.borrow().files.is_empty() { over("matching pending files") }
    if bare::sys::find(pat, b"**").is_some() || pat.contains(&b'[') || pat.ends_with(b"/") || bare::sys::find(pat, b"//").is_some() { over("such a pattern") }
    let mut v: Vec<Vec<u8>> = vec![if pat.first() == Some(&b'/') { b"/".to_vec() } else { vec![] }];
    let parts: Vec<&[u8]> = pat.split(|c| *c == b'/').filter(|c| !c.is_empty()).collect();
    for (i, c) in parts.iter().enumerate() {
        let magic = c.iter().any(|c| b"*?".contains(c)); let end = i + 1 == parts.len(); let mut o = vec![];
        for d in v {
            let with = |n: &[u8]| if d.is_empty() || d.ends_with(b"/") { [&d[..], n].concat() } else { [&d[..], b"/", n].concat() };
            if !magic { let p = with(c); if !end || sys::do_stat(&p, false).is_some() { o.push(p); } continue; }
            let from = if d.is_empty() { &b"."[..] } else { &d }; if !sys::is_dir(from) { continue; }
            for n in names(from, false)? { if (hidden || c[0] == b'.' || n[0] != b'.') && fits(c, &n) { let p = with(&n); if end || sys::is_dir(&p) { o.push(p); } } }
        }
        v = o;
    }
    Ok(v)
}
fn text(p: &Str, bin: bool, nl: bool, how: u8) -> Py<V> { g().in_library.set(true); let l = Shared::new(reader(p.b(), bin, nl, how)?); let r = method(&l, N::read, &[])?; g().in_library.set(false); Ok(r) }
fn put(p: &[u8], b: &[u8]) { out::write(create(p, false), b); }
pub fn path(p: &Str, n: N, a: &[V], kw: &[(u32, V)]) -> Py<V> {
    let b = p.b();
    let text_options = |i| {
        only(a, i + 3, kw, &[N::encoding, N::errors, N::newline]);
        options(false, arg(a, kw, i, N::encoding), arg(a, kw, i+1, N::errors), arg(a, kw, i+2, N::newline))
    };
    Ok(match n {
        N::read_text => { let (nl, how) = text_options(0); text(p, false, nl, how)? }
        N::read_bytes if a.is_empty() && kw.is_empty() => text(p, true, false, 0)?,
        N::write_text => {
            text_options(1);
            let Some(t) = a.first().and_then(|v| v.text()) else {
                if let Some(V::None | V::Int(_) | V::List(_) | V::Dict(_)) = a.first() {
                    return Err(err::inside(N::TypeError, vec![s(format!("data must be str, not {}", what(&a[0])))]))
                }
                over("writing such a thing")
            };
            put(b, t.b);
            V::Int(t.len() as i64)
        }
        N::write_bytes if kw.is_empty() => {
            let [V::Bytes(t)] = a else { over("writing such a thing") };
            put(b, t.b());
            V::Int(t.b().len() as i64)
        }
        N::open => { let mut v = vec![V::Path(p.clone())]; v.extend_from_slice(a); g().in_library.set(true); let r = open(&v, kw)?; g().in_library.set(false); r }
        _ if !kw.is_empty() => over("an argument"),
        N::exists => V::Bool(kind(b) != 0), N::is_file => V::Bool(kind(b) == 0o100000), N::is_dir => V::Bool(kind(b) == 0o040000),
        N::stat => { let t = stat(b)?; V::Stat(Rc::new((t.size, t.mtime as f64 + t.mtimensec as f64 * 1e-9))) }
        N::expanduser => tidy(&home(b)), N::as_posix => s(b), N::joinpath => { let mut v = vec![V::Path(p.clone())]; v.extend_from_slice(a); make(&v)? }
        N::with_name | N::with_suffix => { let l = last(b); let Some(x) = a.first().and_then(|v| v.text()) else { over("such an argument") }; if l.is_empty() || x.b.is_empty() || x.b.contains(&b'/') { over("such a name") } let d = &b[..b.len() - l.len()]; V::Path(Str::new(&if n == N::with_name { [d, x.b].concat() } else { if x.b[0] != b'.' { over("such a name") } [d, &l[..dot(l)], x.b].concat() })) }
        N::iterdir => iter(names(b, true)?.into_iter().map(|n| make(&[V::Path(p.clone()), s(n)])).collect::<Py<_>>()?),
        N::glob => { let Some(x) = a.first().and_then(|v| v.text()) else { over("such an argument") }; if x.b.first() == Some(&b'/') || b.iter().any(|c| b"*?[".contains(c)) { over("such a pattern") } iter(glob(&if b == b"." { x.b.to_vec() } else if b == b"/" { [b, x.b].concat() } else { [b, b"/", x.b].concat() }, true)?.into_iter().map(|p| tidy(&p)).collect()) }
        _ => over("a method of paths"),
    })
}
/// os.path's and os' own.
pub fn of(n: N, a: &[V]) -> Py<V> {
    if a.is_empty() && n != N::listdir { over("a missing argument") }
    if a.len() > 1 && n != N::join { over("an argument") }
    odd(a);
    let p = a.first().map(name).transpose()?.unwrap_or_else(|| b".".to_vec()); let cut = p.iter().rposition(|c| *c == b'/').map_or(0, |k| k + 1);
    Ok(match n {
        N::join => { let mut o = p; for x in &a[1..] { let x = name(x)?; if x.first() == Some(&b'/') { o = x; } else { if !o.is_empty() && !o.ends_with(b"/") { o.push(b'/'); } o.extend(x); } } s(o) }
        N::exists => V::Bool(kind(&p) != 0), N::isfile => V::Bool(kind(&p) == 0o100000), N::isdir => V::Bool(kind(&p) == 0o040000),
        N::basename => s(&p[cut..]), N::dirname => { let mut d = &p[..cut]; if d.iter().any(|c| *c != b'/') { while d.ends_with(b"/") { d = &d[..d.len() - 1]; } } s(d) }
        N::getsize => V::Int(stat(&p)?.size), N::getmtime => { let t = stat(&p)?; V::Float(t.mtime as f64 + t.mtimensec as f64 * 1e-9) }, N::expanduser => s(home(&p)), N::listdir => list(names(&p, false)?.into_iter().map(utf8).collect()),
        N::splitext => { let l = &p[cut..]; let k = match l.iter().rposition(|c| *c == b'.') { Some(k) if l[..k].iter().any(|c| *c != b'.') => k, _ => l.len() }; tuple(vec![s(&p[..cut + k]), s(&l[k..])]) }
        _ => over("a part of os"),
    })
}
