// Regular expressions, by the library's engine with Perl's rules, which are nearly the same.
use crate::err::Py;
use crate::prelude::*;
use crate::{err::kind, g, over, text::{arg, only}, val::*, vm::*};
use bare::locale::Coll;
use bare::regex::{Caps, Mode, Regex, Syn, Whole};

pub struct Re { pub src: Vec<u8>, re: core::cell::RefCell<Regex>, /** For texts that end with a line end, if the pattern has a $. */ tail: Option<core::cell::RefCell<Regex>>, names: Vec<(Vec<u8>, usize)>, /** Its empty matches may hide longer ones. */ wary: bool, /** It asks about kinds of characters. */ kinds: bool, groups: usize }
pub struct Match { t: V, c: Caps, re: Rc<Re> }

fn compile(p: &V, flags: i64) -> Rc<Re> {
    if let V::Re(r) = p { if flags != 0 { over("flags twice") } return r.clone(); }
    let Some(p) = p.text() else { over("such a pattern") };
    let key = [p.b, b"\0", &[flags as u8]].concat();
    if let Some(r) = g().cache.borrow().iter().find(|c| c.0 == key) { return r.1.clone(); }
    if flags & !26 != 0 { over("such flags") }
    let (b, mut i, mut o, mut names, mut groups, mut kinds) = (p.b, 0, vec![], vec![], 0, flags & 2 != 0);
    if flags != 0 { o.extend(b"(?"); for (f, c) in [(16, b's'), (8, b'm'), (2, b'i')] { if flags & f != 0 { o.push(c); } } o.push(b')'); }
    let mut set = 0; /* Where a [set] began. */ let (mut dollar, mut multi) = (false, flags & 8 != 0);
    while i < b.len() {
        let c = b[i]; i += 1;
        match c {
            b'\\' => {
                let d = b.get(i).copied().unwrap_or_else(|| over("such a pattern")); i += 1;
                match d { b'd' | b'w' | b's' | b'D' | b'W' | b'S' => { kinds = true; o.extend([c, d]) } b'b' | b'B' if set == 0 => { kinds = true; o.extend([c, d]) } b'n' | b't' | b'r' | b'f' => o.extend([c, d]), b'A' | b'1'..=b'9' if set == 0 => o.extend([c, d]), b'Z' if set == 0 => o.extend(b"\\z"), 33..=47 | 58..=64 | 91..=96 | 123..=126 | b' ' => o.extend([c, d]), _ => over("such a pattern") }
            }
            b'[' if set == 0 => { set = i; o.push(c); if b.get(i) == Some(&b'^') { o.push(b'^'); i += 1; set = i; } if b.get(i) == Some(&b']') { o.extend(b"\\]"); i += 1; } }
            b'[' => { if matches!(b.get(i), Some(b':' | b'.' | b'=')) || i - 1 == set { over("such a pattern") } o.extend(b"\\["); }
            b']' if set > 0 => { set = 0; o.push(c); }
            _ if set > 0 => { if matches!(c, b'&' | b'|' | b'~' | b'-') && b.get(i) == Some(&c) { over("such a pattern") } o.push(c) }
            b'(' => {
                o.push(c);
                if b.get(i) != Some(&b'?') { groups += 1; continue; }
                let r = &b[i..];
                if r.starts_with(b"?P<") { let e = bare::sys::find(r, b">").unwrap_or_else(|| over("such a pattern")); groups += 1; names.push((r[3..e].to_vec(), groups)); o.extend(b""); i += e + 1; }
                else if let Some(k) = ["?:", "?=", "?!", "?<=", "?<!"].iter().find(|k| r.starts_with(k.as_bytes())) { o.extend(k.bytes()); i += k.len(); }
                else if i == 1 { let e = bare::sys::find(r, b")").unwrap_or_else(|| over("such a pattern")); if !r[1..e].iter().all(|c| b"ism".contains(c)) { over("such a pattern") } kinds |= r[1..e].contains(&b'i'); multi |= r[1..e].contains(&b'm'); o.extend(&r[..e]); i += e; } else { over("such a pattern") }
            }
            b'{' => { if b.get(i) == Some(&b',') { over("such a pattern") } o.push(c) }
            _ => { dollar |= c == b'$'; o.push(c) }
        }
    }
    let m = Mode { utf8: true, coll: Coll::Code, icase: false };
    let make = || Regex::any(&[&o], m, Syn::Perl, Whole::No).unwrap_or_else(|_| over("such a pattern"));
    let mut re = make(); if multi { re.lines(); } let tail = if dollar && !multi { let mut r = make(); r.last(); Some(r.into()) } else { None };
    if re.ngroup != groups { over("such a pattern") }
    let has = |s: &[u8]| bare::sys::find(b, s).is_some();
    let r = Rc::new(Re { src: b.to_vec(), re: re.into(), tail, names, wary: has(b"|") || has(b"*?") || has(b"??"), kinds, groups });
    g().cache.borrow_mut().push((key, r.clone())); r
}
impl Re {
    fn look(&self, t: Text) { if self.kinds && (!t.str().is_ascii() && t.str().chars().any(|c| c as u32 > 127 && !matches!(c, '\u{b7}' | '\u{d7}' | '\u{2010}'..='\u{205e}' | '\u{2190}'..='\u{23ff}' | '\u{2500}'..='\u{27bf}') && !c.is_alphabetic()) || t.b.iter().any(|c| (0x1c..0x20).contains(c))) { over("kinds of letters") } }
    fn at(&self, t: Text, from: usize) -> Option<Caps> { let mut r = match &self.tail { Some(r) if t.b.ends_with(b"\n") => r, _ => &self.re }.borrow_mut(); let c = r.exec_at(t.b, from); if r.spent { over("a search that takes too long") } c }
    /// Every match, one after the other.
    fn every(&self, t: Text, f: &mut dyn FnMut(Caps) -> Py<bool>) -> Py<()> {
        self.look(t); let mut i = 0;
        while let Some(c) = self.at(t, i) {
            let (a, e) = c[0].unwrap();
            if a == e { if self.wary { over("empty matches") } i = e + 1; while i < t.b.len() && t.b[i] & 0xC0 == 0x80 { i += 1; } } else { i = e; }
            if !f(c)? || i > t.b.len() { break; }
        }
        Ok(())
    }
}
fn piece(t: Text, c: &Caps, i: usize) -> V { match c[i] { Some((a, e)) => s(&t.b[a..e]), None => V::None } }
impl Match {
    fn which(&self, k: &V) -> Py<usize> { Ok(match k { V::Int(i) if (0..self.c.len() as i64).contains(i) => *i as usize, n => self.re.names.iter().find(|x| Some(&x.0[..]) == n.bytes()).map(|x| x.1).ok_or_else(|| crate::err::error!(IndexError, "no such group"))? }) }
    pub fn group(&self, k: &V) -> Py<V> { Ok(piece(self.t.text().unwrap(), &self.c, self.which(k)?)) }
    pub fn method(&self, n: N, a: &[V], kw: &[(u32, V)]) -> Py<V> {
        if !kw.is_empty() { over("an argument") }

        Ok(match n {
            N::group => match a.len() { 0 => self.group(&V::Int(0))?, 1 => self.group(&a[0])?, _ => tuple(a.iter().map(|k| self.group(k)).collect::<Py<_>>()?) },
            N::groups if a.is_empty() => tuple((1..self.c.len()).map(|i| piece(self.t.text().unwrap(), &self.c, i)).collect()),
            N::groupdict if a.is_empty() => { let mut d = Dict::new(); for (n, i) in &self.re.names { d.put(s(&n[..]), piece(self.t.text().unwrap(), &self.c, *i))?; } V::Dict(Shared::new(d)) }
            N::start | N::end | N::span => {
                let i = a.first().map(|k| self.which(k)).transpose()?.unwrap_or(0);
                let end = |start: bool| V::Int(self.c[i].map_or(-1, |c| self.t.text().unwrap().char(if start { c.0 } else { c.1 }) as i64));
                if n == N::span { tuple(vec![end(true), end(false)]) } else { end(n == N::start) }
            }
            _ => over("a method of matches"),
        })
    }
}
enum Bit { Lit(Vec<u8>), Group(usize) }
fn template(r: &Re, b: &[u8]) -> Vec<Bit> {
    let (mut v, mut l, mut i) = (vec![], vec![], 0);
    while i < b.len() {
        if b[i] != b'\\' { l.push(b[i]); i += 1; continue; }
        let d = b.get(i + 1).copied().unwrap_or_else(|| over("such a replacement")); i += 2;
        let k = match d {
            b'n' => { l.push(10); continue; } b't' => { l.push(9); continue; } b'r' => { l.push(13); continue; } b'\\' => { l.push(b'\\'); continue; }
            b'1'..=b'9' => { let mut k = (d - b'0') as usize; if let Some(c @ b'0'..=b'9') = b.get(i) { k = k * 10 + (c - b'0') as usize; i += 1; if b.get(i).is_some_and(|c| c.is_ascii_digit()) { over("such a replacement") } } k }
            b'g' => { let e = bare::sys::find(&b[i..], b">").unwrap_or_else(|| over("such a replacement")); if b[i] != b'<' { over("such a replacement") } let n = &b[i + 1..i + e]; i += e + 1; if n.iter().all(|c| c.is_ascii_digit()) { core::str::from_utf8(n).unwrap().parse().unwrap_or(999) } else { r.names.iter().find(|x| x.0 == n).map_or(999, |x| x.1) } }
            _ => over("such a replacement"),
        };
        if k > r.groups { over("no such group") }
        if !l.is_empty() { v.push(Bit::Lit(core::mem::take(&mut l))); } v.push(Bit::Group(k));
    }
    if !l.is_empty() { v.push(Bit::Lit(l)); }
    v
}
pub fn method(r: &Rc<Re>, n: N, a: &[V], kw: &[(u32, V)]) -> Py<V> {
    let whole = |i: usize| -> &V { arg(a, kw, i, N::string).unwrap_or_else(|| over("such an argument")) }; let text = |i: usize| -> Py<Text> { whole(i).text().ok_or_else(|| { if let V::Bytes(_) = whole(i) { over("such an argument") } crate::err::error!(TypeError, "expected string or bytes-like object, got '{}'", kind(whole(i))) }) };
    let hit = |t: &V, c: Option<Caps>| c.map_or(V::None, |c| V::Match(Rc::new(Match { t: t.clone(), c, re: r.clone() })));
    let most = |i: usize, n: N| match arg(a, kw, i, n) { None | Some(V::Int(0)) => usize::MAX, Some(V::Int(k)) if *k > 0 => *k as usize, _ => over("such an argument") };
    Ok(match n {
        N::pattern => s(&r.src[..]),
        N::search | N::match_ | N::fullmatch => {
            only(a, 2, kw, &[N::string]); let t = text(0)?; r.look(t);
            if n == N::fullmatch { return Ok(hit(whole(0), r.at(t, 0).filter(|c| c[0].unwrap().0 == 0).map(|c| { if c[0].unwrap().1 != t.b.len() { over("a partial match") } c }))); }
            let from = match a.get(1) { None => 0, Some(V::Int(i)) if *i >= 0 => { let k = t.byte(*i as usize); if k > 0 && r.src.iter().any(|c| *c == b'^') { over("a search from the middle") } k } _ => over("such an argument") };
            hit(whole(0), r.at(t, from).filter(|c| n == N::search || c[0].unwrap().0 == from))
        }
        N::findall => { only(a, 1, kw, &[N::string]); let t = text(0)?; let mut v = vec![]; let q = |c: &Caps, i: usize| if c[i].is_none() { s("") } else { piece(t, c, i) }; r.every(t, &mut |c| { v.push(match r.groups { 0 => q(&c, 0), 1 => q(&c, 1), k => tuple((1..=k).map(|i| q(&c, i)).collect()) }); Ok(true) })?; list(v) }
        N::finditer => { only(a, 1, kw, &[N::string]); let t = text(0)?; let mut v = vec![]; r.every(t, &mut |c| { v.push(hit(whole(0), Some(c))); Ok(true) })?; iter(v) }
        N::split => { only(a, 2, kw, &[N::string, N::maxsplit]); let t = text(0)?; let max = most(1, N::maxsplit); let (mut v, mut i) = (vec![], 0); let mut k = 0; r.every(t, &mut |c| { let (x, y) = c[0].unwrap(); v.push(s(&t.b[i..x])); for g in 1..=r.groups { v.push(piece(t, &c, g)); } i = y; k += 1; Ok(k < max) })?; v.push(s(&t.b[i..])); list(v) }
        N::sub | N::subn => {
            only(a, 3, kw, &[N::string, N::count]); let t = text(1)?; let max = most(2, N::count);
            let tpl = match a.first() { Some(V::Fun(_)) => None, Some(x) => Some(template(r, x.bytes().unwrap_or_else(|| over("such a replacement")))), _ => over("such a replacement") };
            let (mut o, mut i, mut k) = (vec![], 0, 0);
            r.every(t, &mut |c| {
                let (x, y) = c[0].unwrap(); o.extend(&t.b[i..x]); i = y; k += 1;
                match &tpl { Some(b) => for b in b { match b { Bit::Lit(l) => o.extend(l), Bit::Group(g) => if let Some((x, y)) = c[*g] { o.extend(&t.b[x..y]); } } }, None => { let x = call(&a[0], vec![hit(whole(1), Some(c))], vec![])?; o.extend(x.bytes().unwrap_or_else(|| over("such a replacement"))); } }
                Ok(k < max)
            })?;
            let v = if k == 0 { whole(1).clone() } else { o.extend(&t.b[i..]); s(o) };
            if n == N::sub { v } else { tuple(vec![v, V::Int(k as i64)]) }
        }
        _ => over("a method of patterns"),
    })
}
/// re.sub(pattern, ...) and so on.
pub fn of(n: N, mut a: Vec<V>, mut kw: Kw) -> Py<V> {
    if n == N::escape { let Some(t) = a.first().and_then(|v| v.bytes()) else { over("such an argument") }; let mut o = vec![]; for &c in t { if b"()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(&c) { o.push(b'\\'); } o.push(c); } return Ok(s(o)); }
    if a.is_empty() { over("a missing argument") }
    let i = match n { N::compile => 1, N::sub | N::subn => 4, N::split => 3, _ => 2 };
    let mut f = 0;
    if a.len() > i { f = 1 << 20; if let V::Int(x) = a.remove(i) { f = x; } } else if let Some(k) = kw.iter().position(|k| k.0 == N::flags as u32) { f = 1 << 20; if let V::Int(x) = kw.remove(k).1 { f = x; } }
    // More by position than that warns.
    if n != N::compile && a.len() > i - (matches!(n, N::sub | N::subn | N::split)) as usize { over("arguments by position") }
    let r = compile(&a.remove(0), f);
    if n == N::compile { only(&a, 0, &kw, &[]); return Ok(V::Re(r)); }
    // The original's own functions are on the way there.
    let at = matches!(n, N::sub | N::subn) as usize; if kw.is_empty() && f == 0 { if let Some(V::None | V::Int(_) | V::Float(_) | V::List(_) | V::Dict(_)) = a.get(at) { g().in_library.set(true); } }
    if let (N::sub | N::subn, Some(V::Fun(_))) = (n, a.first()) { return crate::err::via(3 + (n == N::subn) as usize, || method(&r, n, &a, &kw)); }
    method(&r, n, &a, &kw)
}
