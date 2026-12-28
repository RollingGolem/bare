// PDF tokens are shared by the file, page programs and ToUnicode maps.
use alloc::{borrow::Cow, vec::Vec};

pub fn white(c: u8) -> bool { matches!(c, 0 | b'\t' | b'\n' | 12 | b'\r' | b' ') }
fn delim(c: u8) -> bool { white(c) || b"()<>[]{}/%".contains(&c) }
fn digit(c: u8) -> Option<u8> {
    Some(match c { b'0'..=b'9' => c - b'0', b'A'..=b'F' => c - b'A' + 10, b'a'..=b'f' => c - b'a' + 10, _ => return None })
}
pub fn uint(s: &[u8]) -> Option<usize> {
    if s.is_empty() || s.len() > 10 { return None; }
    let mut n = 0;
    for &c in s { if !c.is_ascii_digit() { return None; } n = n * 10 + (c - b'0') as usize; }
    Some(n)
}
pub fn number(s: &[u8]) -> Option<f64> {
    let neg = s.first() == Some(&b'-');
    let s = if neg || s.first() == Some(&b'+') { &s[1..] } else { s };
    if s.is_empty() || s.len() > 16 || s == b"." { return None; }
    let (mut n, mut scale) = (0u64, 0u64);
    for &c in s {
        if c == b'.' && scale == 0 { scale = 1; continue; }
        if !c.is_ascii_digit() { return None; }
        n = n * 10 + (c - b'0') as u64;
        scale *= 10;
    }
    let v = n as f64 / scale.max(1) as f64;
    Some(if neg { -v } else { v })
}

#[derive(Clone, Copy)]
pub struct Tokens<'a>(pub &'a [u8]);
impl<'a> Tokens<'a> {
    pub fn more(&mut self) -> bool {
        loop {
            while self.0.first().is_some_and(|&c| white(c)) { self.0 = &self.0[1..]; }
            if self.0.first() != Some(&b'%') { return !self.0.is_empty(); }
            self.0 = &self.0[self.0.iter().position(|&c| matches!(c, b'\n' | b'\r')).unwrap_or(self.0.len())..];
        }
    }
    pub fn take(&mut self) -> Option<&'a [u8]> {
        self.more();
        let s = self.0;
        let mut i = 1;
        match *s.first()? {
            b'[' | b']' => (),
            c @ (b'>' | b'<') if s.get(1) == Some(&c) => i = 2,
            b'>' | b')' | b'{' | b'}' => return None,
            b'<' => {
                while s.get(i)? != &b'>' {
                    if !white(s[i]) { digit(s[i])?; }
                    i += 1;
                }
                i += 1;
            }
            b'(' => {
                let mut depth = 1;
                while depth != 0 {
                    match *s.get(i)? {
                        b'\\' => i += 1,
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => (),
                    }
                    i += 1;
                }
            }
            _ => {
                while i < s.len() && !delim(s[i]) { i += 1; }
                if s[0] == b'/' && (i == 1 || i > 128 || s[..i].split(|&c| c == b'#').skip(1).any(|part| !part.starts_with(b"20"))) { return None; }
            }
        }
        self.0 = &s[i..];
        Some(&s[..i])
    }
    pub fn expect(&mut self, word: &[u8]) -> Option<()> { (self.take()? == word).then_some(()) }
    pub fn sequence(&mut self, words: &[&[u8]]) -> Option<()> {
        for w in words { self.expect(w)?; }
        Some(())
    }
    pub fn uint(&mut self) -> Option<usize> { uint(self.take()?) }
    pub fn object(&mut self, left: &mut usize, depth: u8) -> Option<Value<'a>> {
        *left = left.checked_sub(1)?;
        if depth > 24 { return None; }
        let tok = self.take()?;
        Some(match tok {
            b"[" => {
                let mut a = Vec::new();
                while self.more() && self.0[0] != b']' { a.push(self.object(left, depth + 1)?); }
                self.expect(b"]")?;
                Value::Array(a)
            }
            b"<<" => {
                let mut d = Vec::new();
                loop {
                    let k = self.take()?;
                    if k == b">>" { break; }
                    if k[0] != b'/' || d.len() == 4096 || matches!(k, b"/Encrypt" | b"/EncryptMetadata" |
                        b"/Perms" | b"/DocMDP" | b"/Crypt" | b"/Linearized" | b"/XRefStm") { return None; }
                    d.push((k, self.object(left, depth + 1)?));
                }
                d.sort_unstable_by_key(|e| e.0);
                if d.windows(2).any(|e| e[0].0 == e[1].0) { return None; }
                Value::Dict(d)
            }
            b"true" | b"false" | b"null" => Value::Atom(tok),
            [b'/' | b'(' | b'<', ..] if tok != b"/Crypt" => Value::Atom(tok),
            _ => {
                number(tok)?;
                if tok[0].is_ascii_digit() {
                    let mut next = *self;
                    if next.more() && next.0[0] == b'0' && next.take()? == b"0" &&
                        next.more() && next.0[0] == b'R' && next.take()? == b"R" {
                        *self = next;
                        return Some(Value::Ref(uint(tok)?));
                    }
                }
                Value::Atom(tok)
            }
        })
    }
}

