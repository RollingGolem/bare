// Glob wildcards count bytes. Only a whole ** component can cross a slash.
use bare::{pattern::{Pat, PO}, prelude::*, rt};

enum Part {
    Recursive,
    Literal(Vec<u8>),
    Suffix(Vec<u8>),
    Pattern(Pat),
}

pub struct Glob {
    choices: Vec<Vec<Part>>, fold: bool, pub name: bool, dir: bool,
}

impl Glob {
    pub fn new(pattern: &[u8], fold: bool) -> Option<Self> {
        let mut choices = vec![];
        expand(pattern, 0, &mut |p| {
            if choices.len() >= 64 || choices.len() * p.len() > 8192 { return None; }
            let mut parts = vec![];
            for s in p.split(|&b| b == b'/') {
                if s == b"**" {
                    if !matches!(parts.last(), Some(Part::Recursive)) { parts.push(Part::Recursive); }
                    continue;
                }
                let suffix = s.strip_prefix(b"*").unwrap_or(s);
                parts.push(if suffix.iter().any(|c| b"*?[\\".contains(c)) {
                    Part::Pattern(Pat::new(s, PO { nocase: fold, ..Default::default() }))
                } else if s.len() != suffix.len() { Part::Suffix(suffix.to_vec()) }
                else { Part::Literal(s.to_vec()) });
            }
            choices.push(parts);
            Some(())
        })?;
        Some(Self { choices, fold, name: false, dir: false })
    }

    pub fn exclude(pattern: &[u8]) -> Option<Self> {
        let dir = pattern.ends_with(b"/");
        let pattern = pattern.strip_suffix(b"/").unwrap_or(pattern);
        let name = !pattern.contains(&b'/');
        let pattern = pattern.strip_prefix(b"/").unwrap_or(pattern);
        if pattern.is_empty() || pattern.ends_with(b" ") { return None; }
        let mut g = Self::new(pattern, false)?;
        g.name = name;
        g.dir = dir;
        Some(g)
    }

    pub fn matches(&self, path: &[u8], name: &[u8], dir: bool) -> bool {
        (!self.dir || dir) && self.choices.iter().any(|p| if self.name { self.part(&p[0], name) } else { self.path(p, path) })
    }

    fn part(&self, p: &Part, s: &[u8]) -> bool {
        let equal = |x: &[u8], y: &[u8]| if self.fold { x.eq_ignore_ascii_case(y) } else { x == y };
        match p {
            Part::Recursive => true,
            Part::Literal(t) => equal(s, t),
            Part::Suffix(t) => s.len() >= t.len() && equal(&s[s.len() - t.len()..], t),
            Part::Pattern(p) => p.matches(s),
        }
    }

    fn path(&self, parts: &[Part], path: &[u8]) -> bool {
        if let [part] = parts {
            return matches!(part, Part::Recursive) || !path.contains(&b'/') && self.part(part, path);
        }
        let mut input = path.split(|&c| c == b'/');
        let (mut i, mut star) = (0, None);
        loop {
            if matches!(parts.get(i), Some(Part::Recursive)) {
                i += 1;
                if i == parts.len() { return input.next().is_some(); }
                star = Some((i, input.clone()));
                continue;
            }
            match (parts.get(i), input.next()) {
                (None, None) => return true,
                (Some(p), Some(s)) if self.part(p, s) => { i += 1; continue; }
                _ => {}
            }
            let Some((next, tail)) = &mut star else { return false };
            if tail.next().is_none() { return false; }
            i = *next;
            input = tail.clone();
        }
    }
}

// Expand small brace lists, keeping classes and escaped punctuation intact.
fn expand(s: &[u8], depth: usize, add: &mut impl FnMut(&[u8]) -> Option<()>) -> Option<()> {
    if depth > 6 || s.len() > 2048 { return None; }
    let mut open = None;
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'\\' => {
                i += 1;
                if *s.get(i)? == b'/' { return None; }
            }
            b'[' => {
                let j = i + 1 + matches!(s.get(i + 1), Some(b'^' | b'!')) as usize;
                let end = j + 1 + rt::memchr(s.get(j + 1..)?, b']')?;
                let class = &s[j..end];
                if !class.is_ascii() || class.iter().any(|c| b"[\\/".contains(c)) ||
                    class.windows(3).any(|w| w[1] == b'-' && w[0] > w[2]) { return None; }
                i = end;
            }
            b'{' if open.is_none() => open = Some(i),
            b'{' => return None,
            b'}' => {
                let j = open?;
                let body = &s[j + 1..i];
                if body.iter().any(|c| b"[\\/".contains(c)) { return None; }
                for choice in body.split(|&c| c == b',') {
                    if choice.is_empty() { return None; }
                    expand(&[&s[..j], choice, &s[i + 1..]].concat(), depth + 1, add)?;
                }
                return Some(());
            }
            _ => {}
        }
        i += 1;
    }
    if open.is_some() { return None; }
    add(s)
}
