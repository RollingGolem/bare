// Shell patterns (with extglob) and pathname expansion.
use crate::prelude::*;
use crate::{locale::{self as loc, decode}, sys};
type B = Vec<u8>;

#[derive(Debug, Clone)]
pub enum Tok { Ch(u32), Any, Star, Set(Box<Set>), Ext(u8, Vec<Vec<Tok>>) }
#[derive(Debug, Clone)]
pub struct Set { neg: bool, items: Vec<It> }
#[derive(Debug, Clone)]
enum It { Ch(u32), R(u32, u32), Class(u8), Eq(u32), Exact(u32) }
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct PO { pub ext: bool, pub nocase: bool, pub utf8: bool, /** Ranges go by the locale's order, as in fnmatch, not the shell's. */ pub iso: bool }
#[derive(Debug)]
pub struct Pat { pub toks: Vec<Tok>, pub has_ext: bool, pub o: PO, pub lit: Option<B>, star: Star, bytes: Option<Box<Pat>> }
/// `*c` and `c*` for an ASCII c, which trimming does with a byte search.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Star { No, Before(u8), After(u8) }

pub fn char_count(s: &[u8], utf8: bool) -> usize {
    if !utf8 || s.is_ascii() { return s.len(); }
    if core::str::from_utf8(s).is_ok() { return s.iter().filter(|&&c| c & 0xC0 != 0x80).count(); }
    let (mut i, mut n) = (0, 0);
    while i < s.len() { i += decode(s, i, true).1; n += 1; }
    n
}
/// Byte offset of the n-th character.
pub fn char_offset(s: &[u8], n: usize, utf8: bool) -> usize {
    if !utf8 { return n.min(s.len()); }
    let mut i = 0;
    let mut k = 0;
    while k < n && i < s.len() { i += if s[i] < 0x80 { 1 } else { decode(s, i, true).1 }; k += 1; }
    i
}
impl PO {
    fn fold(self, c: u32) -> u32 { if self.nocase && (self.utf8 || c < 128) { loc::lower(c) } else { c } }
    fn rank(self, c: u32) -> u32 {
        if !self.iso { c }
        else if !self.utf8 { if c < 128 { loc::rank(c, loc::Coll::Iso).unwrap() + 1 } else { 0 } }
        else { loc::rank(c, loc::Coll::Iso).unwrap_or(c | 1 << 31) }
    }
}
fn in_class(k: u8, c: u32) -> bool { match k { 12 => c == b'_' as u32 || loc::is(loc::ALNUM, c), 13 => c < 128, _ => loc::is(k, c) } }

impl Set {
    fn has(&self, c: u32, o: PO) -> bool {
        self.items.iter().any(|i| match *i {
            It::Ch(x) => x == o.fold(c),
            It::Exact(x) => x == c,
            It::R(a, b) => { let r = o.rank(o.fold(c)); a <= r && r <= b }
            It::Class(k) => (o.utf8 || c < 128) && in_class(k, c),
            It::Eq(x) => (o.utf8 || c < 128 && x < 128) && loc::same_primary(x, c, loc::Coll::Iso),
        }) != self.neg
    }
}
/// POSIX names of the punctuation characters, for `[.name.]`.
const NAMES: &[(&[u8], u8)] = &[(b"space", b' '), (b"exclamation-mark", b'!'), (b"quotation-mark", b'"'), (b"number-sign", b'#'), (b"dollar-sign", b'$'), (b"percent-sign", b'%'), (b"ampersand", b'&'), (b"apostrophe", b'\''),
    (b"left-parenthesis", b'('), (b"right-parenthesis", b')'), (b"asterisk", b'*'), (b"plus-sign", b'+'), (b"comma", b','), (b"hyphen", b'-'), (b"hyphen-minus", b'-'), (b"minus", b'-'), (b"dash", b'-'), (b"period", b'.'), (b"full-stop", b'.'), (b"slash", b'/'), (b"solidus", b'/'),
    (b"colon", b':'), (b"semicolon", b';'), (b"less-than-sign", b'<'), (b"equals-sign", b'='), (b"greater-than-sign", b'>'), (b"question-mark", b'?'), (b"commercial-at", b'@'), (b"left-square-bracket", b'['), (b"backslash", b'\\'), (b"reverse-solidus", b'\\'),
    (b"right-square-bracket", b']'), (b"circumflex", b'^'), (b"circumflex-accent", b'^'), (b"underscore", b'_'), (b"low-line", b'_'), (b"grave-accent", b'`'), (b"left-brace", b'{'), (b"left-curly-bracket", b'{'), (b"vertical-line", b'|'), (b"right-brace", b'}'),
    (b"right-curly-bracket", b'}'), (b"tilde", b'~'), (b"tab", b'\t'), (b"newline", b'\n')];
