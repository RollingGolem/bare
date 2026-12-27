// POSIX extended regular expressions with glibc's results: the leftmost-longest match, with groups set by the
// first path (in pattern order, loops greedy) that reaches its end. A lazily built DFA over character classes finds
// the match; a memoized backtracker fills in groups; a thread simulation covers word assertions and long scans.
use crate::prelude::*;
use crate::locale::{self as loc, decode, Coll};

#[derive(PartialEq, Clone)]
enum El { R(u32, u32), Class(u8), Eq(u32) }
#[derive(PartialEq, Clone)]
struct Set { neg: bool, els: Vec<El>, ascii: u128 }
#[derive(PartialEq, Clone)]
enum Mat { Ch(u32), Any, Set(Box<Set>) }
#[derive(Clone)]
enum Node { Empty, Mat(u32), Cat(Vec<Node>), Alt(Vec<Node>), Group(u32, Box<Node>), Rep(Box<Node>, u32, u32), At(A), Back(u32) }
#[derive(Clone, Copy, PartialEq)]
enum A { Bol, Eol, Wb, Nwb, Ws, We }
#[derive(Clone, Copy)]
enum I { Mat(u32), Split(u32, u32), Jmp(u32), Save(u32), At(A), Back(u32), Open(u32), Close(u32, u32, u32), Match }
const INF: u32 = u32::MAX;
const MAX_PROG: usize = 1 << 20;
#[derive(Clone, Copy, PartialEq)]
pub struct Mode { pub utf8: bool, pub coll: Coll, pub icase: bool }
impl Mode {
    /// The form in which characters are compared.
    fn up(self, c: u32) -> u32 { if self.icase && (c < 128 || self.utf8) { loc::upper(c) } else { c } }
}

