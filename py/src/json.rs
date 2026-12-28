// JSON in and out.
use crate::err::{Py, Raised};
use crate::prelude::*;
use crate::{big::Big, err::{self, kind}, g, over, text::{arg, only, float}, val::*, vm::*};

struct In<'a> { s: &'a [u8], i: usize, deep: usize }
impl In<'_> {
    fn space(&mut self) { while matches!(self.s.get(self.i), Some(b' ' | b'\n' | b'\t' | b'\r')) { self.i += 1; } }
    /// What's wrong at a place.
    #[cold]
    fn wrong(&self, m: &str, at: usize) -> Raised {
        let b = &self.s[..at.min(self.s.len())]; let line = b.iter().filter(|c| **c == b'\n').count() + 1; let col = chars(&b[b.iter().rposition(|c| *c == b'\n').map_or(0, |k| k + 1)..]) + 1; let pos = chars(b); let doc = s(self.s);
        let Some(V::Class(k)) = err::class(N::JSONDecodeError) else { over("wrong JSON") }; let V::Obj(o) = err::make(&k, vec![s(format!("{m}: line {line} column {col} (char {pos})"))]) else { over("wrong JSON") };
        let i = k.fields.borrow().iter().position(|f| *f == N::msg as u32).unwrap(); for (j, v) in [s(m), doc, V::Int(pos as i64), V::Int(line as i64), V::Int(col as i64)].into_iter().enumerate() { o.set(i + j, v); }
        g().in_library.set(true); err::throw(V::Obj(o), false)
    }
    fn peek(&self) -> u8 { self.s.get(self.i).copied().unwrap_or(0) }
    fn value(&mut self) -> Py<V> {
        self.space(); self.deep += 1; if self.deep > 500 { over("deep JSON") }
        let v = match self.peek() {
            b'{' => {
                self.i += 1; let mut d = Dict::new(); self.space(); if self.peek() == b'}' { self.i += 1; } else { loop {
                    if self.peek() != b'"' { return Err(self.wrong("Expecting property name enclosed in double quotes", self.i)) } let k = self.text()?; self.space(); if self.peek() != b':' { return Err(self.wrong("Expecting ':' delimiter", self.i)) } self.i += 1; let v = self.value()?; d.put(k, v)?; self.space();
                    match self.peek() { b',' => { let c = self.i; self.i += 1; self.space(); if self.peek() == b'}' { return Err(self.wrong("Illegal trailing comma before end of object", c)) } } b'}' => { self.i += 1; break; } _ => return Err(self.wrong("Expecting ',' delimiter", self.i)) }
                } } d.fit(); V::Dict(Shared::new(d))
            }
            b'[' => {
                self.i += 1; let mut v = List::new(); self.space(); if self.peek() == b']' { self.i += 1; } else { loop {
                    v.push(self.value()?); self.space(); match self.peek() { b',' => { let c = self.i; self.i += 1; self.space(); if self.peek() == b']' { return Err(self.wrong("Illegal trailing comma before end of array", c)) } } b']' => { self.i += 1; break; } _ => return Err(self.wrong("Expecting ',' delimiter", self.i)) }
                } } v.fit(); V::List(Shared::new(v))
            }
            b'"' => self.text()?,
            b't' if self.s[self.i..].starts_with(b"true") => { self.i += 4; V::Bool(true) } b'f' if self.s[self.i..].starts_with(b"false") => { self.i += 5; V::Bool(false) } b'n' if self.s[self.i..].starts_with(b"null") => { self.i += 4; V::None }
            b'N' if self.s[self.i..].starts_with(b"NaN") => { self.i += 3; V::Float(f64::NAN) } b'I' if self.s[self.i..].starts_with(b"Infinity") => { self.i += 8; V::Float(f64::INFINITY) } b'-' if self.s[self.i..].starts_with(b"-Infinity") => { self.i += 9; V::Float(f64::NEG_INFINITY) }
            _ => {
                let a = self.i; if self.peek() == b'-' { self.i += 1; }
                let z = self.i; while self.peek().is_ascii_digit() { self.i += 1; } if z == self.i { return Err(self.wrong("Expecting value", a)) } if self.s[z] == b'0' { self.i = z + 1; }
                let mut whole = true;
                if self.peek() == b'.' && self.s.get(self.i + 1).is_some_and(|c| c.is_ascii_digit()) { whole = false; self.i += 1; while self.peek().is_ascii_digit() { self.i += 1; } }
                if self.peek() | 32 == b'e' { let mut j = self.i + 1; if matches!(self.s.get(j), Some(b'+' | b'-')) { j += 1; } if self.s.get(j).is_some_and(|c| c.is_ascii_digit()) { whole = false; self.i = j; while self.peek().is_ascii_digit() { self.i += 1; } } }
                let t = core::str::from_utf8(&self.s[a..self.i]).unwrap();
                if whole { match t.parse() { Ok(i) => V::Int(i), _ => { if t.len() > 4300 { over("a huge number") } let b = Big::read(t.trim_start_matches('-').as_bytes(), 10).v(); if t.starts_with('-') { sub(&V::Int(0), &b)? } else { b } } } } else { V::Float(t.parse().unwrap()) }
            }
        };
        self.deep -= 1; Ok(v)
    }
    fn text(&mut self) -> Py<V> {
        let from = self.i; self.i += 1; let mut o = vec![];
        loop {
            let a = self.i; while !matches!(self.peek(), b'"' | b'\\' | 0..=31) { self.i += 1; }
            if o.is_empty() && self.peek() == b'"' { self.i += 1; return Ok(s(&self.s[a..self.i - 1])); }
            o.extend_from_slice(&self.s[a..self.i]);
            match self.peek() {
                b'"' => { self.i += 1; return Ok(s(o)); }
                b'\\' => {
                    self.i += 2; if self.i > self.s.len() { return Err(self.wrong("Unterminated string starting at", from)) }
                    match self.s.get(self.i - 1) { Some(b'n') => o.push(10), Some(b't') => o.push(9), Some(b'r') => o.push(13), Some(b'b') => o.push(8), Some(b'f') => o.push(12), Some(c @ (b'"' | b'\\' | b'/')) => o.push(*c),
                        Some(b'u') => { let mut c = self.hex()?; if (0xD800..0xDC00).contains(&c) && self.s[self.i..].starts_with(b"\\u") { self.i += 2; let d = self.hex()?; if !(0xDC00..0xE000).contains(&d) { over("half a character") } c = 0x10000 + ((c - 0xD800) << 10) + d - 0xDC00; } o.extend(char::from_u32(c).unwrap_or_else(|| over("half a character")).encode_utf8(&mut [0; 4]).as_bytes()); }
                        _ => return Err(self.wrong("Invalid \\escape", self.i - 2)) }
                }
                _ => if self.i >= self.s.len() { return Err(self.wrong("Unterminated string starting at", from)) } else { return Err(self.wrong("Invalid control character at", self.i)) },
            }
        }
    }
    fn hex(&mut self) -> Py<u32> { let t = self.s.get(self.i..self.i + 4).filter(|t| t.iter().all(|c| c.is_ascii_hexdigit())).ok_or_else(|| self.wrong("Invalid \\uXXXX escape", self.i - 1))?; self.i += 4; Ok(u32::from_str_radix(core::str::from_utf8(t).unwrap(), 16).unwrap()) }
}
fn quoted(t: Text, ascii: bool, o: &mut Vec<u8>) {
    o.push(b'"');
    if t.b.iter().all(|c| (b' '..=b'~').contains(c) && *c != b'"' && *c != b'\\') { o.extend_from_slice(t.b); o.push(b'"'); return; }
    for c in t.str().chars() { match c { '"' => o.extend(b"\\\""), '\\' => o.extend(b"\\\\"), '\n' => o.extend(b"\\n"), '\r' => o.extend(b"\\r"), '\t' => o.extend(b"\\t"), '\x08' => o.extend(b"\\b"), '\x0c' => o.extend(b"\\f"), ' '..='~' => o.push(c as u8), c if c < ' ' || ascii => for u in c.encode_utf16(&mut [0; 2]) { o.extend(format!("\\u{u:04x}").bytes()); }, c => o.extend(c.encode_utf8(&mut [0; 4]).as_bytes()) } }
    o.push(b'"');
}
struct Out { ascii: bool, indent: Option<Vec<u8>>, comma: Vec<u8>, colon: Vec<u8>, sort: bool }
fn write(v: &V, w: &Out, deep: usize, o: &mut Vec<u8>) -> Py<()> {
    if let Some(t) = v.text() { return Ok(quoted(t, w.ascii, o)); }
    if deep > 200 { over("deep JSON") }
    let line = |d: usize, o: &mut Vec<u8>| if let Some(i) = &w.indent { o.push(b'\n'); for _ in 0..d { o.extend(i); } };
    match v {
        V::None => o.extend(b"null"), V::Bool(b) => o.extend(if *b { &b"true"[..] } else { b"false" }), V::Int(_) | V::Big(_) => crate::text::write(v, o)?,
        V::Float(f) => o.extend(if f.is_nan() { "NaN".to_string() } else if f.is_infinite() { if *f > 0.0 { "Infinity" } else { "-Infinity" }.to_string() } else { float(*f) }.bytes()),
        V::List(_) | V::Tuple(_) => { let l = crate::iter::all(v)?; if l.is_empty() { return Ok(o.extend(b"[]")); } o.push(b'['); for (i, x) in l.iter().enumerate() { if i > 0 { o.extend(&w.comma); } line(deep + 1, o); write(x, w, deep + 1, o)?; } line(deep, o); o.push(b']'); }
        V::Dict(d) => {
            let d = d.r();
            if d.n == 0 { return Ok(o.extend(b"{}")); }
            let mut e: Vec<(&V, &V)> = d.iter().collect(); if w.sort { crate::val::sort(&mut e, |a, b| Ok(cmp(a.0, b.0, "<")?.unwrap()))?; }
            o.push(b'{');
            for (i, (k, x)) in e.into_iter().enumerate() { if i > 0 { o.extend(&w.comma); } line(deep + 1, o); match k { V::Short(..) | V::Str(_) => quoted(k.text().unwrap(), w.ascii, o), V::Int(_) | V::Big(_) | V::Float(_) | V::Bool(_) | V::None => { o.push(b'"'); write(k, w, deep, o)?; o.push(b'"'); } _ => over("such a key") } o.extend(&w.colon); write(x, w, deep + 1, o)?; }
            line(deep, o); o.push(b'}');
        }
        _ => over("such a thing in JSON"),
    }
    Ok(())
}
/// The shortest way.
pub fn write_plain(v: &V, o: &mut Vec<u8>) -> Py<()> { write(v, &Out { ascii: true, indent: None, comma: vec![b','], colon: vec![b':'], sort: false }, 0, o)?; Ok(()) }
fn sub(a: &V, b: &V) -> Py<V> { bin(crate::parse::Op::Sub, a, b) }
pub fn call(n: N, a: Vec<V>, kw: Kw) -> Py<V> {
    Ok(match n {
        N::load | N::loads => {
            only(&a, 1, &kw, &[]); let t = match (n, a.first()) { (N::load, Some(f @ V::File(_))) => run_read(f)?, (N::loads, Some(v)) => v.clone(), _ => over("such an argument") };
            let b = match &t { V::Bytes(b) if core::str::from_utf8(b.b()).is_ok() => b.b(), _ => t.bytes().ok_or_else(|| if n == N::load { over("such an argument") } else { g().in_library.set(true); err::error!(TypeError, "the JSON object must be str, bytes or bytearray, not {}", kind(&t)) })? };
            if b.starts_with(b"\xEF\xBB\xBF") { over("a byte order mark") } let mut p = In { s: b, i: 0, deep: 0 }; let v = p.value()?; p.space(); if p.i != b.len() { return Err(p.wrong("Extra data", p.i)) } v
        }
        _ => {
            let k = if n == N::dump { 2 } else { 1 }; only(&a, k, &kw, &[N::indent, N::ensure_ascii, N::separators, N::sort_keys]); if a.len() < k { over("a missing argument") }
            let get = |n| arg(&a, &kw, 9, n);
            let indent = match get(N::indent) { None | Some(V::None) => None, Some(V::Int(i)) => Some(vec![b' '; (*i).max(0) as usize]), Some(t) => Some(t.bytes().unwrap_or_else(|| over("such an argument")).to_vec()) };
            let (comma, colon) = match get(N::separators) { None | Some(V::None) => (if indent.is_some() { b",".to_vec() } else { b", ".to_vec() }, b": ".to_vec()), Some(V::Tuple(t)) => match &t[..] { [a, b] if a.text().is_some() && b.text().is_some() => (a.bytes().unwrap().to_vec(), b.bytes().unwrap().to_vec()), _ => over("such an argument") }, _ => over("such an argument") };
            let w = Out { ascii: get(N::ensure_ascii).is_none_or(truth), indent, comma, colon, sort: get(N::sort_keys).is_some_and(truth) };
            let mut o = vec![]; write(&a[0], &w, 0, &mut o)?;
            if n == N::dumps { return Ok(s(o)); } method(&a[1], N::write as u32, vec![s(o)], vec![], false)?; V::None
        }
    })
}
fn run_read(f: &V) -> Py<V> { method(f, N::read as u32, vec![], vec![], false) }
