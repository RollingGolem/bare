// The Perl flavour of the pattern parser: what PCRE accepts, without recursion, conditionals, callouts and verbs.
use crate::prelude::*;
use crate::locale::{self as loc, decode};
use crate::regex::{El, Mat, Node, Parser, Sub, A, INF, R};

/// (?i), (?s), (?m), (?x); each group restores what it changed.
#[derive(Clone, Copy)]
struct Flags { i: bool, m: bool, s: bool, x: bool }
fn one(c: u32) -> El { El::R(c, c) }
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
/// The fewest and most characters a part matches, if there is a limit.
fn width(n: &Node) -> Option<(u32, u32)> {
    Some(match n {
        Node::Mat(_) => (1, 1),
        Node::Cat(v) => { let mut t = (0, 0); for n in v { let w = width(n)?; t = (t.0 + w.0, t.1 + w.1); } t }
        Node::Alt(v) => { let mut t = width(&v[0])?; for n in v { let w = width(n)?; t = (t.0.min(w.0), t.1.max(w.1)); } t }
        Node::Group(_, a) | Node::Sub(Sub::Atomic, a) => width(a)?,
        Node::Rep(a, lo, hi, _) if *hi != INF => { let w = width(a)?; (w.0 * lo, w.1.saturating_mul(*hi)) }
        Node::Rep(..) | Node::Back(_) => return None,
        _ => (0, 0),
    })
}
impl<'a> Parser<'a> {
    pub(crate) fn perl(&mut self) -> R<Node> {
        let n = self.p_alt(&mut Flags { i: self.icase, m: false, s: false, x: false })?;
        if self.i < self.s.len() { return Err("unmatched closing parenthesis"); }
        if self.far > self.ngroup { return Err("reference to non-existent subpattern"); }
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
                if let Some(a) = self.p_atom(f)? { let a = self.p_reps(a)?; c.push(a); }
            }
            v.push(if c.len() == 1 { c.pop().unwrap() } else { Node::Cat(c) });
            if self.peek() != Some(b'|') { break; }
            self.i += 1;
        }
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Node::Alt(v) })
    }
    fn p_reps(&mut self, mut a: Node) -> R<Node> {
        let mut again = false;
        while let Some((lo, hi, e)) = self.repeat()? {
            if matches!(a, Node::At(_) | Node::Keep) || again { return Err("quantifier does not follow a repeatable item"); }
            self.i = e;
            again = true;
            let how = self.peek();
            if matches!(how, Some(b'?' | b'+')) { self.i += 1; }
            a = Node::Rep(Box::new(a), lo, hi, how == Some(b'?'));
            if how == Some(b'+') { a = Node::Sub(Sub::Atomic, Box::new(a)); }
        }
        Ok(a)
    }
    /// A character, in every case it has if case is ignored.
    fn lit(&mut self, c: u32, f: &Flags) -> Node {
        let (u, l) = if f.i && (c < 128 || self.o.utf8) { (loc::upper(c), loc::lower(c)) } else { (c, c) };
        if u == l { return self.mat(Mat::Ch(c)); }
        let mut e = vec![one(c), one(u), one(l)];
        if self.o.utf8 { match u { 0x4B => e.push(one(0x212A)), 0x53 => e.push(one(0x17F)), _ => {} } }
        self.set(false, e)
    }
    fn body(&mut self, f: &Flags) -> R<Node> {
        self.depth += 1;
        if self.depth > 200 { return Err("parentheses are too deeply nested"); }
        let n = self.p_alt(&mut f.clone())?;
        if self.peek() != Some(b')') { return Err("missing closing parenthesis"); }
        self.i += 1;
        self.depth -= 1;
        Ok(n)
    }
    fn look(&mut self, f: &Flags, behind: bool, neg: bool) -> R<Node> {
        let n = self.body(f)?;
        if !behind { return Ok(Node::Sub(Sub::Ahead(neg), Box::new(n))); }
        let (lo, hi) = width(&n).ok_or("length of lookbehind assertion is not limited")?;
        if hi > 255 { return Err("branch too long in variable-length lookbehind assertion"); }
        Ok(Node::Sub(Sub::Behind(neg, lo, hi), Box::new(n)))
    }
    fn p_atom(&mut self, f: &mut Flags) -> R<Option<Node>> {
        let c = self.s[self.i];
        self.i += 1;
        Ok(Some(match c {
            b'^' => Node::At(A::Bol),
            b'$' => Node::At(A::Eol),
            b'.' if !f.s => self.set(true, vec![one(10)]),
            b'.' => self.mat(Mat::Any),
            b'[' => self.p_bracket(f)?,
            b'*' | b'+' | b'?' => return Err("quantifier does not follow a repeatable item"),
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
                if take(b"P=") { let n = self.name()?; return self.named(n).map(Some); }
                let (mut on, old) = (true, *f);
                loop {
                    let Some(c) = self.peek() else { return Err("missing closing parenthesis") };
                    self.i += 1;
                    match c { b'^' => *f = Flags { i: false, m: false, s: false, x: false }, b'-' => on = false, b'i' => f.i = on, b'm' => f.m = on, b'x' => f.x = on, b's' => f.s = on, b'n' => {} b')' => return Ok(None), b':' => { let n = self.body(f); *f = old; return n.map(Some); } _ => return Err("unrecognized character after (? or (?-") }
                }
            }
            b'(' if self.at(b"*") => return Err("(*VERB) not recognized or malformed"),
            b'(' => self.capture(f)?,
            b'\\' => return self.p_escape(f).map(Some),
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
    fn named(&mut self, n: &[u8]) -> R<Node> { self.names.iter().find(|x| x.0 == n).map(|x| Node::Back(x.1)).ok_or("reference to non-existent subpattern") }
    fn p_escape(&mut self, f: &Flags) -> R<Node> {
        let Some(c) = self.peek() else { return Err("\\ at end of pattern") };
        if let Some((e, neg)) = escape(c) { self.i += 1; return Ok(self.set(neg, e)); }
        self.i += 1;
        Ok(match c {
            b'b' => Node::At(A::Wb), b'B' => Node::At(A::Nwb), b'A' | b'G' => Node::At(A::Bol), b'z' | b'Z' => Node::At(A::Eol), b'K' => Node::Keep,
            b'N' => self.set(true, vec![one(10)]),
            b'X' => self.mat(Mat::Any),
            b'R' => { let (e, _) = escape(b'v').unwrap(); let (r, n, v) = (self.mat(Mat::Ch(13)), self.mat(Mat::Ch(10)), self.set(false, e)); Node::Alt(vec![Node::Cat(vec![r, n]), v]) }
            b'p' | b'P' => { let (e, neg) = self.property(c == b'P', f.i)?; self.set(neg, e) }
            b'k' => { self.i += 1; let n = self.name()?; self.named(n)? }
            b'g' => {
                let n = if self.peek() == Some(b'{') { self.i += 1; self.name()? } else { let st = self.i; while matches!(self.peek(), Some(b'0'..=b'9' | b'-')) { self.i += 1; } &self.s[st..self.i] };
                match core::str::from_utf8(n).unwrap_or("").parse::<i32>() { Ok(n) => self.back(if n < 0 { self.ngroup as i32 + 1 + n } else { n })?, _ => self.named(n)? }
            }
            b'1'..=b'9' => {
                let st = self.i - 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) { self.i += 1; }
                let n = core::str::from_utf8(&self.s[st..self.i]).unwrap().parse().unwrap_or(i32::MAX);
                // From 10 up it's octal, unless there are that many groups.
                if n > 9 && n as usize > (0..self.s.len()).filter(|&k| self.s[k] == b'(' && self.s.get(k + 1) != Some(&b'?') && (k == 0 || self.s[k - 1] != b'\\')).count() { self.i = st; let c = self.digits(3, 8); return Ok(self.lit(c, f)); }
                self.back(n)?
            }
            _ => { let c = self.p_char(c)?; self.lit(c, f) }
        })
    }
    fn back(&mut self, n: i32) -> R<Node> { if n < 1 { return Err("reference to non-existent subpattern"); } self.far = self.far.max(n as u32); Ok(Node::Back(n as u32)) }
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
            b'x' if self.at(b"{") => { self.i += 1; let n = self.digits(99, 16); if self.peek() != Some(b'}') || n > 0x10FFFF { return Err("character code point value in \\x{} or \\o{} is too large"); } self.i += 1; n }
            b'x' => self.digits(2, 16),
            b'c' => { let Some(c) = self.peek() else { return Err("\\c at end of pattern") }; self.i += 1; c.to_ascii_uppercase() as u32 ^ 64 }
            c if c.is_ascii_alphanumeric() => return Err("unrecognized character follows \\"),
            _ => { self.i -= 1; let (c, n) = decode(self.s, self.i, self.o.utf8); self.i += n; c }
        })
    }
    /// \p{...} for the properties that our character tables know.
    fn property(&mut self, neg: bool, icase: bool) -> R<(Vec<El>, bool)> {
        let mut n = if self.peek() == Some(b'{') { self.i += 1; self.name()? } else { self.i += 1; self.s.get(self.i - 1..self.i).unwrap_or(b"") };
        let mut neg = neg;
        if n.first() == Some(&b'^') { n = &n[1..]; neg = !neg; }
        let k: &[&[u8]] = match n { b"L" | b"L&" | b"Alphabetic" => &[b"alpha"], b"Lu" | b"Ll" if icase => &[b"alpha"], b"Lu" => &[b"upper"], b"Ll" => &[b"lower"], b"N" | b"Nd" => &[b"digit"], b"P" => &[b"punct"], b"Z" | b"Zs" | b"Xsp" | b"Xps" => &[b"space"], b"Cc" | b"C" => &[b"cntrl"], b"Xan" => &[b"alnum"], b"Any" => &[], _ => return Err("unknown property after \\P or \\p") };
        if k.is_empty() { return Ok((vec![El::R(0, 0x10FFFF)], neg)); }
        Ok((k.iter().map(|k| El::Class(loc::class(k).unwrap())).collect(), neg))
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
                if matches!(c, b'p' | b'P') { return me.property(c == b'P', f.i).map(Err); }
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
                        if a > 127 && b - a < 1000 { for c in a..=b { els.push(one(loc::upper(c))); els.push(one(loc::lower(c))); } }
                    }
                }
            }
        }
        Ok(self.set(neg, els))
    }
}