struct Parser<'a> { s: &'a [u8], i: usize, o: Mode, mats: Vec<Mat>, ngroup: u32, done: u64, depth: u32 }
type R<T> = Result<T, ()>;
impl Parser<'_> {
    fn peek(&self) -> Option<u8> { self.s.get(self.i).copied() }
    fn up(&self, c: u32) -> u32 { self.o.up(c) }
    fn mat(&mut self, m: Mat) -> Node {
        let k = self.mats.iter().position(|x| *x == m).unwrap_or_else(|| { self.mats.push(m); self.mats.len() - 1 });
        Node::Mat(k as u32)
    }
    fn ch(&mut self) -> Node { let (c, n) = decode(self.s, self.i, self.o.utf8); self.i += n; let c = self.up(c); self.mat(Mat::Ch(c)) }
    fn alt(&mut self) -> R<Node> {
        // A back-reference only sees groups finished in its own branch or before the alternation.
        let before = self.done;
        let mut all = before;
        let mut v = vec![];
        loop {
            self.done = before;
            v.push(self.cat()?);
            all |= self.done;
            if self.peek() != Some(b'|') { break; }
            self.i += 1;
        }
        self.done = all;
        Ok(if v.len() == 1 { v.pop().unwrap() } else { Node::Alt(v) })
    }
    fn cat(&mut self) -> R<Node> {
        let mut v = vec![];
        while let Some(c) = self.peek() {
            if c == b'|' || c == b')' && self.depth > 0 { break; }
            let a = self.atom()?;
            let a = if let Node::At(_) = a { if matches!(self.peek(), Some(b'*' | b'+' | b'?' | b'{')) { return Err(()); } a } else { self.reps(a)? };
            v.push(a);
        }
        Ok(match v.len() { 0 => Node::Empty, 1 => v.pop().unwrap(), _ => Node::Cat(v) })
    }
    fn atom(&mut self) -> R<Node> {
        let c = self.s[self.i];
        match c {
            b'*' | b'+' | b'?' | b'{' => Err(()),
            b'^' => { self.i += 1; Ok(Node::At(A::Bol)) }
            b'$' => { self.i += 1; Ok(Node::At(A::Eol)) }
            b'.' => { self.i += 1; Ok(self.mat(Mat::Any)) }
            b'[' => { self.i += 1; self.bracket() }
            b'(' => {
                self.i += 1;
                self.ngroup += 1;
                let n = self.ngroup;
                self.depth += 1;
                if self.depth > 200 { return Err(()); }
                let a = self.alt()?;
                if self.peek() != Some(b')') { return Err(()); }
                self.i += 1;
                self.depth -= 1;
                if n < 10 { self.done |= 1 << n; }
                Ok(Node::Group(n, Box::new(a)))
            }
            b'\\' => {
                self.i += 1;
                let Some(c) = self.peek() else { return Err(()) };
                let cls = |k: &[u8], neg| { let mut e = vec![El::Class(loc::class(k).unwrap())]; if k == b"alnum" { let r = loc::rank(b'_' as u32, self.o.coll).unwrap(); e.push(El::R(r, r)); } (e, neg) };
                let (els, neg) = match c {
                    b'1'..=b'9' => { let n = c - b'0'; if self.done >> n & 1 == 0 { return Err(()); } self.i += 1; return Ok(Node::Back(n as u32)); }
                    b'b' => { self.i += 1; return Ok(Node::At(A::Wb)); }
                    b'B' => { self.i += 1; return Ok(Node::At(A::Nwb)); }
                    b'<' => { self.i += 1; return Ok(Node::At(A::Ws)); }
                    b'>' => { self.i += 1; return Ok(Node::At(A::We)); }
                    b'`' => { self.i += 1; return Ok(Node::At(A::Bol)); }
                    b'\'' => { self.i += 1; return Ok(Node::At(A::Eol)); }
                    b'w' => cls(b"alnum", false), b'W' => cls(b"alnum", true), b's' => cls(b"space", false), b'S' => cls(b"space", true),
                    _ => return Ok(self.ch()),
                };
                self.i += 1;
                Ok(self.set(neg, els))
            }
            _ => Ok(self.ch()),
        }
    }
    fn set(&mut self, neg: bool, els: Vec<El>) -> Node {
        let mut s = Set { neg, els, ascii: 0 };
        for c in 0..128 { if s.test(c, self.o) { s.ascii |= 1 << c; } }
        self.mat(Mat::Set(Box::new(s)))
    }
    fn reps(&mut self, mut a: Node) -> R<Node> {
        loop {
            let (lo, hi) = match self.peek() {
                Some(b'*') => (0, INF), Some(b'+') => (1, INF), Some(b'?') => (0, 1),
                Some(b'{') => {
                    let num = |p: &mut Self| { let st = p.i; let mut n = 0u32; while let Some(c @ b'0'..=b'9') = p.peek() { n = (n * 10 + (c - b'0') as u32).min(99999); p.i += 1; } if p.i > st { Some(n) } else { None } };
                    self.i += 1;
                    let lo = num(self);
                    let hi = if self.peek() == Some(b',') { self.i += 1; num(self).unwrap_or(INF) } else { lo.ok_or(())? };
                    if self.peek() != Some(b'}') { return Err(()); }
                    let lo = lo.unwrap_or(0);
                    if lo > hi || lo > 32767 || hi != INF && hi > 32767 { return Err(()); }
                    (lo, hi)
                }
                _ => return Ok(a),
            };
            self.i += 1;
            a = Node::Rep(Box::new(a), lo, hi);
        }
    }
    /// One bracket item: a character, or a [: :], [. .] or [= =] name.
    fn item(&mut self) -> R<(u8, u32)> {
        if self.i >= self.s.len() { return Err(()); }
        if let (b'[', Some(&k @ (b':' | b'.' | b'='))) = (self.s[self.i], self.s.get(self.i + 1)) {
            let st = self.i + 2;
            let Some(n) = crate::rt::memmem(&self.s[st..], &[k, b']']) else { return Err(()) };
            let name = &self.s[st..st + n];
            self.i = st + n + 2;
            if k == b':' { return Ok((b':', loc::class(name).ok_or(())? as u32)); }
            if name.is_empty() { return Err(()); }
            let (c, l) = decode(name, 0, self.o.utf8);
            // glibc only knows single-byte names here, plus any character as [= =] where there are collation tables.
            if l != name.len() || l > 1 && (k == b'.' || self.o.coll == Coll::Code) { return Err(()); }
            return Ok((k, self.up(c)));
        }
        let (c, n) = decode(self.s, self.i, self.o.utf8);
        self.i += n;
        Ok((0, self.up(c)))
    }
    fn bracket(&mut self) -> R<Node> {
        let neg = self.peek() == Some(b'^');
        if neg { self.i += 1; }
        let first = self.i;
        let mut els = vec![];
        loop {
            match self.peek() { None => return Err(()), Some(b']') if self.i > first => { self.i += 1; break; } _ => {} }
            let (k, c) = self.item()?;
            let range = self.peek() == Some(b'-') && self.s.get(self.i + 1).map_or(false, |&c| c != b']');
            if range {
                self.i += 1;
                if matches!(k, b':' | b'=') { return Err(()); }
                let (k2, d) = self.item()?;
                if matches!(k2, b':' | b'=') { return Err(()); }
                // glibc places [. .] endpoints before everything else, and has no order for non-ASCII characters in C.UTF-8.
                let rank = |k: u8, c: u32| match self.o.coll { Coll::Iso if k == b'.' => Some(0), Coll::Code if self.o.utf8 && c > 127 => None, o => loc::rank(c, o) };
                let (a, b) = (rank(k, c).ok_or(())?, rank(k2, d).ok_or(())?);
                if a > b { return Err(()); }
                els.push(El::R(a, b));
                // Another "-" can only end the list.
                if self.peek() == Some(b'-') && self.s.get(self.i + 1).map_or(false, |&c| c != b']') { return Err(()); }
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
impl Set {
    fn test(&self, c: u32, o: Mode) -> bool {
        // Bytes that aren't characters match nothing but themselves.
        if o.utf8 && (0xDC80..0xDD00).contains(&c) { return false; }
        let r = loc::rank(c, o.coll).unwrap_or(c | 1 << 31);
        let up = o.up(c);
        let r = if up != c { loc::rank(up, o.coll).unwrap_or(up | 1 << 31) } else { r };
        self.els.iter().any(|e| match *e { El::R(a, b) => a <= r && r <= b, El::Class(k) => (c < 128 || o.utf8) && loc::is(k, c), El::Eq(x) => loc::same_primary(x, up, o.coll) }) != self.neg
    }
}
fn nullable(n: &Node) -> bool {
    match n {
        Node::Empty | Node::At(_) | Node::Back(_) => true, Node::Mat(_) => false, Node::Cat(v) => v.iter().all(nullable), Node::Alt(v) => v.iter().any(nullable),
        Node::Group(_, a) => nullable(a), Node::Rep(a, lo, _) => *lo == 0 || nullable(a),
    }
}
struct Gen { p: Vec<I>, slots: u32 }
impl Gen {
    fn put(&mut self, i: I) -> R<u32> { if self.p.len() >= MAX_PROG { return Err(()); } self.p.push(i); Ok(self.p.len() as u32 - 1) }
    /// An optional or repeated body. An empty pass ends the loop; `keep` then restores the groups of the pass before.
    fn body(&mut self, a: &Node, keep: bool) -> R<Option<u32>> {
        if !nullable(a) { self.gen(a)?; return Ok(None); }
        let g = match a { Node::Group(g, _) if keep => *g, _ => 0 };
        let s = self.slots;
        self.slots += 1;
        self.put(I::Open(s))?;
        self.gen(a)?;
        Ok(Some(self.put(I::Close(s, g, 0))?))
    }
    fn close(&mut self, c: Option<u32>, to: u32) { if let Some(c) = c { if let I::Close(s, g, _) = self.p[c as usize] { self.p[c as usize] = I::Close(s, g, to); } } }
    fn gen(&mut self, n: &Node) -> R<()> {
        match n {
            Node::Empty => {}
            Node::Mat(m) => { self.put(I::Mat(*m))?; }
            Node::At(a) => { self.put(I::At(*a))?; }
            Node::Back(g) => { self.put(I::Back(*g))?; }
            Node::Cat(v) => for a in v { self.gen(a)?; },
            Node::Group(g, a) => { self.put(I::Save(g * 2))?; self.gen(a)?; self.put(I::Save(g * 2 + 1))?; }
            Node::Alt(v) => {
                let mut ends = vec![];
                for (i, a) in v.iter().enumerate() {
                    if i + 1 == v.len() { self.gen(a)?; break; }
                    let s = self.put(I::Jmp(0))?;
                    self.gen(a)?;
                    ends.push(self.put(I::Jmp(0))?);
                    self.p[s as usize] = I::Split(s + 1, self.p.len() as u32);
                }
                let e = self.p.len() as u32;
                for j in ends { self.p[j as usize] = I::Jmp(e); }
            }
            Node::Rep(a, lo, hi) => {
                for k in 0..*lo {
                    // glibc treats all passes but the first of an open-ended repeat alike.
                    if k == 0 || *hi != INF { self.gen(a)?; } else { let c = self.body(a, true)?; let e = self.p.len() as u32; self.close(c, e); }
                }
                if *hi == INF {
                    let s = self.put(I::Jmp(0))?;
                    let c = self.body(a, true)?;
                    self.put(I::Jmp(s))?;
                    let e = self.p.len() as u32;
                    self.p[s as usize] = I::Split(s + 1, e);
                    self.close(c, e);
                } else {
                    let mut fix = vec![];
                    for _ in *lo..*hi { let s = self.put(I::Jmp(0))?; fix.push((s, self.body(a, false)?)); }
                    let e = self.p.len() as u32;
                    for (s, c) in fix { self.p[s as usize] = I::Split(s + 1, e); self.close(c, e); }
                }
            }
        }
        Ok(())
    }
}

const DEAD: u32 = 0;
const NONE: u32 = u32::MAX;
#[derive(Clone)]
struct State { pcs: Box<[u32]>, acc: bool, end: bool }
struct Dfa { states: Vec<State>, trans: Vec<u32>, width: usize, index: alloc::collections::BTreeMap<(Box<[u32]>, bool, bool), u32>, start: [u32; 2], held: usize, flushes: u32 }
pub struct Regex {
    p: Vec<I>, mats: Vec<Mat>, o: Mode, pub ngroup: usize, slots: usize, word: bool, back: bool,
    ascii: [u16; 128], sigs: Vec<Box<[u64]>>, cache: Vec<(u32, u16)>, d: Dfa, mark: Vec<u32>, gen: u32, seen: Vec<u64>, stack: Vec<J>, sig: Vec<u64>,
}
enum J { Go(u32, usize), Cap(u32, usize), Slot(u32, (usize, Vec<usize>)) }
pub type Caps = Vec<Option<(usize, usize)>>;

impl Regex {
    pub fn new(p: &[u8], o: Mode) -> Option<Regex> {
        let mut x = Parser { s: p, i: 0, o, mats: vec![], ngroup: 0, done: 0, depth: 0 };
        let n = x.alt().ok()?;
        let mut g = Gen { p: vec![], slots: 0 };
        g.gen(&n).ok()?;
        g.put(I::Match).ok()?;
        let word = g.p.iter().any(|i| matches!(i, I::At(a) if !matches!(a, A::Bol | A::Eol)));
        let back = g.p.iter().any(|i| matches!(i, I::Back(_)));
        let mark = vec![0; g.p.len()];
        let mut r = Regex { p: g.p, mats: x.mats, o, ngroup: x.ngroup as usize, slots: g.slots as usize, word, back, ascii: [0; 128], sigs: vec![], cache: vec![], mark, gen: 0, seen: vec![], stack: vec![], sig: vec![],
            d: Dfa { states: vec![], trans: vec![], width: 0, index: Default::default(), start: [NONE; 2], held: 0, flushes: 0 } };
        r.classify_ascii();
        r.d.width = (r.sigs.len() + 8).next_power_of_two();
        r.flush();
        Some(r)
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
    fn hits(&self, m: usize, c: u32) -> bool {
        match &self.mats[m] {
            Mat::Ch(x) => *x == self.o.up(c),
            Mat::Any => !(self.o.utf8 && (0xDC80..0xDD00).contains(&c)),
            Mat::Set(s) => if c < 128 { s.ascii >> c & 1 != 0 } else { s.test(c, self.o) },
        }
    }
    /// classify for every ASCII character, setting bits matcher by matcher.
    fn classify_ascii(&mut self) {
        let w = self.mats.len() / 64 + 1;
        let mut t = vec![0u64; 128 * w];
        for (m, x) in self.mats.iter().enumerate() {
            let mut set = match x { Mat::Set(s) => s.ascii, Mat::Any => u128::MAX, Mat::Ch(c) if self.o.icase => (0..128).filter(|&k| self.o.up(k) == *c).fold(0, |s, k| s | 1 << k), Mat::Ch(c) => if *c < 128 { 1 << c } else { 0 } };
            while set != 0 { t[set.trailing_zeros() as usize * w + m / 64] |= 1 << (m % 64); set &= set - 1; }
        }
        for c in 0..128 {
            let sig = &t[c * w..][..w];
            if c > 0 && sig == &t[(c - 1) * w..][..w] { self.ascii[c] = self.ascii[c - 1]; continue; }
            self.ascii[c] = self.sigs.iter().position(|s| **s == *sig).unwrap_or_else(|| { self.sigs.push(sig.into()); self.sigs.len() - 1 }) as u16;
        }
    }
    /// The class of a character: which of the pattern's matchers accept it.
    fn classify(&mut self, c: u32) -> u16 {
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
                I::At(A::Bol) => if bol { st.push(pc + 1) },
                I::At(A::Eol) => if eol { st.push(pc + 1) },
                I::At(_) | I::Back(_) => {}
                I::Save(_) | I::Open(_) | I::Close(..) => st.push(pc + 1),
            }
        }
        acc
    }
    fn bump(&mut self) { self.gen = self.gen.wrapping_add(1); if self.gen == 0 { self.mark.fill(0); self.gen = 1; } }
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
    fn dfa(&mut self, s: &[u8]) -> Result<Option<(usize, usize)>, usize> {
        let mut steps = 0usize;
        let mut from = 0;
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
    fn at(&self, a: A, s: &[u8], i: usize) -> bool {
        let word = |c: u32| c == b'_' as u32 || (c < 128 || self.o.utf8) && loc::is(loc::ALNUM, c);
        let prev = || { if i == 0 { return false; } let mut k = i - 1; if self.o.utf8 { while k > 0 && i - k < 4 && s[k] & 0xC0 == 0x80 { k -= 1; } if k + decode(s, k, true).1 != i { k = i - 1; } } word(decode(s, k, self.o.utf8).0) };
        let next = || i < s.len() && word(decode(s, i, self.o.utf8).0);
        match a { A::Bol => i == 0, A::Eol => i == s.len(), A::Wb => prev() != next(), A::Nwb => prev() == next(), A::Ws => !prev() && next(), A::We => prev() && !next() }
    }
    /// Thread simulation: linear in the text however the pattern behaves. Threads stay ordered by start.
    fn sim(&mut self, s: &[u8], from: usize) -> Option<(usize, usize)> {
        let (mut cur, mut nxt): (Vec<(u32, usize)>, Vec<(u32, usize)>) = (vec![], vec![]);
        let mut best: Option<(usize, usize)> = None;
        let mut st = vec![];
        let mut i = from;
        let mut seeds: Vec<(u32, usize)> = vec![];
        loop {
            self.bump();
            cur.clear();
            if best.is_none() { seeds.push((0, i)); }
            for &(pc, b) in &seeds {
                if best.map_or(false, |x| b > x.0) { break; }
                st.push(pc);
                while let Some(pc) = st.pop() {
                    if self.mark[pc as usize] == self.gen { continue; }
                    self.mark[pc as usize] = self.gen;
                    match self.p[pc as usize] {
                        I::Mat(_) => cur.push((pc, b)),
                        I::Split(x, y) => { st.push(y); st.push(x); }
                        I::Jmp(x) => st.push(x),
                        I::Match => if best.map_or(true, |x| b <= x.0) { best = Some((b, i)); },
                        I::At(a) => if self.at(a, s, i) { st.push(pc + 1) },
                        _ => st.push(pc + 1),
                    }
                }
            }
            if i >= s.len() || cur.is_empty() && best.is_some() { return best; }
            let (c, n) = self.class_at(s, i);
            nxt.clear();
            for &(pc, b) in &cur { if let I::Mat(m) = self.p[pc as usize] { if self.sigs[c][m as usize / 64] >> (m % 64) & 1 != 0 { nxt.push((pc + 1, b)); } } }
            core::mem::swap(&mut seeds, &mut nxt);
            i += n;
        }
    }
    /// Walks paths from `from` in priority order. With `to`, the first one ending there wins and dead ends are remembered;
    /// without (back-references), every path is tried and the longest kept.
    fn walk(&mut self, s: &[u8], from: usize, to: Option<usize>, budget: &mut usize) -> Option<(usize, Vec<usize>)> {
        let span = to.map_or(0, |t| t - from + 1);
        let mut seen = core::mem::take(&mut self.seen);
        seen.clear();
        if to.is_some() { seen.resize((span * self.p.len()).div_ceil(64), 0); }
        let end = to.unwrap_or(s.len());
        let mut caps = vec![NIL; (self.ngroup + 1) * 2];
        let mut slots: Vec<(usize, Vec<usize>)> = vec![(NIL, vec![]); self.slots];
        let mut best: Option<(usize, Vec<usize>)> = None;
        let mut st = core::mem::take(&mut self.stack);
        st.clear();
        st.push(J::Go(0, from));
        'all: while let Some(j) = st.pop() {
            let (mut pc, mut i) = match j {
                J::Go(p, i) => (p, i),
                J::Cap(k, v) => { caps[k as usize] = v; continue; }
                J::Slot(k, v) => { slots[k as usize] = v; continue; }
            };
            loop {
                if to.is_none() { if *budget == 0 { break 'all; } *budget -= 1; }
                match self.p[pc as usize] {
                    I::Mat(m) => { if i >= end { break; } let (c, n) = self.class_at(s, i); if self.sigs[c][m as usize / 64] >> (m % 64) & 1 == 0 { break; } i += n; pc += 1; }
                    I::Split(a, b) => {
                        if let I::Mat(m) = self.p[a as usize] {
                            // The first choice can't start here.
                            if i >= end || s[i] < 128 && self.sigs[self.ascii[s[i] as usize] as usize][m as usize / 64] >> (m % 64) & 1 == 0 { pc = b; continue; }
                        }
                        // Every loop and every choice passes through here, so this is where dead ends are remembered.
                        if to.is_some() {
                            let k = (i - from) * self.p.len() + pc as usize;
                            if seen[k / 64] >> (k % 64) & 1 != 0 { break; }
                            seen[k / 64] |= 1 << (k % 64);
                        }
                        st.push(J::Go(b, i));
                        pc = a;
                    }
                    I::Jmp(a) => pc = a,
                    I::Save(k) => { st.push(J::Cap(k, caps[k as usize])); caps[k as usize] = i; pc += 1; }
                    I::At(a) => { if !self.at(a, s, i) { break; } pc += 1; }
                    I::Back(g) => {
                        let (a, b) = (caps[g as usize * 2], caps[g as usize * 2 + 1]);
                        if a == NIL || b == NIL || i + (b - a) > s.len() || !self.same(&s[a..b], &s[i..i + b - a]) { break; }
                        i += b - a;
                        pc += 1;
                    }
                    I::Open(k) => { let old = core::mem::replace(&mut slots[k as usize], (i, caps.clone())); st.push(J::Slot(k, old)); pc += 1; }
                    I::Close(k, g, exit) => {
                        if slots[k as usize].0 != i { pc += 1; continue; }
                        if g > 0 && slots[k as usize].1[g as usize * 2 + 1] != NIL {
                            for c in 0..caps.len() { let v = slots[k as usize].1[c]; if caps[c] != v { st.push(J::Cap(c as u32, caps[c])); caps[c] = v; } }
                        }
                        pc = exit;
                    }
                    I::Match => {
                        if to.is_some() { if to == Some(i) { best = Some((i, caps)); break 'all; } break; }
                        if best.as_ref().map_or(true, |b| i > b.0) { best = Some((i, caps.clone())); }
                        break;
                    }
                }
            }
        }
        self.seen = seen;
        self.stack = st;
        best
    }
    fn same(&self, a: &[u8], b: &[u8]) -> bool {
        if a == b { return true; }
        if !self.o.icase { return false; }
        let mut i = 0;
        while i < a.len() { let ((x, n), (y, m)) = (decode(a, i, self.o.utf8), decode(b, i, self.o.utf8)); if n != m || loc::upper(x) != loc::upper(y) { return false; } i += n; }
        true
    }
    pub fn exec(&mut self, s: &[u8]) -> Option<Caps> {
        let mut none = usize::MAX;
        let (a, e, caps) = if self.back {
            let mut budget = 50_000_000;
            let mut from = 0;
            loop {
                if let Some((e, c)) = self.walk(s, from, None, &mut budget) { break (from, e, c); }
                if from >= s.len() { return None; }
                from += decode(s, from, self.o.utf8).1;
            }
        } else {
            let (a, e) = if self.word { self.sim(s, 0) } else { match self.dfa(s) { Ok(r) => r, Err(from) => { self.d.flushes = 0; self.sim(s, from) } } }?;
            if self.ngroup == 0 { return Some(vec![Some((a, e))]); }
            match self.walk(s, a, Some(e), &mut none) { Some((_, c)) => (a, e, c), None => (a, e, vec![NIL; (self.ngroup + 1) * 2]) }
        };
        let mut r = Caps::with_capacity(self.ngroup + 1);
        r.push(Some((a, e)));
        for g in 1..=self.ngroup { let (x, y) = (caps[g * 2], caps[g * 2 + 1]); r.push(if x == NIL || y == NIL || y < x { None } else { Some((x, y)) }); }
        Some(r)
    }
}
const NIL: usize = usize::MAX;