#[derive(Default)]
pub enum Value<'a> {
    #[default] Missing, Atom(&'a [u8]), Ref(usize), Array(Vec<Value<'a>>), Dict(Vec<(&'a [u8], Value<'a>)>),
}
impl<'a> Value<'a> {
    pub fn atom(&self) -> Option<&'a [u8]> { if let Self::Atom(b) = self { Some(b) } else { None } }
    pub fn id(&self) -> Option<usize> { if let Self::Ref(n) = self { Some(*n) } else { None } }
    pub fn uint(&self) -> Option<usize> { uint(self.atom()?) }
    pub fn num(&self) -> Option<f64> { number(self.atom()?) }
    pub fn array(&self) -> Option<&[Value<'a>]> { if let Self::Array(a) = self { Some(a) } else { None } }
    pub fn get(&self, k: &[u8]) -> Option<&Self> {
        let Self::Dict(d) = self else { return None };
        Some(&d[d.binary_search_by_key(&k, |e| e.0).ok()?].1)
    }
    pub fn name(&self, key: &[u8]) -> Option<&'a [u8]> { self.get(key)?.atom() }
    pub fn is(&self, kind: &[u8]) -> bool { self.name(b"/Type") == Some(kind) }
}

pub fn string(tok: &[u8]) -> Option<Cow<'_, [u8]>> {
    let s = tok.get(1..tok.len().checked_sub(1)?)?;
    let mut out;
    match tok[0] {
        b'<' if tok.last() == Some(&b'>') => {
            out = Vec::with_capacity(s.len().div_ceil(2));
            let mut hi = true;
            for &c in s {
                if white(c) { continue; }
                let v = digit(c)?;
                if hi { out.push(v << 4); } else { *out.last_mut()? |= v; }
                hi = !hi;
            }
        }
        b'(' => {
            if !s.contains(&b'\\') && !s.contains(&b'\r') { return Some(Cow::Borrowed(s)); }
            out = Vec::with_capacity(s.len());
            let mut it = s.iter().copied().peekable();
            while let Some(c) = it.next() {
                out.push(match c {
                    b'\r' => { it.next_if_eq(&b'\n'); b'\n' }
                    b'\\' => match it.next()? {
                        b'n' => b'\n', b'r' => b'\r', b't' => b'\t', b'b' => 8, b'f' => 12,
                        b'\n' => continue, b'\r' => { it.next_if_eq(&b'\n'); continue; }
                        c @ b'0'..=b'7' => {
                            let mut n = c - b'0';
                            for _ in 0..2 {
                                let Some(b) = it.next_if(|b| matches!(b, b'0'..=b'7')) else { break };
                                n = n << 3 | (b - b'0');
                            }
                            n
                        }
                        c => c,
                    },
                    c => c,
                });
            }
        }
        _ => return None,
    }
    Some(Cow::Owned(out))
}
