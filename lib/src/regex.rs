// Regular expressions: POSIX with glibc's results (the leftmost-longest match, with groups set by the first path, in
// pattern order and loops greedy, that reaches its end) and Perl's (the first path wins). For POSIX, a lazily built DFA
// over character classes finds the match, a memoized backtracker fills in groups, and a thread simulation covers word
// assertions and long scans. Perl runs on the backtracker alone. scan.rs finds matching lines.
use crate::prelude::*;
use crate::locale::{self as loc, decode, Coll};

#[derive(PartialEq, Clone)]
pub(crate) enum El { R(u32, u32), Class(u8), Eq(u32) }
#[derive(PartialEq, Clone)]
pub(crate) struct Set { pub neg: bool, pub els: Vec<El>, pub ascii: u128 }
#[derive(PartialEq, Clone)]
pub(crate) enum Mat { Ch(u32), Any, /** Whatever byte but a line end, half characters too. */ Raw, Set(Box<Set>) }
#[derive(Clone)]
pub(crate) enum Node { Empty, Mat(u32), Cat(Vec<Node>), Alt(Vec<Node>), Group(u32, Box<Node>), Rep(Box<Node>, u32, u32, bool), At(A), Back(u32, bool), /** \K */ Keep, Sub(Sub, Box<Node>) }
/// A part matched on its own: an atomic group, or a look ahead or (within a range of characters) behind.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Sub { Atomic, Ahead(bool), Behind(bool, u32, u32) }
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum A { Bol, Eol, /** of the text, whatever lines it has */ Start, End, Wb, Nwb, Ws, We, /** no word character before */ Wl, /** none after */ Wr, AfterLf, BeforeLf }
#[derive(Clone, Copy)]
pub(crate) enum I { Mat(u32), Split(u32, u32), Jmp(u32), Save(u32), Maybe(u32), At(A), MaybeAt(A, u32), Late(A), Back(u32, bool), Open(u32, bool), Close(u32, u32, u32), /** with where it ends */ Sub(Sub, u32), Fence, Match }
pub(crate) const INF: u32 = u32::MAX;
const MAX_PROG: usize = 1 << 20;
#[derive(Clone, Copy, PartialEq)]
pub struct Mode { pub utf8: bool, pub coll: Coll, pub icase: bool }
impl Mode {
    /// The form in which characters are compared.
    fn up(self, c: u32) -> u32 { if self.icase && (c < 128 || self.utf8) { loc::upper(c) } else { c } }
}

/// Posix is glibc's ERE, as bash uses it. Sed is the same but for a stray `)`. Ere and Bre are GNU grep's.
#[derive(Clone, Copy, PartialEq)]
pub enum Syn { Posix, Sed, Ere, Bre, Fixed, Perl, /** ripgrep's, with what Perl has beyond that */ Rust }
/// What a match must span.
#[derive(Clone, Copy, PartialEq)]
pub enum Whole { No, Word, Line }