/// The character a `[.x.]` stands for and the index after it.
fn coll(p: &[u8], i: usize, o: PO, file: bool) -> Option<(u32, usize)> {
    let n = sys::find(p.get(i + 2..)?, b".]")?;
    let name = &p[i + 2..i + 2 + n];
    if name.is_empty() { return None; }
    if !file { if let Some(x) = NAMES.iter().find(|x| x.0 == name) { return Some((x.1 as u32, i + n + 4)); } }
    let (c, k) = decode(name, 0, o.utf8);
    if k == n { Some((c, i + n + 4)) } else { None }
}
fn set(p: &[u8], mut i: usize, o: PO, file: bool) -> Option<(Set, usize)> {
    let mut s = Set { neg: false, items: Vec::new() };
    let start = i;
    if matches!(p.get(i), Some(b'!' | b'^')) { s.neg = true; i += 1; }
    let first = i;
    loop {
        let c = *p.get(i)?;
        if c == b']' && i > first { return Some((s, i + 1)); }
        let sym = if c == b'[' && p.get(i + 1) == Some(&b'.') { coll(p, i, o, file) } else { None };
        if sym.is_none() && c == b'[' && matches!(p.get(i + 1), Some(b':' | b'.' | b'=')) {
            let k = p[i + 1];
            if let Some(n) = sys::find(&p[i + 2..], &[k, b']']) {
                let name = &p[i + 2..i + 2 + n];
                let item = match (k, name) {
                    (b':', b"word") if !file => Some(It::Class(12)),
                    (b':', b"ascii") if !file => Some(It::Class(13)),
                    (b':', _) => loc::class(name).map(It::Class),
                    (b'=', [_, ..]) => {
                        let (c, len) = decode(name, 0, o.utf8);
                        (len == n).then_some(if o.iso { It::Eq(c) } else { It::Exact(c) })
                    }
                    _ => None,
                };
                if let Some(x) = item { s.items.push(x); }
                else if file { s.neg = false; return Some((s, start + bracket_len(&p[start..])?)); }
                i += n + 4;
                continue;
            }
        }
        let lo = if let Some((c, e)) = sym { i = e; c } else {
            if c == b'\\' && i + 1 < p.len() { i += 1; }
            let (c, n) = decode(p, i, o.utf8);
            i += n;
            c
        };
        if p.get(i) == Some(&b'-') && p.get(i + 1).map_or(false, |&c| c != b']') {
            i += 1;
            if p[i] == b'\\' && i + 1 < p.len() { i += 1; }
            let hi = if let Some((c, e)) = if p[i..].starts_with(b"[.") { coll(p, i, o, file) } else { None } { i = e; c } else { let (c, n) = decode(p, i, o.utf8); i += n; c };
            s.items.push(It::R(o.rank(o.fold(lo)), o.rank(o.fold(hi))));
        } else { s.items.push(if file && sym.is_some() { It::Exact(lo) } else { It::Ch(o.fold(lo)) }); }
    }
}
/// Length up to and including the `]` of a bracket expression whose `[` was just passed.
pub fn bracket_len(p: &[u8]) -> Option<usize> {
    let mut i = if matches!(p.first(), Some(b'!' | b'^')) { 1 } else { 0 };
    let first = i;
    loop {
        match *p.get(i)? {
            b']' if i > first => return Some(i + 1),
            b'\\' => i += 1,
            b'[' if matches!(p.get(i + 1), Some(b':' | b'.' | b'=')) => if let Some(n) = sys::find(&p[i + 2..], &[p[i + 1], b']']) { i += n + 3; },
            _ => {}
        }
        i += 1;
    }
}
/// Whether a match may begin with a dot that isn't matched by a wildcard.
fn lead_dot(t: &[Tok]) -> bool {
    match t.first() {
        Some(Tok::Ch(46)) => true,
        Some(Tok::Ext(b'!', _)) => false,
        Some(Tok::Ext(op, alts)) => alts.iter().any(|a| lead_dot(a) || a.is_empty() && lead_dot(&t[1..])) || matches!(op, b'?' | b'*') && lead_dot(&t[1..]),
        _ => false,
    }
}
/// Finds the `)` matching an extglob opened just before i, noting top-level `|` positions.
fn ext_end(p: &[u8], mut i: usize) -> Option<(usize, Vec<usize>)> {
    let (mut d, mut bars) = (0, vec![]);
    while i < p.len() {
        match p[i] {
            b'\\' => i += 1,
            // A bracket expression hides the group's own punctuation.
            b'[' => i += bracket_len(&p[i + 1..])?,
            b'(' => d += 1,
            b')' if d == 0 => return Some((i, bars)),
            b')' => d -= 1,
            b'|' if d == 0 => bars.push(i),
            _ => {}
        }
        i += 1;
    }
    None
}
fn toks(p: &[u8], o: PO, file: bool, ext: &mut bool) -> Vec<Tok> {
    let mut v = Vec::with_capacity(p.len());
    let mut i = 0;
    while i < p.len() {
        let c = p[i];
        if o.ext && matches!(c, b'?' | b'*' | b'@' | b'+' | b'!') && p.get(i + 1) == Some(&b'(') {
            if let Some((e, bars)) = ext_end(p, i + 2) {
                let mut alts = Vec::new();
                let mut s = i + 2;
                for b in bars.into_iter().chain([e]) { alts.push(toks(&p[s..b], o, file, ext)); s = b + 1; }
                *ext = true;
                v.push(Tok::Ext(c, alts));
                i = e + 1;
                continue;
            }
        }
        match c {
            b'*' => { if !matches!(v.last(), Some(Tok::Star)) { v.push(Tok::Star); } i += 1; continue; }
            b'?' => { v.push(Tok::Any); i += 1; continue; }
            b'[' => if let Some((s, e)) = set(p, i + 1, o, file) { v.push(Tok::Set(Box::new(s))); i = e; continue; },
            b'\\' if i + 1 < p.len() => i += 1,
            b'\\' if file => { v.push(Tok::Set(Box::new(Set { neg: false, items: vec![] }))); break; }
            _ => {}
        }
        let (c, n) = decode(p, i, o.utf8);
        v.push(Tok::Ch(o.fold(c)));
        i += n;
    }
    v
}
impl Pat {
    pub fn new(p: &[u8], o: PO) -> Pat { Self::compile(p, o, false) }
    fn compile(p: &[u8], o: PO, file: bool) -> Pat {
        let mut e = false;
        let toks = toks(p, o, file, &mut e);
        let star = match &toks[..] { [Tok::Star, Tok::Ch(c)] if *c < 128 && !o.nocase => Star::Before(*c as u8), [Tok::Ch(c), Tok::Star] if *c < 128 && !o.nocase => Star::After(*c as u8), _ => Star::No };
        let lit = Pat::literal(&toks, o);
        Pat { toks, has_ext: e, o, lit, star, bytes: None }
    }
    /// For a file's name in the user's locale, as fnmatch reads it.
    pub fn name(p: &[u8], nocase: bool) -> Pat {
        let o = PO { ext: false, nocase, utf8: loc::cur(0).utf8 && core::str::from_utf8(p).is_ok(), iso: loc::cur(1).iso };
        let mut pat = Self::compile(p, o, true);
        // GNU fnmatch also tries bytes after a failed wide match.
        if o.utf8 && (p.iter().any(|c| matches!(c, b'?' | b'[')) || nocase && !p.is_ascii()) {
            pat.bytes = Some(Box::new(Self::compile(p, PO { utf8: false, ..o }, true)));
        }
        pat
    }
    /// Whether it starts with a dot, as it must to match hidden names.
    pub fn dot(&self) -> bool { lead_dot(&self.toks) }
    fn literal(toks: &[Tok], o: PO) -> Option<B> {
        if o.nocase { return None; }
        let mut b = B::new();
        for t in toks {
            match t { Tok::Ch(c) if (0xDC80..0xDD00).contains(c) || !o.utf8 => b.push(*c as u8), Tok::Ch(c) => loc::push_utf8(&mut b, *c), _ => return None }
        }
        Some(b)
    }
    fn one(&self, t: &Tok, c: u32) -> bool {
        match t { Tok::Ch(x) => *x == self.o.fold(c), Tok::Any => true, Tok::Set(s) => s.has(c, self.o), _ => false }
    }
    pub fn matches(&self, s: &[u8]) -> bool {
        if let Some(b) = &self.bytes {
            if !s.is_ascii() { return core::str::from_utf8(s).is_ok() && self.test(s) || b.test(s); }
        }
        self.test(s)
    }
    fn test(&self, s: &[u8]) -> bool {
        if self.has_ext { return self.ext(&self.toks, s, 0, &mut |e| e == s.len()); }
        let t = &self.toks;
        let (mut p, mut i) = (0, 0);
        let mut back: Option<(usize, usize)> = None;
        loop {
            if p < t.len() {
                if let Tok::Star = t[p] {
                    p += 1;
                    if p == t.len() { return true; }
                    back = Some((p, i));
                    continue;
                }
                if i < s.len() {
                    let (c, n) = decode(s, i, self.o.utf8);
                    if self.one(&t[p], c) { p += 1; i += n; continue; }
                }
            } else if i == s.len() { return true; }
            match back {
                Some((bp, bi)) if bi < s.len() => {
                    let mut ni = bi + decode(s, bi, self.o.utf8).1;
                    if let Tok::Ch(c) = t[bp] { if c < 128 && !self.o.nocase { match sys::find_byte(&s[ni..], c as u8) { Some(k) => ni += k, None => return false } } }
                    back = Some((bp, ni));
                    p = bp;
                    i = ni;
                }
                _ => return false,
            }
        }
    }
    /// Continuation-passing backtracking matcher for patterns with extglob groups.
    fn ext(&self, t: &[Tok], s: &[u8], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
        let Some(f) = t.first() else { return k(i) };
        let rest = &t[1..];
        match f {
            Tok::Star => {
                let mut j = i;
                loop {
                    if self.ext(rest, s, j, k) { return true; }
                    if j >= s.len() { return false; }
                    j += decode(s, j, self.o.utf8).1;
                }
            }
            Tok::Ext(b'!', alts) => {
                let mut j = i;
                loop {
                    let sub = &s[i..j];
                    if !alts.iter().any(|a| self.ext(a, sub, 0, &mut |e| e == sub.len())) && self.ext(rest, s, j, k) { return true; }
                    if j >= s.len() { return false; }
                    j += decode(s, j, self.o.utf8).1;
                }
            }
            Tok::Ext(op, alts) => {
                if matches!(op, b'?' | b'*') && self.ext(rest, s, i, k) { return true; }
                let many = matches!(op, b'*' | b'+');
                alts.iter().any(|a| self.ext(a, s, i, &mut |e| {
                    if many { if e == i { return self.ext(rest, s, e, k); } self.repeat(alts, rest, s, e, k) } else { self.ext(rest, s, e, k) }
                }))
            }
            _ => {
                if i >= s.len() { return false; }
                let (c, n) = decode(s, i, self.o.utf8);
                self.one(f, c) && self.ext(rest, s, i + n, k)
            }
        }
    }
    fn repeat(&self, alts: &[Vec<Tok>], rest: &[Tok], s: &[u8], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
        if self.ext(rest, s, i, k) { return true; }
        alts.iter().any(|a| self.ext(a, s, i, &mut |e| e > i && self.repeat(alts, rest, s, e, k)))
    }
    /// End of the longest or shortest match starting at 0.
    pub fn prefix(&self, s: &[u8], long: bool) -> Option<usize> {
        if let Star::Before(c) = self.star { return if long { s.iter().rposition(|&x| x == c) } else { s.iter().position(|&x| x == c) }.map(|n| n + 1); }
        let t = &self.toks;
        if self.has_ext || t.len() > 63 {
            let mut best = None;
            self.ext(t, s, 0, &mut |e| {
                if best.map_or(true, |b| if long { e > b } else { e < b }) { best = Some(e); }
                if long { e == s.len() } else { e == 0 }
            });
            return best;
        }
        // Bit-parallel NFA over token positions.
        let accept = 1u64 << t.len();
        let mut stars = 0u64;
        for (i, x) in t.iter().enumerate() { if let Tok::Star = x { stars |= 1 << i; } }
        let close = |mut st: u64| { let mut n = st & stars; while n != 0 { st |= n << 1; n = (n << 1) & stars; } st };
        let mut st = close(1);
        let mut best = None;
        let mut i = 0;
        loop {
            if st & accept != 0 { best = Some(i); if !long { return best; } }
            if i >= s.len() { return best; }
            if long && t.last().map_or(false, |l| matches!(l, Tok::Star)) && st & (1 << (t.len() - 1)) != 0 { return Some(s.len()); }
            let (c, n) = decode(s, i, self.o.utf8);
            let mut nx = st & stars;
            let mut m = st & !stars & (accept - 1);
            while m != 0 {
                let b = m.trailing_zeros() as usize;
                if self.one(&t[b], c) { nx |= 2 << b; }
                m &= m - 1;
            }
            st = close(nx);
            if st == 0 { return best; }
            i += n;
        }
    }
    /// Start of the longest or shortest match ending at the end of s.
    pub fn suffix(&self, s: &[u8], long: bool) -> Option<usize> {
        let boundary = |i: usize| i == s.len() || !self.o.utf8 || s[i] & 0xC0 != 0x80;
        if let Star::After(c) = self.star { return if long { s.iter().position(|&x| x == c) } else { s.iter().rposition(|&x| x == c) }; }
        if let Some(l) = &self.lit { return if s.ends_with(l) { Some(s.len() - l.len()) } else { None }; }
        // Skip positions that cannot start a match when the pattern begins with a plain ASCII byte.
        let first = match self.toks.first() { Some(Tok::Ch(c)) if *c < 128 && !self.o.nocase => Some(*c as u8), _ => None };
        let ok = |i: usize| boundary(i) && first.map_or(true, |f| s.get(i) == Some(&f)) && self.matches(&s[i..]);
        if long { (0..=s.len()).find(|&i| ok(i)) } else { (0..=s.len()).rev().find(|&i| ok(i)) }
    }
}

