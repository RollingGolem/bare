// The Perl flavour of the pattern parser: what PCRE accepts, without recursion, conditionals, callouts and verbs. And
// ripgrep's: what Rust's regex crate accepts, with everything here that has no other meaning there.
use crate::prelude::*;
use crate::locale::{self as loc, decode};
use crate::regex::{El, Mat, Node, Parser, Sub, Syn, A, INF, R};
use crate::unicode::{invert as others, property};

/// (?i), (?s), (?m), (?x), and for Rust (?U) and (?-u): lazy unless told otherwise, and only ASCII. Each group restores what it changed.
#[derive(Clone, Copy, Default)]
struct Flags { i: bool, m: bool, s: bool, x: bool, lazy: bool, ascii: bool }
fn one(c: u32) -> El { El::R(c, c) }
pub(crate) fn fold(c: u32) -> u32 {
    match c { 0x130 | 0x131 => c, _ => loc::upper(loc::lower(c)) }
}
/// The set a letter after a backslash stands for, and whether it's negated.
fn escape(c: u8) -> Option<(Vec<El>, bool)> {
    let cl = |n| El::Class(loc::class(n).unwrap());
    let v = match c.to_ascii_lowercase() { b'd' => vec![cl(b"digit")], b'w' => vec![cl(b"alnum"), one(95)], b's' => vec![cl(b"space"), one(0x85), one(0xA0)], b'h' => vec![cl(b"blank"), one(0xA0)], b'v' => vec![El::R(10, 13), one(0x85), El::R(0x2028, 0x2029)], _ => return None };
    Some((v, c.is_ascii_uppercase()))
}
/// Everything the elements leave out.
fn invert(els: &[El]) -> Option<Vec<El>> {
    let mut v = vec![];
    for e in els { match e { El::R(a, b) => v.push((*a, *b)), El::Class(k) if *k == loc::class(b"digit").unwrap() => v.push((48, 57)), _ => return None } }
    v.sort_unstable();
    let (mut at, mut o) = (0, vec![]);
    for (a, b) in v { if a > at { o.push(El::R(at, a - 1)); } at = at.max(b + 1); }
    o.push(El::R(at, 0x10FFFF));
    Some(o)
}
/// The shortest and longest lookbehind in characters.
type Width = R<(u32, u32)>;
const UNBOUNDED: &str = "length of lookbehind assertion is not limited";
const NO_GROUP: &str = "reference to non-existent subpattern";
fn width(n: &Node, group: &mut dyn FnMut(u32) -> Width) -> Width {
    Ok(match n {
        Node::Mat(_) => (1, 1),
        Node::Cat(v) => {
            let (mut a, mut b) = (0u32, 0u32);
            for n in v { let (x, y) = width(n, group)?; a = a.saturating_add(x); b = b.saturating_add(y); }
            (a, b)
        }
        Node::Alt(v) => {
            let (mut a, mut b) = (INF, 0);
            for n in v { let (x, y) = width(n, group)?; a = a.min(x); b = b.max(y); }
            (a, b)
        }
        Node::Group(k, _) | Node::Back(k, _) => group(*k)?,
        Node::Sub(Sub::Atomic, a) => width(a, group)?,
        Node::Sub(Sub::Behind(..), a) => { width(a, group)?; (0, 0) }
        Node::Rep(a, lo, hi, _) => {
            let (x, y) = width(a, group)?;
            if *hi == INF && !matches!(**a, Node::Sub(Sub::Ahead(_), _)) { return Err(UNBOUNDED); }
            (x.saturating_mul(*lo), y.saturating_mul(*hi))
        }
        _ => (0, 0),
    })
}
/// References can point forward. Resolve each group once, leaving cycles unbounded.
fn lookbehinds(n: &mut Node, count: usize) -> R<()> {
    fn collect<'a>(n: &'a Node, bodies: &mut [Option<&'a Node>]) {
        match n {
            Node::Cat(v) | Node::Alt(v) => for a in v { collect(a, bodies); },
            Node::Group(k, a) => { bodies[*k as usize] = Some(a); collect(a, bodies); }
            Node::Sub(_, a) | Node::Rep(a, ..) => collect(a, bodies),
            _ => {}
        }
    }
    fn size(k: usize, bodies: &mut [Option<&Node>], sizes: &mut [Width], depth: usize) -> Width {
        if k >= sizes.len() { return Err(NO_GROUP); }
        if depth > 200 { return Err(UNBOUNDED); }
        if let Some(a) = bodies[k].take() { sizes[k] = width(a, &mut |j| size(j as usize, bodies, sizes, depth + 1)); }
        sizes[k]
    }
    fn check(n: &mut Node, sizes: &mut [Width]) -> R<()> {
        match n {
            Node::Cat(v) | Node::Alt(v) => for a in v { check(a, sizes)?; },
            Node::Sub(Sub::Behind(_, lo, hi), a) => {
                let branches = match &**a { Node::Alt(v) => &v[..], n => core::slice::from_ref(n) };
                let mut variable = false;
                *lo = INF;
                for b in branches {
                    let (x, y) = width(b, &mut |k| sizes.get(k as usize).copied().unwrap_or(Err(NO_GROUP)))?;
                    if y > 65535 { return Err("lookbehind assertion is too long"); }
                    variable |= x != y;
                    *lo = (*lo).min(x); *hi = (*hi).max(y);
                }
                if variable && *hi > 255 { return Err("branch too long in variable-length lookbehind assertion"); }
                check(a, sizes)?;
            }
            Node::Group(k, a) => {
                let w = core::mem::replace(&mut sizes[*k as usize], Err(UNBOUNDED));
                check(a, sizes)?;
                sizes[*k as usize] = w;
            }
            Node::Sub(_, a) | Node::Rep(a, ..) => check(a, sizes)?,
            _ => {}
        }
        Ok(())
    }
    let mut sizes = vec![Err(UNBOUNDED); count + 1];
    if count > 0 {
        let mut bodies = vec![None; sizes.len()];
        collect(n, &mut bodies);
        for k in 1..=count { let _ = size(k, &mut bodies, &mut sizes, 0); }
    }
    check(n, &mut sizes)
}
impl<'a> Parser<'a> {
    pub(crate) fn perl(&mut self) -> R<Node> {
        let mut n = self.p_alt(&mut Flags { i: self.icase, ascii: self.syn == Syn::Rust && !self.o.utf8, ..Default::default() })?;
        if self.i < self.s.len() { return Err(if self.syn == Syn::Rust { "unopened group" } else { "unmatched closing parenthesis" }); }
        if self.behind { lookbehinds(&mut n, self.ngroup as usize)?; }
        if self.far > self.ngroup { return Err(NO_GROUP); }
        Ok(n)
    }
    fn p_alt(&mut self, f: &mut Flags) -> R<Node> {
        let mut v = vec![];
        loop {
            let mut c = vec![];
            while let Some(b) = self.peek() {
                if b == b'|' || b == b')' { break; }
                if f.x && b.is_ascii_whitespace() { self.i += 1; continue; }
                if f.x && b == b'#' { while self.peek().map_or(false, |c| c != b'\n') { self.i += 1; } continue; }
                if self.at(b"\\Q") {
                    self.i += 2;
                    while self.i < self.s.len() && !self.at(b"\\E") { let (c0, n) = decode(self.s, self.i, self.o.utf8); self.i += n; let n = self.lit(c0, f); c.push(n); }
                    self.i = (self.i + 2).min(self.s.len());
                    continue;
                }
                if self.at(b"\\E") { self.i += 2; continue; }
                if let Some(a) = self.p_atom(f)? {
                    let a = if b == b'(' && matches!(a, Node::At(_) | Node::Keep | Node::Alt(_)) { Node::Cat(vec![a]) } else { a };
                    c.push(self.p_reps(a, f.lazy)?);
                }
            }
            v.push(if c.len() == 1 { c.pop().unwrap() } else { Node::Cat(c) });
            if self.peek() != Some(b'|') { break; }
            self.i += 1;
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Node::Alt(v) })
    }
    fn p_reps(&mut self, mut a: Node, lazy: bool) -> R<Node> {
        let mut again = false;
        while let Some((lo, hi, e)) = self.repeat(true)? {
            let rust = self.syn == Syn::Rust;
            if !rust && (matches!(a, Node::At(_) | Node::Keep) || again) { return Err("quantifier does not follow a repeatable item"); }
            self.i = e;
            again = true;
            let how = self.peek();
            let how = how.filter(|c| *c == b'?' || *c == b'+' && !rust);
            if how.is_some() { self.i += 1; }
            a = Node::Rep(Box::new(a), lo, hi, (how == Some(b'?')) != lazy);
            if how == Some(b'+') { a = Node::Sub(Sub::Atomic, Box::new(a)); }
        }
        Ok(a)
    }
    /// A character, in every case it has if case is ignored.
    fn lit(&mut self, c: u32, f: &Flags) -> Node {
        let v = if f.i && self.o.utf8 { let mut v = loc::folds(c); v.retain(|&x| fold(x) == fold(c)); v } else if f.i && c < 128 { vec![c, loc::upper(c), loc::lower(c)] } else { vec![c] };
        if v.iter().all(|x| *x == c) { return self.mat(Mat::Ch(c)); }
        self.set(false, v.into_iter().map(one).collect())
    }
    /// The set of a class like \w in Rust's syntax.
    fn class(&mut self, c: u8, f: &Flags) -> Option<Vec<(u32, u32)>> {
        let s = match (c.to_ascii_lowercase(), f.ascii) { (b'd', true) => vec![(48, 57)], (b'w', true) => vec![(48, 57), (65, 90), (95, 95), (97, 122)], (b's', true) => vec![(9, 13), (32, 32)], (b'd', _) => property(b"nd")?, (b'w', _) => property(b"word")?, (b's', _) => property(b"whitespace")?, _ => return None };
        Some(if c.is_ascii_uppercase() { others(&s) } else { s })
    }
    fn ranges(&mut self, s: Vec<(u32, u32)>) -> Node { self.set(false, s.into_iter().map(|r| El::R(r.0, r.1)).collect()) }
    /// What's in brackets in Rust's syntax: sets in sets, and `&&`, `--` and `~~` between them.
    fn r_bracket(&mut self, f: &Flags) -> R<Vec<(u32, u32)>> {
        const END: &str = "unclosed character class";
        self.depth += 1;
        if self.depth > 200 { return Err("exceeded the maximum number of nested parentheses/brackets"); }
        let neg = self.at(b"^");
        if neg { self.i += 1; }
        let first = self.i;
        let mut left: Option<(Vec<(u32, u32)>, u8)> = None;
        let mut s: Vec<(u32, u32)> = vec![];
        let join = |l: Option<(Vec<(u32, u32)>, u8)>, r: Vec<(u32, u32)>| match l {
            None => r,
            Some((l, op)) => { let both = |a: &[(u32, u32)], b: &[(u32, u32)]| { let mut v = others(a); v.extend(others(b)); others(&v) }; match op { b'&' => both(&l, &r), b'-' => both(&l, &others(&r)), _ => { let mut v = both(&l, &others(&r)); v.extend(both(&r, &others(&l))); v } } }
        };
        loop {
            let Some(c) = self.peek() else { return Err(END) };
            if c == b']' && self.i > first { self.i += 1; break; }
            if f.x && c.is_ascii_whitespace() { self.i += 1; continue; }
            if matches!(c, b'&' | b'-' | b'~') && self.at(&[c, c]) && self.i > first {
                self.i += 2;
                if f.i { loc::fold_set(&mut s); }
                left = Some((join(left.take(), core::mem::take(&mut s)), c));
                continue;
            }
            if self.at(b"[:") {
                if let Some(n) = crate::rt::memmem(&self.s[self.i..], b":]") {
                    let (name, not) = match &self.s[self.i + 2..self.i + n] { [b'^', r @ ..] => (r, true), r => (r, false) };
                    let v: Option<Vec<(u32, u32)>> = Some(match name { b"alnum" => vec![(48, 57), (65, 90), (97, 122)], b"alpha" => vec![(65, 90), (97, 122)], b"ascii" => vec![(0, 127)], b"blank" => vec![(9, 9), (32, 32)], b"cntrl" => vec![(0, 31), (127, 127)], b"digit" => vec![(48, 57)], b"graph" => vec![(33, 126)], b"lower" => vec![(97, 122)], b"print" => vec![(32, 126)], b"punct" => vec![(33, 47), (58, 64), (91, 96), (123, 126)], b"space" => vec![(9, 13), (32, 32)], b"upper" => vec![(65, 90)], b"word" => vec![(48, 57), (65, 90), (95, 95), (97, 122)], b"xdigit" => vec![(48, 57), (65, 70), (97, 102)], _ => vec![] }).filter(|v| !v.is_empty());
                    if let Some(v) = v { self.i += n + 2; s.extend(if not { others(&v) } else { v }); continue; }
                }
            }
            if c == b'[' { self.i += 1; s.extend(self.r_bracket(f)?); continue; }
            let one_char = |me: &mut Self| -> R<Result<u32, Vec<(u32, u32)>>> {
                let (c, n) = decode(me.s, me.i, me.o.utf8);
                me.i += n;
                if c != b'\\' as u32 { return Ok(Ok(c)); }
                let Some(c) = me.peek() else { return Err(END) };
                me.i += 1;
                if let Some(v) = me.class(c, f) { return Ok(Err(v)); }
                if matches!(c, b'p' | b'P') { let (v, neg) = me.property(c == b'P')?; return Ok(Err(if neg { others(&v) } else { v })); }
                me.p_char(c).map(Ok)
            };
            match one_char(self)? {
                Err(v) => s.extend(v),
                Ok(a) => {
                    let mut b = a;
                    if self.at(b"-") && !self.at(b"-]") && !self.at(b"--") {
                        self.i += 1;
                        match one_char(self)? { Ok(x) => b = x, Err(_) => return Err("invalid character class range, the start must be <= the end") }
                        if b < a { return Err("invalid character class range, the start must be <= the end"); }
                    }
                    s.push((a, b));
                }
            }
        }
        if f.i { loc::fold_set(&mut s); }
        let s = join(left, s);
        self.depth -= 1;
        Ok(if neg { others(&s) } else { s })
    }
    fn body(&mut self, f: &Flags) -> R<Node> {
        self.depth += 1;
        if self.depth > 200 { return Err("parentheses are too deeply nested"); }
        let n = self.p_alt(&mut f.clone())?;
        if self.peek() != Some(b')') { return Err(if self.syn == Syn::Rust { "unclosed group" } else { "missing closing parenthesis" }); }
        self.i += 1;
        self.depth -= 1;
        Ok(n)
    }
    fn look(&mut self, f: &Flags, behind: bool, neg: bool) -> R<Node> {
        let n = self.body(f)?;
        if !behind { return Ok(Node::Sub(Sub::Ahead(neg), Box::new(n))); }
        self.behind = true;
        Ok(Node::Sub(Sub::Behind(neg, 0, 0), Box::new(n)))
    }
    fn p_atom(&mut self, f: &mut Flags) -> R<Option<Node>> {
        let c = self.s[self.i];
        self.i += 1;
        Ok(Some(match c {
            b'^' => Node::At(A::Bol),
            b'$' => Node::At(A::Eol),
            b'.' if f.ascii && self.o.utf8 && !f.s => self.mat(Mat::Raw),
            b'.' if !f.s => self.set(true, vec![one(10)]),
            b'.' => self.mat(Mat::Any),
            b'[' if self.syn == Syn::Rust => { let v = self.r_bracket(f)?; self.ranges(v) }
            b'[' => self.p_bracket(f)?,
            b'*' | b'+' | b'?' => return Err(if self.syn == Syn::Rust { "repetition operator missing expression" } else { "quantifier does not follow a repeatable item" }),
            b'(' if self.at(b"?") => {
                self.i += 1;
                let mut take = |t: &[u8]| { let y = self.at(t); if y { self.i += t.len(); } y };
                if take(b"#") { while self.peek().map_or(false, |c| c != b')') { self.i += 1; } self.i += 1; return Ok(None); }
                if take(b":") { return self.body(f).map(Some); }
                if take(b">") { let n = self.body(f)?; return Ok(Some(Node::Sub(Sub::Atomic, Box::new(n)))); }
                if take(b"=") { return self.look(f, false, false).map(Some); }
                if take(b"!") { return self.look(f, false, true).map(Some); }
                if take(b"<=") { return self.look(f, true, false).map(Some); }
                if take(b"<!") { return self.look(f, true, true).map(Some); }
                if take(b"P<") || take(b"<") || take(b"'") {
                    let name = self.name()?;
                    let n = self.ngroup + 1;
                    self.names.push((name, n));
                    return self.capture(f).map(Some);
                }
                if take(b"P=") { let n = self.name()?; return self.named(n, f.i).map(Some); }
                let (mut on, old) = (true, *f);
                loop {
                    let Some(c) = self.peek() else { return Err("missing closing parenthesis") };
                    self.i += 1;
                    match c { b'^' => *f = Flags::default(), b'-' => on = false, b'i' => f.i = on, b'm' => f.m = on, b'x' => f.x = on, b's' => f.s = on, b'n' => {} b'U' => f.lazy = on, b'u' => f.ascii = !on, b'R' => {} b')' => return Ok(None), b':' => { let n = self.body(f); *f = old; return n.map(Some); } _ => return Err(if self.syn == Syn::Rust { "unrecognized flag" } else { "unrecognized character after (? or (?-" }) }
                }
            }
            b'(' if self.at(b"*") => return Err(match self.s.get(self.i + 1) {
                None | Some(b')') => "quantifier does not follow a repeatable item",
                Some(b'a'..=b'z') => "(*alpha_assertion) not recognized",
                _ => "(*VERB) not recognized or malformed",
            }),
            b'(' => self.capture(f)?,
            b'\\' => return self.p_escape(f).map(Some),
            // Without Unicode a character is still one thing, though several bytes.
            128.. if self.syn == Syn::Rust && !self.o.utf8 => { self.i -= 1; let n = decode(self.s, self.i, true).1; self.i += n; let b = &self.s[self.i - n..self.i]; Node::Cat(b.iter().map(|b| self.mat(Mat::Ch(*b as u32))).collect()) }
            _ => { self.i -= 1; let (c, n) = decode(self.s, self.i, self.o.utf8); self.i += n; self.lit(c, f) }
        }))
    }
    fn capture(&mut self, f: &Flags) -> R<Node> { self.ngroup += 1; let n = self.ngroup; Ok(Node::Group(n, Box::new(self.body(f)?))) }
    /// Up to the closing `>`, `}`, `'` or `)`.
    fn name(&mut self) -> R<&'a [u8]> {
        let st = self.i;
        while let Some(c) = self.peek() { self.i += 1; if matches!(c, b'>' | b'}' | b'\'' | b')') { return Ok(&self.s[st..self.i - 1]); } }
        Err("syntax error in subpattern name (missing terminator?)")
    }
    fn named(&mut self, n: &[u8], fold: bool) -> R<Node> { self.names.iter().find(|x| x.0 == n).map(|x| Node::Back(x.1, fold)).ok_or(NO_GROUP) }
    fn p_escape(&mut self, f: &Flags) -> R<Node> {
        let Some(c) = self.peek() else { return Err("\\ at end of pattern") };
        self.i += 1;
        if self.syn == Syn::Rust {
            if let Some(v) = self.class(c, f) { return Ok(self.ranges(v)); }
            let half = [(&b"{start}"[..], A::Ws), (b"{end}", A::We), (b"{start-half}", A::Wl), (b"{end-half}", A::Wr)];
            match c { b'<' => return Ok(Node::At(A::Ws)), b'>' => return Ok(Node::At(A::We)), b'v' => return Ok(self.lit(11, f)), b'A' => return Ok(Node::At(A::Start)), b'z' => return Ok(Node::At(A::End)), b'b' => if let Some(h) = half.iter().find(|h| self.at(h.0)) { self.i += h.0.len(); return Ok(Node::At(h.1)); }, _ => {} }
        }
        if let Some((e, neg)) = escape(c) { return Ok(self.set(neg, e)); }
        Ok(match c {
            b'b' => Node::At(A::Wb), b'B' => Node::At(A::Nwb), b'A' | b'G' => Node::At(A::Start), b'z' | b'Z' => Node::At(A::End), b'K' => Node::Keep,
            b'N' => self.set(true, vec![one(10)]),
            b'X' => self.mat(Mat::Any),
            b'R' => { let (e, _) = escape(b'v').unwrap(); let (r, n, v) = (self.mat(Mat::Ch(13)), self.mat(Mat::Ch(10)), self.set(false, e)); Node::Alt(vec![Node::Cat(vec![r, n]), v]) }
            b'p' | b'P' => { let (mut v, neg) = self.property(c == b'P')?; if f.i { loc::fold_set(&mut v); } self.ranges(if neg { others(&v) } else { v }) }
            b'k' => { self.i += 1; let n = self.name()?; self.named(n, f.i)? }
            b'g' => {
                let n = if self.peek() == Some(b'{') { self.i += 1; self.name()? } else { let st = self.i; while matches!(self.peek(), Some(b'0'..=b'9' | b'-')) { self.i += 1; } &self.s[st..self.i] };
                match core::str::from_utf8(n).unwrap_or("").parse::<i32>() { Ok(n) => self.back(if n < 0 { self.ngroup as i32 + 1 + n } else { n }, f.i)?, _ => self.named(n, f.i)? }
            }
            b'1'..=b'9' => {
                let st = self.i - 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) { self.i += 1; }
                let n = core::str::from_utf8(&self.s[st..self.i]).unwrap().parse().unwrap_or(i32::MAX);
                // From 10 up it's octal, unless there are that many groups.
                if n > 9 && n as usize > (0..self.s.len()).filter(|&k| self.s[k] == b'(' && self.s.get(k + 1) != Some(&b'?') && (k == 0 || self.s[k - 1] != b'\\')).count() { self.i = st; let c = self.digits(3, 8); return Ok(self.lit(c, f)); }
                self.back(n, f.i)?
            }
            _ => { let c = self.p_char(c)?; self.lit(c, f) }
        })
    }
    fn back(&mut self, n: i32, fold: bool) -> R<Node> { if n < 1 { return Err(NO_GROUP); } self.far = self.far.max(n as u32); Ok(Node::Back(n as u32, fold)) }
    fn digits(&mut self, max: usize, radix: u32) -> u32 {
        let (st, mut n) = (self.i, 0u32);
        while let Some(d) = self.peek().filter(|_| self.i - st < max).and_then(|c| (c as char).to_digit(radix)) { n = n.saturating_mul(radix).saturating_add(d); self.i += 1; }
        n
    }
    /// The character an escape names, the letter already being read.
    fn p_char(&mut self, c: u8) -> R<u32> {
        Ok(match c {
            b'a' => 7, b'e' => 27, b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9,
            b'0' => self.digits(2, 8),
            b'u' | b'U' if self.syn == Syn::Rust && !self.at(b"{") => self.digits(if c == b'u' { 4 } else { 8 }, 16),
            b'x' | b'u' | b'U' if self.at(b"{") && (c == b'x' || self.syn == Syn::Rust) => { self.i += 1; let n = self.digits(99, 16); if self.peek() != Some(b'}') || n > 0x10FFFF { return Err("character code point value in \\x{} or \\o{} is too large"); } self.i += 1; n }
            b'x' => self.digits(2, 16),
            b'c' => { let Some(c) = self.peek() else { return Err("\\c at end of pattern") }; self.i += 1; c.to_ascii_uppercase() as u32 ^ 64 }
            c if c.is_ascii_alphanumeric() => return Err(if self.syn == Syn::Rust { "unrecognized escape sequence" } else {"unrecognized character follows \\" }),
            _ => { self.i -= 1; let (c, n) = decode(self.s, self.i, self.o.utf8); self.i += n; c }
        })
    }
    /// \p{...}, and whether it's negated.
    fn property(&mut self, neg: bool) -> R<(Vec<(u32, u32)>, bool)> {
        let n = if self.peek() == Some(b'{') { self.i += 1; self.name()? } else { self.i += 1; self.s.get(self.i - 1..self.i).unwrap_or(b"") };
        let (n, not) = match n { [b'^', r @ ..] => (r, true), n => (n, false) };
        let s = match n { b"Xan" => { let mut v = property(b"l").unwrap(); v.extend(property(b"n").unwrap()); v } b"Xsp" | b"Xps" => property(b"whitespace").unwrap(), _ => property(n).ok_or(if self.syn == Syn::Rust { "Unicode property not found" } else { "unknown property after \\P or \\p" })? };
        Ok((s, neg != not))
    }
    fn p_bracket(&mut self, f: &Flags) -> R<Node> {
        const END: &str = "missing terminating ] for character class";
        let neg = self.at(b"^");
        if neg { self.i += 1; }
        let first = self.i;
        let mut els = vec![];
        loop {
            let Some(c) = self.peek() else { return Err(END) };
            if c == b']' && self.i > first { self.i += 1; break; }
            if self.at(b"[:") {
                if let Some(n) = crate::rt::memmem(&self.s[self.i..], b":]") {
                    let (name, not) = match &self.s[self.i + 2..self.i + n] { [b'^', r @ ..] => (r, true), r => (r, false) };
                    self.i += n + 2;
                    let mut e = if name == b"word" { escape(b'w').unwrap().0 } else if name == b"ascii" { vec![El::R(0, 127)] } else { vec![El::Class(loc::class(name).ok_or("unknown POSIX class name")?)] };
                    if not { e = invert(&e).ok_or("negated POSIX class is not supported here")?; }
                    if f.i && !self.o.utf8 && matches!(name, b"upper" | b"lower") { e = vec![El::Class(loc::ALPHA)]; }
                    els.extend(e);
                    continue;
                }
            }
            let one_char = |me: &mut Self| -> R<Result<u32, (Vec<El>, bool)>> {
                let (c, n) = decode(me.s, me.i, me.o.utf8);
                me.i += n;
                if c != b'\\' as u32 { return Ok(Ok(c)); }
                let Some(c) = me.peek() else { return Err(END) };
                me.i += 1;
                if let Some(e) = escape(c) { return Ok(Err(e)); }
                if matches!(c, b'p' | b'P') { return me.property(c == b'P').map(|(mut v, neg)| { if f.i { loc::fold_set(&mut v); } Err((v.iter().map(|r| El::R(r.0, r.1)).collect(), neg)) }); }
                if c == b'b' { return Ok(Ok(8)); }
                if matches!(c, b'1'..=b'7') { me.i -= 1; return me.p_char(b'0').map(Ok); }
                me.p_char(c).map(Ok)
            };
            match one_char(self)? {
                Err((e, not)) => if !not { els.extend(e) } else if self.at(b"]") && self.i - first == 2 { self.i += 1; return Ok(self.set(!neg, e)); } else { els.extend(invert(&e).ok_or("negated class is not supported inside [ ]")?) },
                Ok(a) => {
                    let mut b = a;
                    if self.at(b"-") && !self.at(b"-]") {
                        let keep = self.i;
                        self.i += 1;
                        match one_char(self)? { Ok(x) => b = x, Err(_) => { self.i = keep + 1; els.push(one(45)); } }
                        if b < a { return Err("range out of order in character class"); }
                    }
                    els.push(El::R(a, b));
                    if f.i {
                        let (la, lb) = (a.max(65), b.min(90)); if la <= lb { els.push(El::R(la + 32, lb + 32)); }
                        let (ua, ub) = (a.max(97), b.min(122)); if ua <= ub { els.push(El::R(ua - 32, ub - 32)); }
                        if self.o.utf8 {
                            for (x, y) in [(75, 0x212A), (83, 0x17F)] {
                                if (a..=b).contains(&x) || (a..=b).contains(&(x + 32)) { els.push(one(y)); }
                            }
                            if b >= 128 {
                                let mut v = vec![(a.max(128), b)];
                                loc::fold_set(&mut v);
                                for &(x, y) in &v[1..] { if !matches!(x, 73 | 105 | 0x130 | 0x131) { els.push(El::R(x, y)); } }
                            }
                        }
                    }
                }
            }
        }
        Ok(self.set(neg, els))
    }
}