pub(crate) struct Parser<'a> { pub s: &'a [u8], pub i: usize, pub o: Mode, pub syn: Syn, pub mats: Vec<Mat>, pub ngroup: u32, base: u32, done: u16, refs: u16, pub depth: u32, pub names: Vec<(&'a [u8], u32)>, pub icase: bool, /** highest group referred to */ pub far: u32, pub behind: bool, warn: Vec<String>,
    /** GNU grep's exact matcher, constructs requiring it, and where its parsing may differ. */
    exact: bool, fallback: bool, unbound: bool, anchors: bool, copies: bool,
}
type Errors = Vec<(usize, &'static str)>;
pub(crate) type R<T> = Result<T, &'static str>;
const REPEAT: &str = "Invalid preceding regular expression";
const BRACKET: &str = "Unmatched [, [^, [:, [., or [=";
impl<'a> Parser<'a> {
    fn new(s: &'a [u8], o: Mode, syn: Syn) -> Self { Parser { s, i: 0, o, syn, mats: vec![], ngroup: 0, base: 0, done: 0, refs: 0, depth: 0, names: vec![], icase: o.icase, far: 0, behind: false, warn: vec![], exact: false, fallback: false, unbound: false, anchors: false, copies: false } }
    pub fn peek(&self) -> Option<u8> { self.s.get(self.i).copied() }
    pub fn at(&self, t: &[u8]) -> bool { self.s[self.i..].starts_with(t) }
    fn up(&self, c: u32) -> u32 { self.o.up(c) }
    fn posix(&self) -> bool { matches!(self.syn, Syn::Posix | Syn::Sed) }
    pub fn mat(&mut self, m: Mat) -> Node {
        let k = self.mats.iter().position(|x| *x == m).unwrap_or_else(|| { self.mats.push(m); self.mats.len() - 1 });
        Node::Mat(k as u32)
    }
    fn ch(&mut self) -> Node { let (c, n) = decode(self.s, self.i, self.o.utf8); self.i += n; let c = self.up(c); self.mat(Mat::Ch(c)) }
    fn whole(&mut self) -> R<Node> {
        match self.syn {
            Syn::Fixed => { let mut v = vec![]; while self.i < self.s.len() { v.push(self.ch()); } Ok(Node::Cat(v)) }
            Syn::Perl | Syn::Rust => self.perl(),
            _ => { let n = self.alt()?; if self.i < self.s.len() { Err("Unmatched ) or \\)") } else { Ok(n) } }
        }
    }
    fn alt(&mut self) -> R<Node> {
        // A back-reference only sees groups finished in its own branch or before the alternation.
        let before = self.done;
        let mut all = before;
        let mut v = vec![];
        loop {
            self.done = before;
            v.push(self.cat()?);
            all |= self.done;
            if !self.bar() { break; }
            self.i += if self.syn == Syn::Bre { 2 } else { 1 };
        }
        self.done = all;
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Node::Alt(v) })
    }
    fn bar(&self) -> bool { self.at(if self.syn == Syn::Bre { b"\\|" } else { b"|" }) }
    fn closes(&self) -> bool { if self.syn == Syn::Bre { self.at(b"\\)") } else { (self.depth > 0 || self.syn == Syn::Sed) && self.at(b")") } }
    fn cat(&mut self) -> R<Node> {
        let mut v = vec![];
        let mut start = true;
        while self.i < self.s.len() && !self.bar() && !self.closes() {
            let ere = self.syn == Syn::Ere;
            // An operator with no operand eats just its introducer in glibc. Even a
            // closing parenthesis immediately after it is read as an ordinary atom.
            if ere && self.exact && matches!(v.last(), None | Some(Node::At(_))) {
                while matches!(self.peek(), Some(b'*' | b'+' | b'?' | b'{')) { self.i += 1; }
                if self.i == self.s.len() || self.bar() { break; }
            }
            let leading = ere && start && self.repeat(false)?.is_some();
            let a = if leading { Node::Empty } else { self.atom(start, v.is_empty())? };
            let at = matches!(a, Node::At(_));
            if at {
                self.anchors = true;
                let op = matches!(self.peek(), Some(b'*' | b'+' | b'?' | b'{'));
                if self.posix() && op { return Err(REPEAT); }
                if self.exact || self.posix() || self.syn == Syn::Bre && start { v.push(a); continue; }
                self.unbound |= if ere { op } else { self.at(b"*") || self.at(b"\\+") || self.at(b"\\?") || self.at(b"\\{") };
            }
            start &= at || leading;
            v.push(self.reps(a, &mut start)?);
        }
        Ok(match v.len() { 0 => Node::Empty, 1 => v.pop().unwrap(), _ => Node::Cat(v) })
    }
    fn group(&mut self) -> R<Node> {
        self.ngroup += 1;
        let n = self.ngroup;
        self.depth += 1;
        if self.depth > 200 { return Err("Regular expression too big"); }
        let a = self.alt()?;
        if !self.closes() { return Err("Unmatched ( or \\("); }
        self.i += if self.syn == Syn::Bre { 2 } else { 1 };
        self.depth -= 1;
        if n - self.base < 10 { self.done |= 1 << (n - self.base); }
        Ok(Node::Group(n, Box::new(a)))
    }
    /// `start`: only anchors before it. `first`: nothing before it.
    fn atom(&mut self, start: bool, first: bool) -> R<Node> {
        let (c, bre) = (self.s[self.i], self.syn == Syn::Bre);
        // Even a literal ^ or $ keeps a BRE out of the fixed-string matcher.
        self.anchors |= matches!(c, b'^' | b'$');
        match c {
            b'{' if self.syn == Syn::Ere && first => { self.unbound = true; Ok(self.ch()) }
            b'*' if bre && first => { self.unbound = true; Ok(self.ch()) }
            b'*' | b'+' | b'?' | b'{' if self.posix() => Err(REPEAT),
            b'^' if !bre || first => { self.i += 1; Ok(Node::At(A::Bol)) }
            b'$' if !bre || self.i + 1 == self.s.len() || self.s[self.i + 1..].starts_with(b"\\)") || self.s[self.i + 1..].starts_with(b"\\|") => { self.i += 1; Ok(Node::At(A::Eol)) }
            b'.' => { self.i += 1; Ok(self.mat(Mat::Any)) }
            b'[' => { self.i += 1; self.bracket() }
            b'(' if !bre => { self.i += 1; self.group() }
            b'\\' => {
                self.i += 1;
                let Some(c) = self.peek() else { return Err("Trailing backslash") };
                if bre && c == b'(' { self.i += 1; return self.group(); }
                self.unbound |= bre && first && b"+?{".contains(&c);
                self.fallback |= self.o.utf8 && b"bB<>wWsS".contains(&c);
                let cls = |k: &[u8], neg| { let mut e = vec![El::Class(loc::class(k).unwrap())]; if k == b"alnum" { let r = loc::rank(b'_' as u32, self.o.coll).unwrap(); e.push(El::R(r, r)); } (e, neg) };
                let (els, neg) = match c {
                    b'1'..=b'9' => { let n = c - b'0'; if self.done >> n & 1 == 0 { return Err("Invalid back reference"); } self.i += 1; self.refs |= 1 << n; return Ok(Node::Back(self.base + n as u32, self.o.icase)); }
                    b'b' | b'B' | b'<' | b'>' | b'`' | b'\'' => { self.i += 1; return Ok(Node::At(match c { b'b' => A::Wb, b'B' => A::Nwb, b'<' => A::Ws, b'>' => A::We, b'`' => A::Start, _ => A::End })); }
                    b'w' => cls(b"alnum", false), b'W' => cls(b"alnum", true), b's' => cls(b"space", false), b'S' => cls(b"space", true),
                    _ => {
                        if !self.posix() && !b"$*.[\\]^|}".contains(&c) && !(if bre { !start && b"+?{".contains(&c) } else { b"()+?{".contains(&c) }) {
                            let n = decode(self.s, self.i, self.o.utf8).1;
                            self.warn.push(match c { 0..=31 | 127 => "stray \\ before unprintable character".into(), b' ' => "stray \\ before white space".into(), _ => format!("stray \\ before {}", String::from_utf8_lossy(&self.s[self.i..self.i + n])) });
                        }
                        return Ok(self.ch());
                    }
                };
                self.i += 1;
                Ok(self.set(neg, els))
            }
            _ => Ok(self.ch()),
        }
    }
    pub fn set(&mut self, neg: bool, els: Vec<El>) -> Node {
        let mut s = Set { neg, els, ascii: 0 };
        for c in 0..128 { if s.test(c, self.o) { s.ascii |= 1 << c; } }
        self.mat(Mat::Set(Box::new(s)))
    }
    /// The repeat operator at i, as (least, most, end). An interval that isn't well-formed is an error or ordinary text.
    pub fn repeat(&mut self, bound: bool) -> R<Option<(u32, u32, usize)>> {
        let mut i = self.i;
        let bre = self.syn == Syn::Bre;
        let c = match (self.peek(), bre) {
            (Some(b'*'), _) => return Ok(Some((0, INF, i + 1))),
            (Some(b'\\'), true) => { i += 1; match self.s.get(i) { Some(&c @ (b'+' | b'?' | b'{')) => c, _ => return Ok(None) } }
            (Some(c @ (b'+' | b'?' | b'{')), false) => c,
            _ => return Ok(None),
        };
        i += 1;
        if c != b'{' { return Ok(Some(if c == b'+' { (1, INF, i) } else { (0, 1, i) })); }
        let num = |i: &mut usize| { let st = *i; let mut n = 0u32; while let Some(c @ b'0'..=b'9') = self.s.get(*i) { n = (n * 10 + (c - b'0') as u32).min(99999); *i += 1; } if *i > st { Some(n) } else { None } };
        let lo = num(&mut i);
        let comma = self.s.get(i) == Some(&b',');
        let hi = if comma { i += 1; num(&mut i).or(Some(INF)) } else { lo };
        let ends = self.s[i..].starts_with(if bre { b"\\}" } else { b"}" });
        let bad = "Invalid content of \\{\\}";
        if let Some(hi) = hi.filter(|_| ends && !(self.syn == Syn::Perl && lo.is_none())) {
            let lo = lo.unwrap_or(0);
            if lo > hi {
                if !bound && !bre { return Ok(None); }
                return Err(if !bound { "invalid content of \\{\\}" } else { bad });
            }
            if lo > 32767 || hi != INF && hi > 32767 {
                return Err(if !bound { "regular expression too big" } else { "Regular expression too big" });
            }
            return Ok(Some((lo, hi, i + 1 + bre as usize)));
        }
        if bre {
            if !bound { return Err("invalid content of \\{\\}"); }
            // An ill-formed number still runs up to its comma or closing brace.
            while i < self.s.len() && self.s[i] != b',' && !self.s[i..].starts_with(b"\\}") {
                i += 1 + (self.s[i] == b'\\') as usize;
            }
        }
        if bre || self.posix() { return Err(if i >= self.s.len() { "Unmatched \\{" } else { bad }); }
        // Only grep's exact parser diagnoses a{} and malformed upper bounds.
        if bound && self.syn == Syn::Ere && (ends || comma && self.s.get(i) == Some(&b',')) {
            if self.exact { return Err(bad); }
            self.unbound = true;
        }
        Ok(None)
    }
    fn reps(&mut self, mut a: Node, start: &mut bool) -> R<Node> {
        let bound = !matches!(a, Node::At(_) | Node::Empty);
        while let Some((lo, hi, e)) = self.repeat(bound)? {
            if self.syn == Syn::Ere && *start {
                self.unbound = true;
                self.warn.push(format!("{} at start of expression", match self.s[self.i] { b'{' => "{...}", b'+' => "+", b'?' => "?", _ => "*" }));
                *start = self.s[self.i] != b'{';
            }
            self.copies |= hi > 1 && (lo > 0 || hi != INF) && matches!(a, Node::Group(..) | Node::Rep(..));
            self.i = e;
            if !matches!(a, Node::Empty) { a = Node::Rep(Box::new(a), lo, hi, false); }
        }
        Ok(a)
    }
    /// GNU batches plain expressions as fixed strings if folding them can't
    /// change a multibyte character or turn a single byte into several.
    fn keywords(&self, v: &[Node], whole: Whole) -> bool {
        if self.syn == Syn::Fixed {
            if whole == Whole::No { return true; }
            if !self.o.utf8 { return v.len() > 1; }
        } else {
            if !matches!(self.syn, Syn::Bre | Syn::Ere) || v.len() < 2 || self.unbound || self.anchors { return false; }
            let text = |n: &Node| matches!(n, Node::Mat(_));
            if !v.iter().all(|n| match n { Node::Cat(v) => v.iter().all(text), Node::Empty => true, n => text(n) }) { return false; }
        }
        self.mats.iter().all(|m| {
            let Mat::Ch(c) = *m else { return false; };
            if !self.o.utf8 { return true; }
            if (0xDC80..0xDD00).contains(&c) { return false; }
            !self.o.icase || if c < 128 { !matches!(c, 73 | 83) } else { !loc::folds(c).into_iter().any(|x| x != c && loc::upper(x) == c) }
        })
    }
    /// GNU's candidate filter keeps literal text and drops multibyte
    /// constraints it can't settle. The exact matcher checks the rest.
    fn filter(&mut self, n: &mut Node) {
        match n {
            Node::At(A::Ws | A::We | A::Wb | A::Nwb) if self.o.utf8 => *n = Node::Empty,
            Node::Mat(k) if self.o.utf8 => if let Mat::Set(s) = &self.mats[*k as usize] {
                if s.neg || s.els.iter().any(|e| match *e { El::R(a, b) => a != b, El::Class(c) => c != loc::DIGIT, El::Eq(_) => true }) {
                    *n = Node::Rep(Box::new(self.mat(Mat::Any)), 0, INF, false);
                }
            },
            Node::Cat(v) | Node::Alt(v) => for a in v { self.filter(a); },
            Node::Group(_, a) | Node::Rep(a, ..) => self.filter(a),
            _ => {}
        }
    }
    /// One bracket item: a character, or a [: :], [. .] or [= =] name.
    fn item(&mut self) -> R<(u8, u32)> {
        if self.i >= self.s.len() { return Err(BRACKET); }
        if let (b'[', Some(&k @ (b':' | b'.' | b'='))) = (self.s[self.i], self.s.get(self.i + 1)) {
            let st = self.i + 2;
            let Some(n) = crate::rt::memmem(&self.s[st..], &[k, b']']) else { return Err(BRACKET) };
            let name = &self.s[st..st + n];
            self.i = st + n + 2;
            if k == b':' { return Ok((b':', loc::class(name).ok_or("Invalid character class name")? as u32)); }
            const NAME: &str = "Invalid collation character";
            if name.is_empty() { return Err(NAME); }
            let (c, l) = decode(name, 0, self.o.utf8);
            // glibc only knows single-byte names here, plus any character as [= =] where there are collation tables.
            if l != name.len() || l > 1 && (k == b'.' || self.o.coll == Coll::Code) { return Err(NAME); }
            return Ok((k, self.up(c)));
        }
        let (c, n) = decode(self.s, self.i, self.o.utf8);
        self.i += n;
        Ok((0, self.up(c)))
    }
    fn bracket(&mut self) -> R<Node> {
        const RANGE: &str = "Invalid range end";
        if !self.posix() {
            if matches!(&self.s[self.i..], b"" | b"^") { return Err("Invalid regular expression"); }
            if self.at(b":") { if let Some(n) = self.s[self.i..].iter().position(|&c| c == b']') { if n > 2 && self.s[self.i + n - 1] == b':' { return Err("character class syntax is [[:space:]], not [:space:]"); } } }
        }
        let neg = self.peek() == Some(b'^');
        self.fallback |= self.o.utf8 && neg;
        if neg { self.i += 1; }
        let first = self.i;
        let mut els = vec![];
        loop {
            match self.peek() { None => return Err(BRACKET), Some(b']') if self.i > first => { self.i += 1; break; } _ => {} }
            let (k, c) = self.item()?;
            self.fallback |= self.o.utf8 && k != 0 && !(k == b':' && c == loc::DIGIT as u32);
            let range = self.peek() == Some(b'-') && self.s.get(self.i + 1).map_or(false, |&c| c != b']');
            if range {
                self.i += 1;
                if matches!(k, b':' | b'=') { return Err(RANGE); }
                let (k2, d) = self.item()?;
                self.fallback |= self.o.utf8 && !((48..58).contains(&c) && (48..58).contains(&d));
                if matches!(k2, b':' | b'=') { return Err(RANGE); }
                // glibc places [. .] endpoints before everything else, and has no order for non-ASCII characters in C.UTF-8.
                let rank = |k: u8, c: u32| match self.o.coll { Coll::Iso if k == b'.' => Some(0), Coll::Code if self.o.utf8 && c > 127 => None, o => loc::rank(c, o) };
                let (a, b) = (rank(k, c).ok_or(RANGE)?, rank(k2, d).ok_or(RANGE)?);
                if a > b { return Err(RANGE); }
                // GNU's tools take digits for just that; glibc's own order has ² and others among them.
                if self.syn != Syn::Posix && !neg && (48..58).contains(&c) && (48..58).contains(&d) { for x in c..=d { let r = rank(b' ', x).unwrap(); els.push(El::R(r, r)); } } else { els.push(El::R(a, b)); }
                // Another "-" can only end the list.
                if self.peek() == Some(b'-') && self.s.get(self.i + 1).map_or(false, |&c| c != b']') { return Err(RANGE); }
            } else {
                els.push(match k {
                    // Ignoring case makes upper and lower mean any letter.
                    b':' => El::Class(if self.o.icase && (c as u8 == loc::UPPER || c as u8 == loc::LOWER) { loc::ALPHA } else { c as u8 }),
                    b'=' => El::Eq(c),
                    _ => match loc::rank(c, self.o.coll) { Some(r) => El::R(r, r), None => El::R(c | 1 << 31, c | 1 << 31) },
                });
            }
        }
        Ok(self.set(neg, els))
    }
}
/// Shares the common beginnings of many plain alternatives, so that a match follows one path instead of trying each.
fn trie(mut v: Vec<&[Node]>) -> Node {
    let key = |n: &&[Node]| match n.first() { Some(Node::Mat(k)) => *k as i64, _ => -1 };
    v.sort_by_key(key);
    let mut alts = vec![];
    for g in v.chunk_by(|a, b| key(a) == key(b)) {
        if key(&g[0]) < 0 { alts.push(Node::Empty); continue; }
        // A long shared beginning is one step, or deep recursion would run out of stack.
        let n = (1..g.iter().map(|x| x.len()).min().unwrap()).find(|&n| g.iter().any(|x| key(&&x[n..]) != key(&&g[0][n..]))).unwrap_or(g.iter().map(|x| x.len()).min().unwrap());
        let mut c = g[0][..n].to_vec();
        let rest: Vec<&[Node]> = g.iter().map(|x| &x[n..]).filter(|x| !x.is_empty()).collect();
        if !rest.is_empty() { let mut r = trie(rest.clone()); if rest.len() < g.len() { r = Node::Rep(Box::new(r), 0, 1, false); } c.push(r); }
        alts.push(Node::Cat(c));
    }
    if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) }
}
impl Set {
    pub fn test(&self, c: u32, o: Mode) -> bool {
        // Bytes that aren't characters match nothing but themselves.
        if o.utf8 && (0xDC80..0xDD00).contains(&c) { return false; }
        let r = loc::rank(c, o.coll).unwrap_or(c | 1 << 31);
        let up = o.up(c);
        let r = if up != c { loc::rank(up, o.coll).unwrap_or(up | 1 << 31) } else { r };
        self.els.iter().any(|e| match *e { El::R(a, b) => a <= r && r <= b, El::Class(k) => (c < 128 || o.utf8) && loc::is(k, c), El::Eq(x) => loc::same_primary(x, up, o.coll) }) != self.neg
    }
}
fn references(n: &Node) -> bool {
    match n {
        Node::Back(..) => true,
        Node::Cat(v) | Node::Alt(v) => v.iter().any(references),
        Node::Group(_, a) | Node::Rep(a, ..) => references(a),
        _ => false,
    }
}
fn nullable(n: &Node) -> bool {
    match n {
        Node::Empty | Node::At(_) | Node::Back(..) | Node::Keep | Node::Sub(Sub::Ahead(_) | Sub::Behind(..), _) => true, Node::Sub(_, a) => nullable(a), Node::Mat(_) => false, Node::Cat(v) => v.iter().all(nullable), Node::Alt(v) => v.iter().any(nullable),
        Node::Group(_, a) => nullable(a), Node::Rep(a, lo, ..) => *lo == 0 || nullable(a),
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Recheck { None, Retry, Reject }
/// BRE and ERE references use only groups 1 through 9.
fn referenced(mask: u16, group: u32) -> bool { group < 10 && mask >> group & 1 != 0 }
struct Gen { p: Vec<I>, slots: u32, refs: u16, exact: bool, perl: bool, copy: bool, optional: u32, check: Recheck }
impl Gen {
    fn put(&mut self, i: I) -> R<u32> { if self.p.len() >= MAX_PROG { return Err(""); } self.p.push(i); Ok(self.p.len() as u32 - 1) }
    /// An optional or repeated body. An empty pass ends the loop; `keep` then restores the groups of the pass before.
    fn body(&mut self, a: &Node, keep: bool) -> R<Option<u32>> {
        if !nullable(a) { self.gen(a)?; return Ok(None); }
        let g = match a { Node::Group(g, _) if keep && !self.exact && !self.perl => *g, _ => 0 };
        let s = self.slots;
        self.slots += 1;
        self.put(I::Open(s, g != 0))?;
        self.gen(a)?;
        Ok(Some(self.put(I::Close(s, g, 0))?))
    }
    fn close(&mut self, c: Option<u32>, to: u32) { if let Some(c) = c { if let I::Close(s, g, _) = self.p[c as usize] { self.p[c as usize] = I::Close(s, g, to); } } }
    fn gen(&mut self, n: &Node) -> R<()> {
        match n {
            Node::Empty => {}
            Node::Mat(m) => { self.put(I::Mat(*m))?; }
            Node::At(a) => { self.put(if self.optional != 0 && !matches!(a, A::Bol | A::Start) { I::MaybeAt(*a, self.optional) } else { I::At(*a) })?; }
            Node::Back(g, fold) => { self.put(I::Back(*g, *fold))?; }
            Node::Keep => { self.put(I::Save(0))?; }
            Node::Sub(k, a) => { let s = self.put(I::Jmp(0))?; self.gen(a)?; self.put(I::Fence)?; self.p[s as usize] = I::Sub(*k, self.p.len() as u32); }
            Node::Cat(v) => {
                let mut next = 0;
                for (k, a) in v.iter().enumerate() {
                    // A copied character loses its next-character constraints.
                    // The preceding-character tests survive until reconstruction.
                    if let Node::At(a) = a {
                        if self.copy {
                            next = next.max(k + 1);
                            while matches!(v.get(next), Some(Node::At(_))) { next += 1; }
                            let consumes = match v.get(next) {
                                Some(Node::Rep(a, lo, ..)) => *lo == 0 || !matches!(**a, Node::Group(..)),
                                Some(Node::Mat(_)) => true,
                                _ => false,
                            };
                            if consumes || matches!(v.get(k + 1), Some(Node::At(A::Wb | A::Nwb))) {
                                if self.check == Recheck::None { self.check = Recheck::Retry; }
                                if matches!(a, A::Bol | A::Start | A::Ws | A::We) && (k == 0 || !matches!(v[k - 1], Node::Mat(_))) { self.check = Recheck::Reject; }
                                self.put(I::Late(*a))?;
                                continue;
                            }
                        }
                    }
                    self.gen(a)?;
                }
            }
            Node::Group(g, a) => { self.put(I::Save(g * 2))?; self.gen(a)?; self.put(I::Save(g * 2 + 1))?; }
            Node::Alt(v) => {
                let mut ends = vec![];
                // glibc groups alternatives to the left. This affects which
                // branch gets priority when an assertion is copied.
                let first = self.p.len() as u32;
                if self.copy { for _ in 1..v.len() { self.put(I::Jmp(0))?; } }
                for (i, a) in v.iter().enumerate() {
                    if i + 1 == v.len() { self.gen(a)?; break; }
                    let s = if self.copy { first + (v.len() - i - 2) as u32 } else { self.put(I::Jmp(0))? };
                    self.gen(a)?;
                    ends.push(self.put(I::Jmp(0))?);
                    self.p[s as usize] = I::Split(s + 1, self.p.len() as u32);
                }
                let e = self.p.len() as u32;
                for j in ends { self.p[j as usize] = I::Jmp(e); }
            }
            Node::Rep(a, lo, hi, lazy) => {
                let split = |a, b| if *lazy { I::Split(b, a) } else { I::Split(a, b) };
                // At the initial position glibc can consider a skipped empty
                // group for a back-reference, then reject it on reconstruction.
                let optional = self.optional;
                if self.refs != 0 && *lo == 0 && *hi != 0 {
                    if let Node::Group(g, b) = &**a {
                        if referenced(self.refs, *g) && nullable(b) {
                            if matches!(*hi, 1 | INF) { self.optional = *g * 2 + 1; }
                            self.put(I::Maybe(*g * 2))?;
                        }
                    }
                }
                let outer = self.copy;
                let mut last = None;
                for k in 0..*lo {
                    self.copy |= self.exact && k > 0;
                    // Perl stops an unbounded repeat after an empty last mandatory pass.
                    if self.perl && *hi == INF && k + 1 == *lo { last = self.body(a, false)?; continue; }
                    // glibc treats all passes but the first of an open-ended repeat alike.
                    if k == 0 || *hi != INF || self.perl { self.gen(a)?; } else { let c = self.body(a, true)?; let e = self.p.len() as u32; self.close(c, e); }
                }
                if *hi == INF {
                    self.copy |= self.exact && *lo > 0;
                    let s = self.put(I::Jmp(0))?;
                    let c = self.body(a, true)?;
                    self.put(I::Jmp(s))?;
                    let e = self.p.len() as u32;
                    self.p[s as usize] = split(s + 1, e);
                    self.close(c, e);
                    self.close(last, e);
                } else if self.exact && hi - lo > 1 {
                    // In glibc optional copies are nested to the left. Skipping
                    // one skips its predecessors too, leaving the last copy.
                    let first = self.p.len() as u32;
                    for _ in *lo..*hi { self.put(I::Jmp(0))?; }
                    for k in *lo..*hi {
                        self.copy |= k > 0;
                        self.gen(a)?;
                        let s = first + hi - k - 1;
                        self.p[s as usize] = split(s + 1, self.p.len() as u32);
                    }
                } else {
                    let mut fix = vec![];
                    for k in *lo..*hi {
                        self.copy |= self.exact && k > 0;
                        let s = self.put(I::Jmp(0))?;
                        let c = if self.perl { self.gen(a)?; None } else { self.body(a, false)? };
                        fix.push((s, c));
                    }
                    let e = self.p.len() as u32;
                    for (s, c) in fix { self.p[s as usize] = split(s + 1, e); self.close(c, e); }
                }
                self.copy = outer;
                self.optional = optional;
            }
        }
        Ok(())
    }
}

const DEAD: u32 = 0;
const NONE: u32 = u32::MAX;
#[derive(Clone)]
struct State { pcs: Box<[u32]>, acc: bool, end: bool }
#[derive(Clone)]
struct Dfa { states: Vec<State>, trans: Vec<u32>, width: usize, index: alloc::collections::BTreeMap<(Box<[u32]>, bool, bool), u32>, start: [u32; 2], held: usize, flushes: u32 }
#[derive(Clone, Copy, PartialEq)]
enum Grep { Other, Keywords, PerlUtf8, Exact, Word, NullableWord }
#[derive(Clone)]
pub struct Regex {
    grep: Grep, check: Recheck, repeated: u16, subject: usize,
    pub(crate) p: Vec<I>, pub(crate) mats: Vec<Mat>, pub(crate) o: Mode, pub ngroup: usize, slots: usize, /** needs sim */ word: bool, pub(crate) back: bool, perl: bool, /** ^ and $ also match at the text's inner line ends, or $ before its last one. */ multi: bool, last: bool, /** The last search gave up. */ pub spent: bool,
    pub warn: Vec<String>, /** Names of groups. */ pub names: Vec<(Vec<u8>, u32)>, pub(crate) need: Option<crate::scan::Need>,
    pub(crate) ascii: [u16; 128], sigs: Vec<Box<[u64]>>, cache: Vec<(u32, u16)>, d: Dfa, pub(crate) mark: Vec<u32>, pub(crate) gen: u32, seen: Vec<u64>, stack: Vec<J>, sig: Vec<u64>,
    /** All it matches, if that's one text. */ lit: Option<Vec<u8>>, first: Option<Box<[bool; 256]>>, /** A path looked past the text's end. */ touched: bool,
}
/// Priority of the last assertion, or a capture that must close empty
/// before a multibyte dot or class resolves its pending assertion.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Guard { Free, At(u32), Capture(u32), Multibyte }
#[derive(Clone)]
enum J { Go(u32, usize, bool, Guard), Cap(u32, usize), Slot(u32, (usize, Vec<usize>)) }
pub type Caps = Vec<Option<(usize, usize)>>;
/// Where a walk ends: at a known place, or wherever the longest or the first path does.
#[derive(Clone, Copy, PartialEq)]
enum Goal { At(usize), Longest, First(usize) }
#[derive(Clone, Copy, PartialEq)]
enum Pass { Normal, Candidate, Verify(usize), Short(usize) }

impl Regex {
    /// glibc's extended syntax.
    pub fn new(p: &[u8], o: Mode) -> Option<Regex> {
        let mut x = Parser::new(p, o, Syn::Posix);
        let n = x.whole().ok()?;
        Regex::make(&n, x).ok()
    }
    /// GNU grep validates all patterns with its exact matcher, even when its
    /// line scanner can answer alone. Only parse twice where the two disagree.
    pub(crate) fn grep(pats: &[&[u8]], o: Mode, syn: Syn, whole: Whole, details: bool, nul: bool) -> Result<(Regex, Vec<Regex>, bool), Errors> {
        let (mut x, mut v) = match Self::parse(pats, o, syn, false) {
            Err(e) if syn == Syn::Ere => return Err(Self::parse(pats, o, syn, true).err().unwrap_or(e)),
            r => r?,
        };
        let mut exact = vec![];
        let keywords = x.keywords(&v, whole);
        if keywords { x.warn.clear(); }
        else if syn == Syn::Fixed { x.exact = o.utf8 && whole == Whole::Word; }
        else if matches!(syn, Syn::Ere | Syn::Bre) {
            let direct = x.refs != 0 || x.fallback || whole == Whole::Word && o.utf8;
            let inner = nul && x.anchors && whole != Whole::Line;
            let separate = pats.len() > 1 && x.refs != 0;
            if separate || x.unbound || inner && (direct || details) || !direct && x.copies && x.anchors && details {
                if separate && x.unbound { Self::parse(pats, o, syn, true)?; }
                let mut add = |p: &[&[u8]]| -> Result<(), Errors> {
                    let (y, nodes) = Self::parse(p, o, syn, true)?;
                    if direct || details {
                        let mut r = Self::compile(y, nodes, whole)?;
                        if inner { r.record_anchors(); }
                        r.need = None;
                        exact.push(r);
                    }
                    Ok(())
                };
                // References have pattern-local group numbers and candidates.
                if separate {
                    let mut ordinary = vec![];
                    for (&p, n) in pats.iter().zip(&v) {
                        if references(n) { add(&[p])?; }
                        else { ordinary.push(p); }
                    }
                    if !ordinary.is_empty() { add(&ordinary)?; }
                } else { add(pats)?; }
                if direct {
                    for n in &mut v { x.filter(n); }
                    let filter = if whole == Whole::Word && o.utf8 { Whole::No } else { whole };
                    return Self::compile(x, v, filter).map(|r| (r, exact, true));
                }
            }
            x.exact = direct;
        }
        let verify = x.exact;
        let mut r = Self::compile(x, v, whole)?;
        if keywords { r.grep = Grep::Keywords; }
        else if syn == Syn::Perl && o.utf8 { r.grep = Grep::PerlUtf8; }
        let check = verify && r.grep == Grep::NullableWord || r.check != Recheck::None;
        Ok((r, exact, check))
    }
    pub fn keywords(&self) -> bool { self.grep == Grep::Keywords }
    /// Any of several patterns, for finding lines. The errors of every wrong one, with its position.
    pub fn any(pats: &[&[u8]], o: Mode, syn: Syn, whole: Whole) -> Result<Regex, Errors> {
        let (x, v) = Self::parse(pats, o, syn, false)?;
        Self::compile(x, v, whole)
    }
    fn parse<'a>(pats: &[&'a [u8]], mut o: Mode, syn: Syn, exact: bool) -> Result<(Parser<'a>, Vec<Node>), Errors> {
        let icase = o.icase;
        // The Perl parser folds case itself, because (?i) can change it midway.
        if matches!(syn, Syn::Perl | Syn::Rust) { o.icase = false; o.coll = Coll::Code; }
        let mut x = Parser::new(b"", o, syn);
        x.exact = exact;
        let (mut v, mut bad) = (vec![], vec![]);
        for (i, p) in pats.iter().enumerate() {
            x = Parser { s: p, i: 0, base: x.ngroup, done: 0, depth: 0, behind: false, icase, ..x };
            match x.whole() { Ok(n) => v.push(n), Err(e) => bad.push((i, e)) }
        }
        if !bad.is_empty() { return Err(bad); }
        Ok((x, v))
    }
    fn compile(x: Parser, mut v: Vec<Node>, whole: Whole) -> Result<Regex, Errors> {
        let (o, syn) = (x.o, x.syn);
        let plain = |n: &Node| match n { Node::Mat(_) => true, Node::Cat(v) => v.iter().all(|n| matches!(n, Node::Mat(_))), _ => false };
        let mut n = if v.len() == 1 { v.pop().unwrap() } else {
            // Many plain words share beginnings; the rest stay as they are.
            let (words, mut rest): (Vec<Node>, Vec<Node>) = if v.len() > 8 && !matches!(syn, Syn::Perl | Syn::Rust) { v.into_iter().partition(plain) } else { (vec![], v) };
            if !words.is_empty() { rest.push(trie(words.iter().map(|n| match n { Node::Cat(v) => &v[..], n => core::slice::from_ref(n) }).collect())); }
            Node::Alt(rest)
        };
        let check_word = whole == Whole::Word && (x.exact || matches!(syn, Syn::Bre | Syn::Ere)) && nullable(&n);
        if whole != Whole::No { let l = whole == Whole::Line; n = Node::Cat(vec![Node::At(if l { A::Bol } else { A::Wl }), n, Node::At(if l { A::Eol } else { A::Wr })]); }
        let need = crate::scan::need(&n, &x.mats, o);
        let mut r = Regex::make(&n, x).map_err(|e| vec![(0, e)])?;
        if check_word { r.grep = Grep::NullableWord; }
        else if matches!(syn, Syn::Bre | Syn::Ere) && whole == Whole::Word { r.grep = Grep::Word; }
        r.need = need;
        r.lit = r.plain().filter(|l| !l.is_empty());
        Ok(r)
    }
    fn make(n: &Node, x: Parser) -> R<Regex> {
        let refs = if x.exact { x.refs } else { 0 };
        let mut g = Gen { p: vec![], slots: 0, refs, exact: x.exact, perl: x.syn == Syn::Perl, copy: false, optional: 0, check: Recheck::None };
        g.gen(n).and_then(|_| g.put(I::Match)).map_err(|_| "Regular expression too big")?;
        let back = g.p.iter().any(|i| matches!(i, I::Back(..)));
        // A {0} may discard the last reference.
        if refs != 0 && !back { for i in &mut g.p { if let I::MaybeAt(a, _) = *i { *i = I::At(a); } } }
        let word = g.check != Recheck::None || g.p.iter().any(|i| matches!(i, I::At(a) if !matches!(a, A::Bol | A::Eol | A::Start | A::End)));
        let mark = vec![0; g.p.len()];
        let mut r = Regex { p: g.p, mats: x.mats, o: x.o, ngroup: x.ngroup as usize, slots: g.slots as usize, word, back, perl: matches!(x.syn, Syn::Perl | Syn::Rust), multi: false, last: false, spent: false, warn: x.warn, names: x.names.iter().map(|n| (n.0.to_vec(), n.1)).collect(), need: None, ascii: [0; 128], sigs: vec![], cache: vec![], mark, gen: 0, seen: vec![], stack: vec![], sig: vec![], lit: None, first: None, touched: false,
            grep: if x.exact { Grep::Exact } else { Grep::Other }, check: g.check, repeated: if x.copies || x.anchors { refs } else { 0 }, subject: 0, d: Dfa { states: vec![], trans: vec![], width: 0, index: Default::default(), start: [NONE; 2], held: 0, flushes: 0 } };
        r.classify_ascii();
        r.d.width = (r.sigs.len() + 8).next_power_of_two();
        r.flush();
        Ok(r)
    }
    fn flush(&mut self) {
        let d = &mut self.d;
        d.states.clear(); d.trans.clear(); d.index.clear();
        d.start = [NONE; 2];
        d.held = 0;
        d.flushes += 1;
        d.states.push(State { pcs: Box::new([]), acc: false, end: false });
        d.trans.resize(d.width, DEAD);
        d.index.insert((Box::new([]), false, false), DEAD);
    }
    pub(crate) fn hits(&self, m: usize, c: u32) -> bool {
        match &self.mats[m] {
            Mat::Ch(x) => *x == self.o.up(c),
            Mat::Raw => c != 10,
            Mat::Any => !(self.o.utf8 && (0xDC80..0xDD00).contains(&c)),
            Mat::Set(s) => if c < 128 { s.ascii >> c & 1 != 0 } else { s.test(c, self.o) },
        }
    }
    /// classify for every ASCII character, setting bits matcher by matcher.
    fn classify_ascii(&mut self) {
        let w = self.mats.len() / 64 + 1;
        let mut t = vec![0u64; 128 * w];
        for (m, x) in self.mats.iter().enumerate() {
            let mut set = match x { Mat::Set(s) => s.ascii, Mat::Any => u128::MAX, Mat::Raw => !(1 << 10), Mat::Ch(c) if self.o.icase => (0..128).filter(|&k| self.o.up(k) == *c).fold(0, |s, k| s | 1 << k), Mat::Ch(c) => if *c < 128 { 1 << c } else { 0 } };
            while set != 0 { t[set.trailing_zeros() as usize * w + m / 64] |= 1 << (m % 64); set &= set - 1; }
        }
        for c in 0..128 {
            let sig = &t[c * w..][..w];
            if c > 0 && sig == &t[(c - 1) * w..][..w] { self.ascii[c] = self.ascii[c - 1]; continue; }
            self.ascii[c] = self.sigs.iter().position(|s| **s == *sig).unwrap_or_else(|| { self.sigs.push(sig.into()); self.sigs.len() - 1 }) as u16;
        }
    }
    /// The class of a character: which of the pattern's matchers accept it.
    pub(crate) fn classify(&mut self, c: u32) -> u16 {
        let mut sig = core::mem::take(&mut self.sig);
        sig.clear();
        sig.resize(self.mats.len() / 64 + 1, 0);
        for m in 0..self.mats.len() { if self.hits(m, c) { sig[m / 64] |= 1 << (m % 64); } }
        let k = self.sigs.iter().position(|s| **s == sig[..]).unwrap_or_else(|| { self.sigs.push(sig.clone().into_boxed_slice()); self.sigs.len() - 1 });
        self.sig = sig;
        k as u16
    }
    #[inline(always)]
    fn class_at(&mut self, s: &[u8], i: usize) -> (usize, usize) {
        let b = s[i];
        if b < 128 { return (self.ascii[b as usize] as usize, 1); }
        let (c, n) = decode(s, i, self.o.utf8);
        if self.cache.is_empty() { self.cache.resize(256, (u32::MAX, 0)); }
        let h = (c ^ c >> 8) as usize & 255;
        if self.cache[h].0 != c { let k = self.classify(c); self.cache[h] = (c, k); }
        (self.cache[h].1 as usize, n)
    }
    /// Adds everything reachable from pc without consuming, as consuming instructions; true if the match state is reached.
    fn close(&mut self, pc: u32, bol: bool, eol: bool, out: &mut Vec<u32>, st: &mut Vec<u32>) -> bool {
        let mut acc = false;
        st.push(pc);
        while let Some(pc) = st.pop() {
            if self.mark[pc as usize] == self.gen { continue; }
            self.mark[pc as usize] = self.gen;
            match self.p[pc as usize] {
                I::Mat(_) => out.push(pc),
                I::Split(a, b) => { st.push(b); st.push(a); }
                I::Jmp(a) => st.push(a),
                I::Match => acc = true,
                I::At(A::Bol | A::Start) => if bol { st.push(pc + 1) },
                I::At(A::Eol | A::End) => if eol { st.push(pc + 1) },
                I::At(_) | I::MaybeAt(..) | I::Late(_) | I::Back(..) => {}
                I::Save(_) | I::Maybe(_) | I::Open(..) | I::Close(..) | I::Sub(..) | I::Fence => st.push(pc + 1),
            }
        }
        acc
    }
    pub(crate) fn bump(&mut self) { self.gen = self.gen.wrapping_add(1); if self.gen == 0 { self.mark.fill(0); self.gen = 1; } }
    fn state(&mut self, seeds: &[u32], bol: bool) -> u32 {
        let (mut out, mut st) = (vec![], vec![]);
        self.bump();
        let mut end = false;
        for &s in seeds { end |= self.close(s, bol, true, &mut out, &mut st); }
        out.clear();
        self.bump();
        let mut acc = false;
        for &s in seeds { acc |= self.close(s, bol, false, &mut out, &mut st); }
        out.sort_unstable();
        let key = (out.into_boxed_slice(), acc, end);
        if let Some(&k) = self.d.index.get(&key) { return k; }
        let d = &mut self.d;
        let k = d.states.len() as u32;
        d.held += key.0.len() + d.width + 16;
        d.states.push(State { pcs: key.0.clone(), acc, end });
        d.trans.resize(d.trans.len() + d.width, NONE);
        d.index.insert(key, k);
        k
    }
    #[cold]
    fn step(&mut self, s: u32, c: usize) -> Option<u32> {
        if self.sigs.len() > self.d.width { self.d.width = self.sigs.len().next_power_of_two(); self.flush(); return None; }
        if self.d.held > 4 << 20 { self.flush(); return None; }
        let pcs = self.d.states[s as usize].pcs.clone();
        let mut seeds = vec![];
        for &pc in pcs.iter() { if let I::Mat(m) = self.p[pc as usize] { if self.sigs[c][m as usize / 64] >> (m % 64) & 1 != 0 { seeds.push(pc + 1); } } }
        let t = self.state(&seeds, false);
        self.d.trans[s as usize * self.d.width + c] = t;
        Some(t)
    }
    /// Leftmost-longest match by trying each start. Err(start) when this gets too slow.
    fn dfa(&mut self, s: &[u8], mut from: usize) -> Result<Option<(usize, usize)>, usize> {
        let mut steps = 0usize;
        'start: loop {
            let b = (from > 0) as usize;
            if self.d.start[b] == NONE { self.d.start[b] = self.state(&[0], b == 0); }
            let mut q = self.d.start[b];
            if b == 1 {
                let x = &self.d.states[q as usize];
                if x.pcs.is_empty() && !x.acc { return Ok(if x.end { Some((s.len(), s.len())) } else { None }); }
                // Skip starts whose first character leads nowhere.
                if !x.acc { while from < s.len() && s[from] < 128 && self.d.trans[q as usize * self.d.width + self.ascii[s[from] as usize] as usize] == DEAD { from += 1; } }
            }
            let mut i = from;
            let mut best = None;
            loop {
                let x = &self.d.states[q as usize];
                if x.acc || x.end && i == s.len() { best = Some(i); }
                if i == s.len() || q == DEAD { break; }
                // ASCII through known transitions, until something needs a look.
                if !x.acc && s[i] < 128 {
                    let (tr, st, w) = (&self.d.trans[..], &self.d.states[..], self.d.width);
                    let mut k = i;
                    while k < s.len() && s[k] < 128 {
                        let t = tr[q as usize * w + self.ascii[s[k] as usize] as usize];
                        if t == NONE { break; }
                        q = t;
                        k += 1;
                        if t == DEAD || st[t as usize].acc { break; }
                    }
                    if k > i { i = k; continue; }
                }
                let (c, n) = self.class_at(s, i);
                let t = if c < self.d.width { self.d.trans[q as usize * self.d.width + c] } else { NONE };
                q = if t != NONE { t } else { match self.step(q, c) { Some(t) => t, None => { if self.d.flushes > 8 { return Err(from); } continue 'start; } } };
                i += n;
            }
            if let Some(e) = best { return Ok(Some((from, e))); }
            if from >= s.len() { return Ok(None); }
            steps += i - from;
            from += decode(s, from, self.o.utf8).1;
            if steps > 4096 + 8 * s.len() { return Err(from); }
        }
    }
    pub(crate) fn is_word(&self, c: u32) -> bool { c == b'_' as u32 || (c < 128 || self.o.utf8) && loc::is(loc::ALNUM, c) }
    // glibc tests the byte value at an encoding error. grep's outer -w does not.
    pub(crate) fn boundary_word(&self, c: u32) -> bool {
        self.is_word(if (0xDC80..0xDD00).contains(&c) && matches!(self.grep, Grep::Exact | Grep::Word | Grep::NullableWord) { c & 255 } else { c })
    }
    pub(crate) fn skip_byte(&self, b: u8) -> bool { self.grep == Grep::PerlUtf8 && matches!(b, 0x80..=0xC1 | 0xFE..=0xFF) }
    fn before(&self, s: &[u8], i: usize) -> usize {
        let mut k = i.saturating_sub(1);
        if self.o.utf8 && i > 0 {
            while k > 0 && i - k < 4 && s[k] & 0xC0 == 0x80 { k -= 1; }
            if k + decode(s, k, true).1 != i { k = i - 1; }
        }
        k
    }
    fn at(&self, a: A, s: &[u8], i: usize, start: usize) -> bool {
        let word = |c: u32| if matches!(a, A::Wl | A::Wr) { self.is_word(c) } else { self.boundary_word(c) };
        let prev = || i > self.subject && word(decode(s, self.before(s, i), self.o.utf8).0);
        let next = || i < s.len() && word(decode(s, i, self.o.utf8).0);
        match a { A::Start => i == self.subject, A::End | A::BeforeLf => i == s.len(), A::Bol => i == 0 || self.multi && s[i - 1] == b'\n', A::Eol => i == s.len() || self.multi && s[i] == b'\n' || self.last && i + 1 == s.len() && s[i] == b'\n', A::Wl => !prev(), A::Wr => !next(), A::AfterLf => i == 0 || i > start && s[i - 1] == b'\n', A::Wb => prev() != next(), A::Nwb => prev() == next(), A::Ws => !prev() && next(), A::We => prev() && !next() }
    }
    fn copied(&self, a: A, s: &[u8], i: usize, start: usize) -> bool {
        match a {
            A::Ws | A::We => (a == A::We) == (i > 0 && self.boundary_word(decode(s, self.before(s, i), self.o.utf8).0)),
            A::Bol | A::Start | A::AfterLf => self.at(a, s, i, start),
            _ => true,
        }
    }
    /// Starts with a non-empty match, irrespective of the right word boundary.
    /// One reverse pass settles every disputed empty match, even for .*a|.
    fn nonempty(&mut self, s: &[u8], from: usize) -> Vec<bool> {
        let end = self.p.len() - 2; // final -w test
        let mut prev = vec![vec![]; end + 1];
        for pc in 1..end {
            match self.p[pc] {
                I::Split(x, y) => { prev[x as usize].push(pc); prev[y as usize].push(pc); }
                I::Jmp(x) => prev[x as usize].push(pc),
                _ => prev[pc + 1].push(pc),
            }
        }
        let mut longer = vec![false; s.len() - from + 1];
        let (mut st, mut next, mut i) = (vec![], vec![], s.len());
        loop {
            self.bump();
            let k = self.before(s, i).max(from);
            let mut positive = true;
            loop {
                let pc = match st.pop() { Some(pc) => pc, None if positive => { positive = false; end }, _ => break };
                if self.mark[pc] == self.gen { continue; }
                self.mark[pc] = self.gen;
                if pc == 1 { longer[i - from] = positive; }
                for &q in &prev[pc] {
                    match self.p[q] {
                        I::Mat(m) => if i > from && self.hits(m as usize, decode(s, k, self.o.utf8).0) { next.push(q); },
                        I::At(a) | I::Late(a) if !self.at(a, s, i, from) => {}
                        _ => st.push(q),
                    }
                }
            }
            if i == from { break; }
            core::mem::swap(&mut st, &mut next);
            i = k;
        }
        longer
    }
    /// A shorter -w retry is anchored to the same match. GNU counts its
    /// maximum length relative to the beginning of this search.
    fn shorter(&mut self, s: &[u8], from: usize, b: usize, mut limit: usize) -> Option<(usize, usize)> {
        while limit > b {
            let (_, end) = self.sim(s, b, Pass::Short(limit))?;
            if end == b { break; }
            if self.at(A::Wr, s, end, b) { return Some((b, end)); }
            limit = end.saturating_sub(from + 1);
        }
        None
    }
    /// Threads stay ordered by start, then by branch priority.
    fn sim(&mut self, s: &[u8], from: usize, pass: Pass) -> Option<(usize, usize)> {
        let (mut cur, mut nxt): (Vec<(u32, usize, bool)>, Vec<(u32, usize, bool)>) = (vec![], vec![]);
        let mut best: Option<(usize, usize)> = None;
        let candidate = self.check != Recheck::None && matches!(pass, Pass::Candidate | Pass::Short(_));
        let limit = match pass { Pass::Short(end) | Pass::Verify(end) => Some(end), _ => None };
        // An unconstrained accepting node precedes the clones made by each assertion.
        let mut priority = 0;
        let mut failed = false;
        let mut disputed = None;
        let mut overlap = 0;
        let mut longer = vec![];
        let mut st = vec![];
        let mut i = from;
        let mut seeds: Vec<(u32, usize, bool)> = vec![];
        loop {
            self.bump();
            cur.clear();
            if best.is_none() && (i == from || limit.is_none()) { seeds.push((0, i, false)); }
            for &(pc, b, bad) in &seeds {
                if best.map_or(false, |x| b > x.0) { break; }
                st.push((pc, bad, 0u32));
                while let Some((pc, bad, constrained)) = st.pop() {
                    let k = pc as usize;
                    // Re-entering an empty loop body still takes its exit before
                    // the loop's other branch. Only branches and consuming states merge.
                    if !candidate || matches!(self.p[k], I::Mat(_) | I::Split(..)) {
                        if self.mark[k] == self.gen { continue; }
                        self.mark[k] = self.gen;
                    }
                    match self.p[pc as usize] {
                        I::Mat(_) => cur.push((pc, b, bad)),
                        I::Split(x, y) => {
                            let later = candidate && constrained == 0 && matches!(self.p[x as usize], I::Late(a) if !self.copied(a, s, i, b));
                            let (x, y) = if later { (y, x) } else { (x, y) };
                            st.push((y, bad, constrained)); st.push((x, bad, constrained));
                        }
                        I::Close(_, _, exit) if candidate && matches!(self.p[pc as usize + 1], I::Jmp(x) if self.mark[x as usize] == self.gen) => st.push((exit, bad, constrained)),
                        I::Jmp(x) => st.push((x, bad, constrained)),
                        I::Match => if (b < i || longer.is_empty() || !longer[b - from])
                            && best.is_none_or(|(a, e)| b < a || b == a && (i > e || constrained < priority)) {
                            best = Some((b, i)); failed = bad; priority = constrained;
                        },
                        I::At(A::Wl | A::Wr) if pass != Pass::Normal => st.push((pc + 1, bad, constrained)),
                        I::Late(a) if constrained == 0 => {
                            if self.copied(a, s, i, b) { st.push((pc + 1, bad, 0)); }
                            else if candidate { st.push((pc + 1, true, 0)); }
                        }
                        I::At(A::BeforeLf) if i < s.len() => {
                            if candidate && s[i] == b'\n' { st.push((pc + 1, true, pc + 1)); }
                        }
                        I::At(a) | I::Late(a) => if self.at(a, s, i, b) { st.push((pc + 1, bad, if constrained == 0 { pc + 1 } else { constrained })) }
                            else if matches!(self.grep, Grep::Word | Grep::NullableWord) && a == A::Wr && b < i && best.is_some() { disputed = Some(b); },
                        _ => st.push((pc + 1, bad, constrained)),
                    }
                }
            }
            if i >= s.len() || cur.is_empty() && best.is_some() || limit.is_some_and(|end| i >= end || cur.is_empty()) {
                if failed {
                    let (b, e) = best?;
                    if self.check != Recheck::Retry { return None; }
                    if self.sim(s, b, Pass::Verify(e)) == Some((b, e)) { return best; }
                    if b == s.len() { return None; }
                    i = b + decode(s, b, self.o.utf8).1;
                } else if let Some(start) = disputed {
                    let (b, e) = best?;
                    if b == e && self.grep == Grep::NullableWord && longer.is_empty() {
                        // Usually only a few bytes have to be revisited. Pay for
                        // a reverse pass once retries would cost a whole scan.
                        overlap += i - b;
                        if start == b && overlap < s.len() - from { i = b + decode(s, b, self.o.utf8).1; }
                        else { longer = self.nonempty(s, from); i = b; }
                    } else if from > 0 && b < e && e < s.len() {
                        if let Some(m) = self.shorter(s, from, b, s.len()) { return Some(m); }
                        i = b + decode(s, b, self.o.utf8).1;
                    } else { return best; }
                } else { return best; }
                best = None;
                failed = false;
                disputed = None;
                seeds.clear();
                continue;
            }
            let (c, n) = self.class_at(s, i);
            if limit.is_some_and(|end| i + n > end) { return best; }
            nxt.clear();
            for &(pc, b, bad) in &cur { if let I::Mat(m) = self.p[pc as usize] { if self.sigs[c][m as usize / 64] >> (m % 64) & 1 != 0 { nxt.push((pc + 1, b, bad)); } } }
            core::mem::swap(&mut seeds, &mut nxt);
            i += n;
        }
    }
    /// Walks paths from instruction `pc` at `from` in priority order, until one reaches the goal. Dead ends are remembered in
    /// `seen`, counted from `base`, unless there are back-references: then every path is tried.
    fn walk(&mut self, s: &[u8], pc: u32, from: usize, goal: Goal, mut caps: Vec<usize>, memo: Option<usize>, budget: &mut usize) -> Option<(usize, Vec<usize>)> {
        let mut seen = if memo.is_some() { core::mem::take(&mut self.seen) } else { vec![] };
        let base = memo.unwrap_or(0);
        let end = match goal { Goal::At(e) | Goal::First(e) => e, Goal::Longest => s.len() };
        let mut slots: Vec<(usize, Vec<usize>)> = vec![(NIL, vec![]); self.slots];
        let mut best: Option<(usize, Vec<usize>)> = None;
        let mut priority = Guard::Free;
        let mut blocked = false;
        let mut closed: Vec<Vec<(u32, bool)>> = if self.repeated != 0 { vec![vec![]; self.ngroup.min(9) + 1] } else { vec![] };
        let mut replay = false;
        let mut st = core::mem::take(&mut self.stack);
        st.clear();
        st.push(J::Go(pc, from, false, Guard::Free));
        'all: loop {
            let Some(j) = st.pop() else {
                if !replay || best.is_none() { break; }
                // A later alternative reached an earlier copy. Recheck with
                // the closing positions now known.
                replay = false; best = None; blocked = false;
                st.push(J::Go(pc, from, false, Guard::Free));
                continue;
            };
            let (mut pc, mut i, mut bad, mut guard) = match j {
                J::Go(p, i, bad, guard) => (p, i, bad, guard),
                J::Cap(k, v) => { caps[k as usize] = v; continue; }
                J::Slot(k, v) => { slots[k as usize] = v; continue; }
            };
            loop {
                if i + self.last as usize >= s.len() && !matches!(self.p[pc as usize], I::Match) { self.touched = true; }
                if memo.is_none() { if *budget == 0 { break 'all; } *budget -= 1; }
                match self.p[pc as usize] {
                    I::Mat(m) => {
                        if i >= end { break; }
                        let (c, n) = self.class_at(s, i);
                        if i + n > end || self.sigs[c][m as usize / 64] >> (m % 64) & 1 == 0 { break; }
                        if matches!(guard, Guard::Capture(_)) || guard == Guard::Multibyte && (n == 1 || matches!(self.mats[m as usize], Mat::Ch(_))) { break; }
                        i += n; pc += 1; guard = Guard::Free;
                    }
                    I::Split(a, b) => {
                        if let I::Mat(m) = self.p[a as usize] {
                            // The first choice can't start here.
                            if i >= end || s[i] < 128 && self.sigs[self.ascii[s[i] as usize] as usize][m as usize / 64] >> (m % 64) & 1 == 0 { pc = b; continue; }
                        }
                        // Every loop and every choice passes through here, so this is where dead ends are remembered.
                        if memo.is_some() {
                            let k = (i - base) * self.p.len() + pc as usize;
                            if seen[k / 64] >> (k % 64) & 1 != 0 { break; }
                            seen[k / 64] |= 1 << (k % 64);
                        }
                        st.push(J::Go(b, i, bad, guard));
                        pc = a;
                    }
                    I::Jmp(a) => pc = a,
                    I::Maybe(k) => {
                        if i == from && caps[k as usize] == NIL { st.push(J::Cap(k, NIL)); caps[k as usize] = i; }
                        pc += 1;
                    }
                    I::Save(mut k) => {
                        if guard == Guard::Capture(k) { guard = Guard::Multibyte; }
                        // A reference inside a repeated group sees its last completed capture.
                        if self.perl && self.back && k > 0 {
                            let start = (self.ngroup as u32 * 2 + 1) + k / 2;
                            if k % 2 == 0 { k = start; }
                            else { st.push(J::Cap(k - 1, caps[k as usize - 1])); caps[k as usize - 1] = caps[start as usize]; }
                        }
                        st.push(J::Cap(k, caps[k as usize]));
                        caps[k as usize] = if k % 2 == 1 && referenced(self.repeated, k / 2) {
                            // Only the earliest copy closing here can supply a back-reference.
                            let ends = &mut closed[k as usize / 2];
                            if ends.len() <= i - from { ends.resize(i - from + 1, (NONE, false)); }
                            let (first, empty) = &mut ends[i - from];
                            let order = if guard == Guard::Free { pc } else { MAX_PROG as u32 + pc };
                            if *first > order {
                                replay |= *first != NONE && best.is_some();
                                *first = order; *empty = false;
                            }
                            if *first < order { NIL } else { *empty |= caps[k as usize - 1] == i; i }
                        } else { i };
                        pc += 1;
                    }
                    I::Late(a) if guard == Guard::Free => {
                        if !self.copied(a, s, i, from) { if self.check == Recheck::Retry { break; } bad = true; }
                        pc += 1;
                    }
                    I::At(a) | I::MaybeAt(a, _) | I::Late(a) => {
                        if !self.at(a, s, i, from) {
                            if let I::MaybeAt(_, k) = self.p[pc as usize] {
                                if self.o.utf8 && i < end && s[i] >= 128 && caps[k as usize - 1] == i && self.copied(a, s, i, from) {
                                    guard = Guard::Capture(k); pc += 1; continue;
                                }
                            }
                            if self.grep == Grep::NullableWord && a == A::Wr && i > from {
                                blocked = true;
                                if best.as_ref().is_some_and(|b| b.0 == from) { best = None; }
                            }
                            break;
                        }
                        if guard == Guard::Free && !matches!(a, A::Wl | A::Wr) { guard = Guard::At(pc); }
                        pc += 1;
                    }
                    I::Back(..) | I::Match if matches!(guard, Guard::Capture(_) | Guard::Multibyte) => break,
                    I::Back(g, fold) => {
                        let (a, b) = (caps[g as usize * 2], caps[g as usize * 2 + 1]);
                        if b == NIL && a == i && !self.perl && closed.get(g as usize).and_then(|v| v.get(i - from)).is_none_or(|&(pc, empty)| pc == NONE || empty) {
                            bad = true; pc += 1; continue;
                        }
                        if b == NIL || a > b { break; }
                        let Some(n) = self.back_len(&s[a..b], &s[i..end], fold) else { break; };
                        i += n;
                        if n != 0 { guard = Guard::Free; }
                        pc += 1;
                    }
                    I::Open(k, keep) => { let old = core::mem::replace(&mut slots[k as usize], (i, if keep { caps.clone() } else { vec![] })); st.push(J::Slot(k, old)); pc += 1; }
                    I::Close(k, g, exit) => {
                        if slots[k as usize].0 != i { pc += 1; continue; }
                        if g > 0 && slots[k as usize].1[g as usize * 2 + 1] != NIL {
                            for c in 0..caps.len() { let v = slots[k as usize].1[c]; if caps[c] != v { st.push(J::Cap(c as u32, caps[c])); caps[c] = v; } }
                        }
                        pc = exit;
                    }
                    I::Sub(k, e) => {
                        let m = if let Sub::Behind(_, lo, hi) = k {
                            let (mut at, mut n) = (i, 0);
                            while at > 0 && n < hi {
                                at = self.before(s, at);
                                n += 1;
                            }
                            loop {
                                if n < lo { break None; }
                                let m = self.walk(s, pc + 1, at, Goal::At(i), caps.clone(), None, budget);
                                if m.is_some() || n == lo { break m; }
                                at += decode(s, at, self.o.utf8).1;
                                n -= 1;
                            }
                        } else {
                            let stop = if k == Sub::Atomic { end } else { s.len() };
                            self.walk(s, pc + 1, i, Goal::First(stop), caps.clone(), None, budget)
                        };
                        let neg = matches!(k, Sub::Ahead(true) | Sub::Behind(true, ..));
                        if m.is_some() == neg { break; }
                        if let Some((e, new)) = m { for c in 0..caps.len() { if caps[c] != new[c] { st.push(J::Cap(c as u32, caps[c])); caps[c] = new[c]; } } if k == Sub::Atomic { i = e; } }
                        pc = e;
                    }
                    I::Match | I::Fence => {
                        if blocked && i == from { break; }
                        if goal != Goal::Longest { if matches!(goal, Goal::First(_)) || i == end { best = Some((i, caps)); break 'all; } break; }
                        if best.as_ref().is_none_or(|b| i > b.0 || i == b.0 && (guard < priority || guard == priority && b.1.is_empty() && !bad)) {
                            priority = guard;
                            best = Some((i, if bad { vec![] } else { caps.clone() }));
                        }
                        break;
                    }
                }
            }
        }
        if memo.is_some() { self.seen = seen; }
        self.stack = st;
        best
    }
    fn back_len(&self, a: &[u8], b: &[u8], fold: bool) -> Option<usize> {
        if b.starts_with(a) { return Some(a.len()); }
        if !fold { return None; }
        if !self.o.utf8 { return a.eq_ignore_ascii_case(b.get(..a.len())?).then_some(a.len()); }
        let key = |c| if self.perl { crate::perl::fold(c) } else { loc::upper(c) };
        let (mut i, mut j) = (0, 0);
        while i < a.len() {
            if j == b.len() { return None; }
            let ((x, n), (y, m)) = (decode(a, i, true), decode(b, j, true));
            if key(x) != key(y) { return None; }
            i += n; j += m;
        }
        Some(j)
    }
    /// The bytes that a match can start with.
    fn firsts(&self) -> [bool; 256] {
        let mut f = [false; 256];
        let (mut st, mut done) = (vec![0u32], vec![false; self.p.len()]);
        while let Some(pc) = st.pop() {
            if core::mem::replace(&mut done[pc as usize], true) { continue; }
            match self.p[pc as usize] {
                I::Mat(m) => { for b in 0..128 { f[b] |= self.sigs[self.ascii[b] as usize][m as usize / 64] >> (m % 64) & 1 != 0; } if !matches!(self.mats[m as usize], Mat::Ch(c) if c < 128 && !self.o.icase) { f[128..].fill(true); } }
                I::Split(a, b) => st.extend([a, b]),
                I::Jmp(a) => st.push(a),
                I::Sub(k, e) => st.push(if k == Sub::Atomic { pc + 1 } else { e }),
                I::Match | I::Fence | I::Back(..) => return [true; 256],
                _ => st.push(pc + 1),
            }
        }
        f
    }
    /// Tries each start on the backtracker alone. A long text is looked at through a window, which grows if a path gets to its end.
    fn slow(&mut self, s: &[u8], mut from: usize) -> Option<(usize, usize, Vec<usize>)> {
        let mut budget = 50_000_000;
        let first = match &self.first { Some(f) => **f, None => { let f = self.firsts(); self.first = Some(Box::new(f)); f } };
        let mut w = 4096;
        let none = vec![NIL; 2 + self.ngroup * if self.perl && self.back { 3 } else { 2 }];
        'window: loop {
            let base = from;
            let mut e = (from + w).min(s.len());
            while self.o.utf8 && e < s.len() && s[e] & 0xC0 == 0x80 { e += 1; }
            let memo = if self.back { None } else { Some(base) };
            if memo.is_some() { self.seen.clear(); self.seen.resize(((e - base + 1) * self.p.len()).div_ceil(64), 0); }
            loop {
                while from < e && !first[s[from] as usize] { from += 1; }
                self.touched = false;
                let r = self.walk(&s[..e], 0, from, if self.perl { Goal::First(e) } else { Goal::Longest }, none.clone(), memo, &mut budget);
                if self.touched && e < s.len() { if from == base { w *= 8; } continue 'window; }
                if let Some((e, c)) = r {
                    if c.is_empty() { return None; } // No valid path to the longest candidate.
                    return Some((if c[0] == NIL { from } else { c[0] }, e, c));
                }
                if from >= s.len() || budget == 0 { self.spent = budget == 0; return None; }
                from += decode(s, from, self.o.utf8).1;
                if e < s.len() && from - base > w / 2 { continue 'window; }
            }
        }
    }
    /// Under -z glibc checks an internal newline when a consuming
    /// instruction carries the anchor. The record still ends only at NUL.
    fn record_anchors(&mut self) {
        for pc in 0..self.p.len() {
            match self.p[pc] {
                I::At(A::Bol) => self.p[pc] = I::At(A::AfterLf),
                I::Late(A::Bol) => self.p[pc] = I::Late(A::AfterLf),
                I::MaybeAt(A::Eol, k) => self.p[pc] = I::MaybeAt(A::End, k),
                I::At(A::Eol) => {
                    if self.ngroup == 0 {
                        let mut next = vec![];
                        self.bump();
                        self.close(pc as u32 + 1, false, false, &mut next, &mut vec![]);
                        if next.iter().any(|&k| matches!(self.p[k as usize], I::Mat(m) if self.hits(m as usize, 10))) { continue; }
                    } else if !self.back && !matches!(self.p[pc + 1], I::Match | I::Jmp(_)) && !matches!(self.p[pc + 1], I::Save(k) if k % 2 == 1) {
                        self.p[pc] = I::At(A::BeforeLf);
                        if self.check == Recheck::None { self.check = Recheck::Retry; }
                        continue;
                    }
                    self.p[pc] = I::At(A::End);
                }
                _ => {}
            }
        }
        self.lines();
    }
    /// Lets ^ and $ match at the lines within a text.
    pub fn lines(&mut self) { self.multi = true; self.word = true; self.need = None; }
    /// Lets $ match before a line end that is the text's last character, too.
    pub fn last(&mut self) { self.last = true; self.word = true; self.need = None; }
    /// The text it matches, if that's all it matches.
    pub fn plain(&self) -> Option<Vec<u8>> { self.need.as_ref().and_then(|n| n.plain()) }
    /// Start and end of the first match at or after `from`.
    pub fn find(&mut self, s: &[u8], from: usize) -> Option<(usize, usize)> {
        if let Some(l) = &self.lit { return crate::rt::memmem(&s[from..], l).map(|k| (from + k, from + k + l.len())); }
        if self.back || self.perl {
            // After a broken byte PCRE sees a fresh subject, but not a line start.
            let mut i = from;
            while i < s.len() && self.skip_byte(s[i]) { i += 1; }
            self.subject = if i > from { i } else { 0 };
            return self.slow(s, i).map(|m| (m.0, m.1));
        }
        if self.keywords() { self.subject = from; }
        if self.check != Recheck::None {
            // Reconstruct the first path to the longest match before checking -w.
            let mut at = from;
            loop {
                let (a, b) = self.sim(s, at, Pass::Candidate)?;
                if !matches!(self.grep, Grep::Word | Grep::NullableWord) { return Some((a, b)); }
                if self.at(A::Wl, s, a, a) {
                    if self.at(A::Wr, s, b, a) { return Some((a, b)); }
                    if let Some(m) = self.shorter(s, from, a, b.saturating_sub(from + 1)) { return Some(m); }
                }
                if a == s.len() { return None; }
                at = a + decode(s, a, self.o.utf8).1;
            }
        }
        if self.word { return self.sim(s, from, Pass::Normal); }
        match self.dfa(s, from) { Ok(r) => r, Err(from) => { self.d.flushes = 0; self.sim(s, from, Pass::Normal) } }
    }
    pub fn exec(&mut self, s: &[u8]) -> Option<Caps> { self.exec_at(s, 0) }
    /// The first match at or after `from`, and its groups.
    pub fn exec_at(&mut self, s: &[u8], from: usize) -> Option<Caps> {
        let (a, e, caps) = if self.back || self.perl { self.slow(s, from)? } else {
            let (a, e) = self.find(s, from)?;
            if self.ngroup == 0 { return Some(vec![Some((a, e))]); }
            self.seen.clear();
            self.seen.resize(((e - a + 1) * self.p.len()).div_ceil(64), 0);
            let none = vec![NIL; (self.ngroup + 1) * 2];
            match self.walk(s, 0, a, Goal::At(e), none.clone(), Some(a), &mut 0) { Some((_, c)) => (a, e, c), None => (a, e, none) }
        };
        let mut r = Caps::with_capacity(self.ngroup + 1);
        r.push(Some((a, e)));
        for g in 1..=self.ngroup { let (x, y) = (caps[g * 2], caps[g * 2 + 1]); r.push(if x == NIL || y == NIL || y < x { None } else { Some((x, y)) }); }
        Some(r)
    }
}
const NIL: usize = usize::MAX;