/// True if a pattern string has active glob characters.
pub fn has_glob(p: &[u8], ext: bool) -> bool {
    let mut i = 0;
    while i < p.len() {
        match p[i] {
            b'\\' => i += 1,
            b'*' | b'?' => return true,
            b'[' => { if sys::find_byte(&p[i + 1..], b']').map_or(false, |n| !p[i + 1..i + 1 + n].contains(&b'/')) { return true; } }
            b'@' | b'+' | b'!' if ext && p.get(i + 1) == Some(&b'(') => return true,
            _ => {}
        }
        i += 1;
    }
    false
}
pub fn unescape(p: &[u8]) -> B {
    let mut o = B::with_capacity(p.len());
    let mut i = 0;
    while i < p.len() { if p[i] == b'\\' && i + 1 < p.len() { i += 1; } o.push(p[i]); i += 1; }
    o
}

#[derive(Clone, Copy)]
pub struct GO { pub po: PO, pub dot: bool, pub star2: bool, pub dots: bool }
enum Comp { Lit(B), Pat(Pat, bool), Deep }

pub fn glob(p: &[u8], o: GO) -> Vec<B> {
    let mut comps = Vec::new();
    let (mut s, mut i, mut d) = (0, 0, 0);
    let mut push = |c: &[u8]| {
        comps.push(if o.star2 && c == b"**" { Comp::Deep } else if has_glob(c, o.po.ext) {
            let p = Pat::new(c, o.po);
            let dot = lead_dot(&p.toks);
            Comp::Pat(p, dot)
        } else { Comp::Lit(unescape(c)) });
    };
    while i < p.len() {
        match p[i] {
            b'\\' if p.get(i + 1) != Some(&b'/') => i += 1,
            b'(' if o.po.ext => d += 1,
            b')' if o.po.ext && d > 0 => d -= 1,
            // An escaped slash separates components too.
            b'\\' => { push(&p[s..i]); i += 1; s = i + 1; }
            b'/' if d == 0 => { push(&p[s..i]); s = i + 1; }
            _ => {}
        }
        i += 1;
    }
    push(&p[s.min(p.len())..]);
    let mut out = Vec::new();
    walk(B::new(), &comps, &mut out, o);
    // Only a lone trailing ** reports its starting directory with a slash.
    if o.star2 && comps.len() > 1 && matches!(comps.last(), Some(Comp::Deep)) && comps[..comps.len() - 1].iter().any(|c| matches!(c, Comp::Deep)) { for x in &mut out { if x.len() > 1 && x.last() == Some(&b'/') { x.pop(); } } }
    out
}
fn list_dir(dir: &[u8], dots: bool, mut f: impl FnMut(&[u8], u8)) {
    unsafe {
        let d = sys::opendir(sys::cstr(if dir.is_empty() { b"." } else { dir }).as_ptr());
        if d.is_null() { return; }
        loop {
            let e = sys::readdir(d);
            if e.is_null() { break; }
            let p = core::ptr::addr_of!((*e).name) as *const u8;
            let n = core::slice::from_raw_parts(p, sys::strlen(p));
            if dots || n != b"." && n != b".." { f(n, (*e).typ); }
        }
        sys::closedir(d);
    }
}
fn walk(pre: B, comps: &[Comp], out: &mut Vec<B>, o: GO) {
    let last = comps.len() == 1;
    match &comps[0] {
        Comp::Lit(l) => {
            let mut p = pre;
            p.extend_from_slice(l);
            if !last { p.push(b'/'); return walk(p, &comps[1..], out, o); }
            if sys::do_stat(&p, false).is_some() { out.push(p); }
        }
        Comp::Pat(pat, dot) => {
            let mut hits = Vec::new();
            list_dir(&pre, o.dots, |n, t| {
                if n[0] == b'.' && !dot && (!o.dot || n == b"." || n == b"..") { return; }
                if !pat.matches(n) { return; }
                let mut p = pre.clone();
                p.extend_from_slice(n);
                if last { out.push(p); } else if t == 4 || (t == 10 || t == 0) && sys::is_dir(&p) { p.push(b'/'); hits.push(p); }
            });
            for h in hits { walk(h, &comps[1..], out, o); }
        }
        Comp::Deep => {
            let mut rest = &comps[1..];
            while let Some(Comp::Deep) = rest.first() { rest = &rest[1..]; }
            if rest.is_empty() { if !pre.is_empty() && sys::is_dir(&pre) { out.push(pre.clone()); } } else { walk(pre.clone(), rest, out, o); }
            // A leading ** doesn't look inside links to directories; `dir/**` looks one level in.
            let links = !pre.is_empty() || matches!(rest, [Comp::Lit(l)] if l.is_empty());
            deep(&pre, rest, links, out, o);
        }
    }
}
fn deep(pre: &[u8], rest: &[Comp], links: bool, out: &mut Vec<B>, o: GO) {
    let mut dirs = Vec::new();
    list_dir(pre, false, |n, t| {
        if n[0] == b'.' && !o.dot { return; }
        let p = [pre, n].concat();
        let dir = t == 4 || t == 0 && sys::do_stat(&p, false).map_or(false, |s| s.mode & sys::S_IFMT == sys::S_IFDIR);
        if rest.is_empty() { out.push(p.clone()); }
        if dir { dirs.push(p); }
        else if links && !rest.is_empty() && t == 10 && sys::is_dir(&p) { let mut p = p; p.push(b'/'); walk(p, rest, out, o); }
    });
    for mut d in dirs {
        d.push(b'/');
        if !rest.is_empty() { walk(d.clone(), rest, out, o); }
        deep(&d, rest, links, out, o);
    }
}
