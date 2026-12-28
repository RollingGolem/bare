//! SQLite folds ASCII letters only. Underscores consume a whole UTF-8 character.
use bare::rt::{self, Rare};
use crate::value::text;

pub enum Pattern { Exact, Prefix, Suffix, Contains([Rare; 2]), Wild(u8) }
impl Pattern {
    pub fn new(p: &[u8], escape: u8) -> Self {
        if escape != 0 || !p.is_ascii() || p.contains(&b'_') { return Self::Wild(escape); }
        let left = p.starts_with(b"%");
        let right = p.ends_with(b"%");
        if p == b"%" { return Self::Prefix; }
        let inner = &p[left as usize..p.len()-right as usize];
        if inner.contains(&b'%') { return Self::Wild(0); }
        match (left, right) {
            (false, false) => Self::Exact,
            (false, true) => Self::Prefix,
            (true, false) => Self::Suffix,
            (true, true) if inner.is_empty() => Self::Wild(0),
            (true, true) => {
                let at = |at: usize| Rare { at, byte: inner[at].to_ascii_lowercase(), fold: if inner[at].is_ascii_alphabetic() { 32 } else { 0 } };
                Self::Contains([at(0), at(inner.len()-1)])
            }
        }
    }
    pub fn matches(&self, s: &[u8], p: &[u8]) -> Option<bool> {
        let n = p.len();
        Some(match self {
            Self::Exact => (s.len() == n || s.get(n) == Some(&0)) && s[..n].eq_ignore_ascii_case(p),
            Self::Prefix => s.len() >= n-1 && s[..n-1].eq_ignore_ascii_case(&p[..n-1]),
            Self::Suffix => {
                let s = text(s);
                s.len() >= n-1 && s[s.len()-(n-1)..].eq_ignore_ascii_case(&p[1..])
            }
            Self::Contains(pair) => contains(s, &p[1..n-1], pair),
            Self::Wild(escape) => return wild(text(s), p, *escape),
        })
    }
}

fn contains(s: &[u8], part: &[u8], pair: &[Rare; 2]) -> bool {
    if s.len() < part.len() { return false; }
    let end = s.len() - part.len() + 1;
    let vector = end >= 32 && rt::has(1);
    let mut i = 0;
    while i < end {
        if vector {
            // Both probes stay inside s, including the final 32-byte load.
            let Some(k) = (unsafe { rt::pair::<true>(pair, s.as_ptr(), i, end) }) else { return false };
            i = k;
        } else if s[i] | pair[0].fold != pair[0].byte { i += 1; continue; }
        if s[i..i+part.len()].eq_ignore_ascii_case(part) { return rt::memchr(&s[..i], 0).is_none(); }
        i += 1;
    }
    false
}

fn wild(s: &[u8], pattern: &[u8], escape: u8) -> Option<bool> {
    if !s.is_ascii() { core::str::from_utf8(s).ok()?; }
    fn next(s: &[u8], mut i: usize) -> usize {
        i += 1;
        while i < s.len() && s[i] & 0xc0 == 0x80 { i += 1; }
        i
    }
    let (mut i, mut j, mut retry) = (0, 0, None);
    while i < s.len() {
        if let Some(&c) = pattern.get(j) {
            if c == escape {
                j += 1;
                if pattern.get(j).is_some_and(|b| b.eq_ignore_ascii_case(&s[i])) { i += 1; j += 1; continue; }
            } else if c == b'%' {
                j += 1;
                if j == pattern.len() { return Some(true); }
                retry = Some((i,j));
                continue;
            } else if c == b'_' { i = next(s, i); j += 1; continue; }
            else if c.eq_ignore_ascii_case(&s[i]) { i += 1; j += 1; continue; }
        }
        let Some((k, p)) = retry else { return Some(false) };
        i = next(s, k);
        j = p;
        retry = Some((i, j));
    }
    Some(j == pattern.len() || escape != b'%' && pattern[j..].iter().all(|&b| b == b'%'))
}
