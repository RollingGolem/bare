use bare::prelude::*;
use crate::value::Literal;

fn first(c: u8) -> bool { c.is_ascii_alphabetic() || c == b'_' || c >= 128 }
fn more(c: u8) -> bool { first(c) || c.is_ascii_digit() || c == b'$' }

pub fn tokens(mut s: &[u8]) -> Option<Vec<&[u8]>> {
    if s.len() > 65536 || s.contains(&0) { return None; }
    core::str::from_utf8(s).ok()?;
    let mut v = vec![];
    while let Some(&c) = s.first() {
        if matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 12) { s = &s[1..]; continue; }
        if s.starts_with(b"--") {
            s = &s[s.iter().position(|&b| b == b'\n').unwrap_or(s.len())..];
            continue;
        }
        if s.starts_with(b"/*") {
            s = &s[4+s[2..].windows(2).position(|w| w == b"*/")?..];
            continue;
        }
        if v.len() >= 4096 { return None; }
        let n = match c {
            b'\'' | b'"' | b'[' | b'\x60' => {
                let end = if c == b'[' { b']' } else { c };
                let mut n = 1;
                loop {
                    n += s[n..].iter().position(|&b| b == end)? + 1;
                    if end != b']' && s.get(n) == Some(&end) { n += 1; } else { break n; }
                }
            }
            c if first(c) => s.iter().position(|&b| !more(b)).unwrap_or(s.len()),
            b'0'..=b'9' => {
                let n = s.iter().position(|b| !b.is_ascii_digit()).unwrap_or(s.len());
                if s.get(n).is_some_and(|&b| more(b) || b == b'.') { return None; }
                n
            }
            b'<' | b'>' | b'=' | b'!' => 1 + (s.get(1) == Some(&b'=') || s.starts_with(b"<>")) as usize,
            b'(' | b')' | b',' | b'.' | b';' | b'*' | b'+' | b'-' => 1,
            _ => return None,
        };
        v.push(&s[..n]);
        s = &s[n..];
    }
    Some(v)
}

fn unquote(word: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(word.len()-2);
    let mut i = 1;
    while i < word.len()-1 {
        out.push(word[i]);
        i += 1 + (word[i] == word[0] && word[0] != b'[') as usize;
    }
    out
}

#[derive(Clone, Copy)]
pub struct Sql<'a>(pub &'a [&'a [u8]]);
impl<'a> Sql<'a> {
    pub fn pop(&mut self) -> Option<&'a [u8]> {
        let (&word, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(word)
    }
    pub fn take(&mut self, word: &[u8]) -> bool {
        if !self.0.first().is_some_and(|w| w.eq_ignore_ascii_case(word)) { return false; }
        self.0 = &self.0[1..];
        true
    }
    pub fn require(&mut self, word: &[u8]) -> Option<()> { self.take(word).then_some(()) }
    pub fn done(&self) -> Option<()> { self.0.is_empty().then_some(()) }
    pub fn schema_name(&mut self) -> Option<Vec<u8>> {
        if self.0.first()?[0] != b'\'' { return self.name(); }
        let mut name = unquote(self.pop()?);
        name.make_ascii_lowercase();
        Some(name)
    }
    pub fn name(&mut self) -> Option<Vec<u8>> {
        let word = self.pop()?;
        let mut name = if matches!(word[0], b'"' | b'\x60' | b'[') { unquote(word) } else {
            if !first(word[0]) { return None; }
            let name = word.to_ascii_lowercase();
            // Reserved tokens cannot be unquoted names even when such a column exists.
            if matches!(name.as_slice(), b"add"|b"all"|b"alter"|b"and"|b"as"|b"autoincrement"|b"between"|b"case"|
                b"check"|b"collate"|b"commit"|b"constraint"|b"create"|b"current_date"|b"current_time"|b"current_timestamp"|
                b"default"|b"deferrable"|b"delete"|b"distinct"|b"drop"|b"else"|b"escape"|b"except"|b"exists"|b"foreign"|
                b"from"|b"group"|b"having"|b"in"|b"index"|b"insert"|b"intersect"|b"into"|b"is"|b"isnull"|b"join"|
                b"limit"|b"not"|b"nothing"|b"notnull"|b"null"|b"on"|b"or"|b"order"|b"primary"|b"references"|b"returning"|
                b"select"|b"set"|b"table"|b"then"|b"to"|b"transaction"|b"union"|b"unique"|b"update"|b"using"|b"values"|
                b"when"|b"where") { return None; }
            return Some(name);
        };
        name.make_ascii_lowercase();
        Some(name)
    }
    pub fn integer(&mut self) -> Option<i64> {
        let neg = self.take(b"-");
        if !neg { self.take(b"+"); }
        let word = self.pop()?;
        if !word[0].is_ascii_digit() { return None; }
        let n = core::str::from_utf8(word).ok()?.parse::<u64>().ok()?;
        if neg && n == 1<<63 { return Some(i64::MIN); }
        let i = i64::try_from(n).ok()?;
        Some(if neg { -i } else { i })
    }
    pub fn literal(&mut self) -> Option<Literal> {
        if self.take(b"null") { return Some(Literal::Null); }
        if self.0.first()?[0] == b'\'' { return Some(Literal::Text(unquote(self.pop()?))); }
        Some(Literal::Int(self.integer()?))
    }
}
