// From text to a tree. What ours doesn't know ends here, before anything has run.
use crate::prelude::*;
use crate::{over, val::*};
use alloc::rc::Rc as Arc;

pub enum E {
    Const(V), /** Which use of a name: see Parser::uses. */ Name(u32), Tuple(Vec<E>), List(Vec<E>), Set(Vec<E>, P), Dict(Vec<(Option<E>, E)>, P), /** What can fail also knows where it is. */ Bin(Op, Box<E>, Box<E>, P), /** -, + or ~ */ Neg(Box<E>, u8, P), Not(Box<E>), And(Box<E>, Box<E>), Or(Box<E>, Box<E>),
    Cmp(Box<E>, Vec<(Op, E)>, P), If(Box<E>, Box<E>, Box<E>), Attr(Box<E>, u32, P), Sub(Box<E>, Box<E>, P), Slice(Box<[Option<E>; 3]>), Call(Box<E>, Vec<E>, Vec<(Option<u32>, E)>, P), Lambda(Arc<Def>),
    /** What it makes, its parts (a dict has two), where they are, and its loops. 3: what a function goes through at once. */ Comp(u8, Vec<E>, Vec<Loop>, P), /** A generator, as a function of the first thing it goes through. */ Gen(Arc<Def>, Box<E>, P), /** That thing. */ First, Text(Vec<Piece>), Star(Box<E>), Put(Box<E>, Box<E>), Yield(Option<Box<E>>, /** from */ bool, P), /** Has to be a file; None: a block with one ended. */ File(Box<E>),
}
pub enum Piece { Lit(Vec<u8>), /** r, s or 0, and a format of its own. */ Val(E, u8, Vec<Piece>, P) }
/// A place in the script: from one byte to another.
pub type P = (u32, u32);
/// for a in b if ...: and where a and b are. Start: what is to blame if b isn't for this.
pub struct Loop { pub to: E, pub of: E, pub ifs: Vec<E>, pub at: P, pub from: P, pub start: P }
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op { Add, Sub, Mul, Div, Floor, Mod, Pow, And, Or, Xor, Shl, Shr, Eq, Ne, Lt, Le, Gt, Ge, In, NotIn, Is, IsNot }
pub enum S { Expr(E), Assign(Vec<(E, P)>, E), Aug(E, Op, E, P), If(E, Vec<S>, Vec<S>), For(Box<Loop>, Vec<S>, Vec<S>), While(E, Vec<S>, Vec<S>), Def(E, Arc<Def>), /** Its body is a function whose variables end up in the class. */ Class(E, Option<E>, Arc<Def>, P), Return(Option<E>), Break, Continue, Import(E, V), Assert(E, Option<E>, P), Del(E, P), Block(Vec<S>), Raise(Option<E>, Option<E>, P), Try(Vec<S>, Vec<Except>, Vec<S>, Vec<S>) }
pub struct Except { pub kind: Option<(E, P)>, pub name: Option<E>, pub body: Vec<S> }
pub struct Def { /** MAX for a lambda */ pub name: u32, /** Slots 0.. are the parameters: name, and whether it has a default. */ pub params: Vec<(u32, bool)>, pub defaults: Vec<E>, pub only: usize, pub star: Option<u32>, pub kw: Option<u32>, pub scope: usize, pub body: Vec<S>, pub gen: bool }
pub const BUILTIN: u32 = u32::MAX;

#[derive(Clone, PartialEq)]
enum T { Name(u32), Num(Vec<u8>), Quote { raw: bool, bytes: bool, f: bool, q: u8, long: bool }, Op(&'static str), New, In, Out, End }
pub struct Scope { pub up: usize, /** The function whose slots it uses. */ pub owner: usize, pub vars: Vec<(u32, u32)>, globals: Vec<u32>, outer: Vec<u32>, pub n: u32, pub class: bool, gen: bool }
pub struct Parser { s: &'static [u8], i: usize, t: T, at: usize, /** Where the last one ended. */ end: usize, /** The last brackets around something, and where that is. */ paren: (usize, usize, P), /** Where the last statement ended; how many names there were at the last := */ last: usize, puts: usize, depth: usize, indents: Vec<usize>, out: usize, fresh: bool, syms: Vec<&'static [u8]>, scopes: Vec<Scope>, cur: usize, uses: Vec<(usize, u32)>, spots: Vec<P>, mods: Vec<&'static [u8]>, /** Names of modules here, the parts of them that are used, and other attributes, with those that the script makes itself. */ imports: Vec<(u32, Mo)>, parts: Vec<(u32, u32, Option<u32>)>, attrs: Vec<u32>, own: Vec<u32> }
/// For each use of a name the function that it was in, the one whose variable it is, and which.
pub struct Tree { pub body: Vec<S>, pub at: Vec<(u32, u32, u32)>, pub spots: Vec<P>, pub scopes: Vec<Scope>, pub syms: Vec<&'static [u8]>, pub mods: Vec<&'static [u8]> }
static WORDS: &[&str] = &["if", "else", "elif", "for", "while", "def", "return", "in", "not", "and", "or", "is", "import", "from", "as", "pass", "break", "continue", "lambda", "global", "assert", "del", "try", "except", "finally", "with", "raise", "class", "yield", "async", "await", "nonlocal", "None", "True", "False"];
static OPS: &[&str] = &["**=", "//=", ">>=", "<<=", "**", "//", ">>", "<<", "<=", ">=", "==", "!=", "->", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", ":=", "+", "-", "*", "/", "%", "&", "|", "^", "~", "<", ">", "(", ")", "[", "]", "{", "}", ",", ":", ".", ";", "=", "!"];

pub fn parse(s: &'static [u8]) -> Tree {
    let syms = KNOWN.iter().map(|k| match *k { "match_" => "match", "type_" => "type", k => k }.as_bytes()).collect();
    let mut p = Parser { s, i: if s.starts_with(b"\xEF\xBB\xBF") { over("a byte order mark") } else { 0 }, t: T::New, at: 0, end: 0, paren: (0, 0, (0, 0)), last: 0, puts: 0, depth: 0, indents: vec![0], out: 0, fresh: true, syms, scopes: vec![Scope { up: 0, owner: 0, vars: vec![], globals: vec![], outer: vec![], n: 0, class: false, gen: false }], cur: 0, uses: vec![], spots: vec![], mods: vec![], imports: vec![], parts: vec![], attrs: vec![], own: vec![] };
    p.next();
    let mut body = vec![];
    while p.t != T::End { p.stmt(&mut body); }
    p.check();
    let at = p.uses.iter().map(|u| { let (o, v) = p.place(u.0, u.1); (p.scopes[u.0].owner as u32, o, v) }).collect();
    Tree { body, at, spots: p.spots, scopes: p.scopes, syms: p.syms, mods: p.mods }
}
impl Parser {
    /// What ours doesn't know should show before anything runs.
    fn check(&self) {
        for (m, a, b) in &self.parts { if let Some(m) = self.imports.iter().find(|i| i.0 == *m) { match (m.1, b) { (Mo::Os, Some(b)) if known(*a) == Some(N::path) => { if !crate::vm::has(Mo::OsPath, *b) { over("a part of a module") } } (m, _) => if !crate::vm::has(m, *a) { over(&format!("a part of a module: {}", String::from_utf8_lossy(self.syms[*a as usize]))) } } } }
        for s in self.scopes.iter().filter(|s| s.class) { for v in &s.vars { let t = self.syms[v.0 as usize]; if t.starts_with(b"__") && !matches!(t, b"__init__" | b"__slots__") { over("a class with such a method") } } }
        if self.uses.iter().any(|u| u.1 == N::KeyboardInterrupt as u32) { over("a handler of Ctrl-C") }
        for a in &self.attrs { if matches!(known(*a), Some(N::__traceback__ | N::__context__ | N::__cause__)) { over("an attribute") } if known(*a).is_none() && !self.own.contains(a) && !self.scopes.iter().any(|s| s.class && s.vars.iter().any(|v| v.0 == *a)) { over(&format!("an attribute: {}", String::from_utf8_lossy(self.syms[*a as usize]))) } }
    }
    fn span(&self, from: usize) -> P { (from as u32, self.end as u32) }
    /// The same, but without brackets around it.
    fn own(&self, from: usize) -> P { if self.paren.0 == from && self.paren.1 == self.end { self.paren.2 } else { self.span(from) } }
    fn place(&self, mut s: usize, sym: u32) -> (u32, u32) {
        let from = self.scopes[s].owner;
        loop {
            let c = &self.scopes[s];
            if c.globals.contains(&sym) { s = 0; continue; }
            // Functions in a class don't see its variables.
            if !(c.outer.contains(&sym) || self.scopes[c.owner].class && c.owner != from) { if let Some(v) = c.vars.iter().find(|v| v.0 == sym) { return (c.owner as u32, v.1); } }
            if s == 0 { return if (sym as usize) < KNOWN.len() { (BUILTIN, sym) } else { over(&format!("an unknown name: {}", String::from_utf8_lossy(self.syms[sym as usize]))) }; }
            s = c.up;
        }
    }
    fn bind(&mut self, s: usize, sym: u32) -> u32 {
        if self.scopes[s].outer.contains(&sym) { return 0; }
        let s = if self.scopes[s].globals.contains(&sym) { 0 } else { s };
        if let Some(v) = self.scopes[s].vars.iter().find(|v| v.0 == sym) { return v.1; }
        let o = self.scopes[s].owner; let n = self.scopes[o].n; self.scopes[o].n += 1;
        self.scopes[s].vars.push((sym, n)); n
    }
    fn scope(&mut self, fun: bool) -> usize { let n = self.scopes.len(); let owner = if fun { n } else { self.scopes[self.cur].owner }; self.scopes.push(Scope { up: self.cur, owner, vars: vec![], globals: vec![], outer: vec![], n: 0, class: false, gen: false }); n }
    fn name(&mut self, sym: u32) -> E { self.uses.push((self.cur, sym)); self.spots.push(self.span(self.end - self.syms[sym as usize].len().min(self.end))); E::Name(self.uses.len() as u32 - 1) }
    fn sym(&mut self, b: &'static [u8]) -> u32 { match self.syms.iter().position(|s| *s == b) { Some(i) => i as u32, None => { self.syms.push(b); self.syms.len() as u32 - 1 } } }
    fn peek(&self, k: usize) -> u8 { self.s.get(self.i + k).copied().unwrap_or(0) }

    fn next(&mut self) { self.end = self.i; self.t = self.token(); }
    fn token(&mut self) -> T {
        if self.out > 0 { self.out -= 1; return T::Out; }
        loop {
            if self.fresh && self.depth == 0 {
                let mut col = 0;
                loop { match self.peek(0) { b' ' => col += 1, b'\t' => col = col / 8 * 8 + 8, 12 => col = 0, _ => break } self.i += 1; }
                match self.peek(0) { b'#' => { while self.i < self.s.len() && self.peek(0) != b'\n' { self.i += 1; } continue; } b'\n' => { self.i += 1; continue; } b'\r' => { self.i += 1; continue; } _ => {} }
                self.fresh = false;
                if self.i >= self.s.len() { col = 0; }
                let top = *self.indents.last().unwrap();
                if col > top { self.indents.push(col); return T::In; }
                if col < top {
                    while *self.indents.last().unwrap() > col { self.indents.pop(); self.out += 1; }
                    if *self.indents.last().unwrap() != col { over("odd indentation") }
                    self.out -= 1; return T::Out;
                }
            }
            match self.peek(0) {
                b' ' | b'\t' | b'\r' | 12 => { self.i += 1; }
                b'#' => while self.i < self.s.len() && self.peek(0) != b'\n' { self.i += 1; },
                b'\\' if self.peek(1) == b'\n' => self.i += 2,
                b'\n' => { self.i += 1; if self.depth == 0 { self.fresh = true; return T::New; } }
                _ => break,
            }
        }
        self.at = self.i;
        if self.i >= self.s.len() { return if matches!(self.t, T::New | T::Out | T::End) { T::End } else { self.fresh = true; T::New }; }
        let c = self.peek(0);
        if c.is_ascii_alphabetic() || c == b'_' {
            let a = self.i;
            while self.peek(0).is_ascii_alphanumeric() || self.peek(0) == b'_' { self.i += 1; }
            let w = &self.s[a..self.i];
            if matches!(self.peek(0), b'"' | b'\'') && w.len() < 3 {
                let has = |c: u8| w.iter().any(|x| x | 32 == c);
                if w.iter().all(|c| b"rbfuRBFU".contains(c)) { return self.quote(has(b'r'), has(b'b'), has(b'f')); }
                over("such a string")
            }
            if self.peek(0) >= 128 { over("a name in another script") }
            if let Some(k) = WORDS.iter().find(|k| k.as_bytes() == w) { return T::Op(k); }
            return T::Name(self.sym(w));
        }
        if c == b'"' || c == b'\'' { return self.quote(false, false, false); }
        if c.is_ascii_digit() || c == b'.' && self.peek(1).is_ascii_digit() {
            let a = self.i; let hex = c == b'0' && matches!(self.peek(1) | 32, b'x' | b'o' | b'b');
            loop { let c = self.peek(0); if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' && !hex || !hex && matches!(c, b'+' | b'-') && self.s[self.i - 1] | 32 == b'e' { self.i += 1; } else { break; } }
            return T::Num(self.s[a..self.i].iter().copied().filter(|c| *c != b'_').collect());
        }
        let Some(o) = OPS.iter().find(|o| self.s[self.i..].starts_with(o.as_bytes())) else { over("such a character") };
        self.i += o.len();
        match *o { "(" | "[" | "{" => self.depth += 1, ")" | "]" | "}" => self.depth = self.depth.checked_sub(1).unwrap_or_else(|| over("brackets")), _ => {} }
        T::Op(o)
    }
    fn quote(&mut self, raw: bool, bytes: bool, f: bool) -> T { let q = self.peek(0); let long = self.peek(1) == q && self.peek(2) == q; self.i += if long { 3 } else { 1 }; T::Quote { raw, bytes, f, q, long } }
    fn odd(&self) -> ! { over(&format!("such a sentence: {}", String::from_utf8_lossy(&self.s[self.at.saturating_sub(30)..(self.at + 12).min(self.s.len())]))) }
    fn is(&self, o: &str) -> bool { matches!(self.t, T::Op(x) if x == o) }
    fn eat(&mut self, o: &str) -> bool { let y = self.is(o); if y { self.next(); } y }
    fn want(&mut self, o: &str) { if !self.eat(o) { self.odd() } }
    fn word(&mut self) -> u32 { match self.t { T::Name(s) => { self.next(); s } _ => self.odd() } }

    // ---- statements ----
    /// Reads what never runs, whatever names it has.
    fn skip<R>(&mut self, f: impl FnOnce(&mut Parser) -> R) -> R { let n = self.uses.len(); let r = f(self); for u in &mut self.uses[n..] { *u = (0, N::print as u32); } r }
    fn block(&mut self) -> Vec<S> {
        self.want(":");
        let mut v = vec![];
        if self.t == T::New { self.next(); if self.t != T::In { over("a missing block") } self.next(); while self.t != T::Out { self.stmt(&mut v); } self.next(); } else { self.line(&mut v); }
        v
    }
    fn line(&mut self, v: &mut Vec<S>) { loop { self.simple(v); if !self.eat(";") || self.t == T::New { break; } } if self.t != T::New { self.odd() } self.last = self.end; self.next(); }
    fn rest(&mut self, word: &str) -> Vec<S> { if self.eat(word) { self.block() } else { vec![] } }
    fn stmt(&mut self, v: &mut Vec<S>) {
        let T::Op(o) = self.t else { return self.line(v) };
        match o {
            "if" => { self.next(); let s = self.branch(); v.push(s); }
            "while" => { self.next(); let c = self.named(); let b = self.block(); let e = self.rest("else"); v.push(S::While(c, b, e)); }
            "for" => { self.next(); let a = self.at; let t = self.targets(); let at = self.span(a); self.want("in"); let a = self.at; let i = self.many(); let from = self.own(a); let b = self.block(); let e = self.rest("else"); v.push(S::For(Box::new(Loop { to: t, of: i, ifs: vec![], at, from, start: from }), b, e)); }
            "def" => { self.next(); let n = self.word(); self.bind(self.cur, n); let t = self.name(n); self.want("("); let d = self.def(n, ")", |p| { if p.eat("->") { p.skip(|p| p.expr()); } p.block() }); v.push(S::Def(t, d)); }
            "try" => {
                self.next(); let b = self.block(); let mut h = vec![];
                loop { let from = self.at; if !self.eat("except") { break; }
                    if self.is("*") || h.last().is_some_and(|x: &Except| x.kind.is_none()) { over("groups of exceptions") }
                    let kind = if self.is(":") { None } else { Some((self.many(), (0, 0))) };
                    let name = if self.eat("as") { let n = self.word(); self.bind(self.cur, n); Some(self.name(n)) } else { None };
                    let body = self.block(); h.push(Except { kind: kind.map(|k| (k.0, (from as u32, self.last as u32))), name, body });
                }
                let e = if h.is_empty() { vec![] } else { self.rest("else") }; let f = self.rest("finally"); if h.is_empty() && f.is_empty() { self.odd() } v.push(S::Try(b, h, e, f));
            }
            "with" => { self.next(); let mut b = vec![]; loop { let e = self.expr(); if self.eat("as") { let a = self.at; let t = self.or_expr(); self.target(&t); b.push(S::Assign(vec![(t, self.span(a))], E::File(Box::new(e)))); } else { b.push(S::Expr(E::File(Box::new(e)))); } if !self.eat(",") { break; } } b.extend(self.block()); b.push(S::Expr(E::File(Box::new(E::Const(V::None))))); v.push(S::Block(b)); }
            "class" => {
                let from = self.at; self.next(); let n = self.word(); self.bind(self.cur, n); let t = self.name(n);
                let base = if self.eat("(") { if self.eat(")") { None } else { let e = self.expr(); self.want(")"); if matches!(e, E::Name(u) if self.uses[u as usize].1 == N::object as u32) { None } else { Some(e) } } } else { None };
                let outer = self.cur; let scope = self.scope(true); self.scopes[scope].class = true;
                self.cur = scope; let body = self.block(); self.cur = outer;
                v.push(S::Class(t, base, Arc::new(Def { name: n, params: vec![], defaults: vec![], only: usize::MAX, star: None, kw: None, scope, body, gen: false }), (from as u32, self.last as u32)));
            }
            "async" | "await" => over(o),
            _ => self.line(v),
        }
    }
    fn branch(&mut self) -> S { let c = self.named(); let a = self.block(); let b = if self.eat("elif") { vec![self.branch()] } else { self.rest("else") }; S::If(c, a, b) }
    fn simple(&mut self, v: &mut Vec<S>) {
        if let T::Op(o) = self.t {
            let one = match o { "pass" => Some(S::Block(vec![])), "break" => Some(S::Break), "continue" => Some(S::Continue), _ => None };
            if let Some(s) = one { self.next(); v.push(s); return; }
            match o {
                "return" => { self.next(); let e = if self.t == T::New || self.is(";") { None } else { Some(self.many()) }; if self.scopes[self.cur].owner == 0 { over("return outside") } v.push(S::Return(e)); return; }
                "assert" => { self.next(); let a = self.at; let e = self.expr(); let p = self.own(a); if matches!(e, E::Tuple(_)) { over("a warning") } let m = if self.eat(",") { Some(self.expr()) } else { None }; v.push(S::Assert(e, m, p)); return; }
                "del" => { self.next(); let a = self.at; let e = self.many(); v.push(S::Del(e, self.span(a))); return; }
                "nonlocal" => { self.next(); loop { let n = self.word(); let c = &mut self.scopes[self.cur]; if c.vars.iter().any(|v| v.0 == n) { over("nonlocal after use") } c.outer.push(n); if !self.eat(",") { break; } } return; }
                "raise" => { let a = self.at; self.next(); let (mut x, mut y) = (None, None); if self.t != T::New && !self.is(";") { x = Some(self.expr()); if self.eat("from") { y = Some(self.expr()); } } v.push(S::Raise(x, y, self.span(a))); return; }
                "global" => { self.next(); loop { let n = self.word(); if self.cur != 0 { let c = &mut self.scopes[self.cur]; if c.vars.iter().any(|v| v.0 == n) { over("global after use") } c.globals.push(n); self.bind(0, n); } if !self.eat(",") { break; } } return; }
                "import" => { self.next(); loop { let (whole, first) = self.dotted(); let (n, m) = if self.eat("as") { (self.word(), whole) } else { (first.0, first.1) }; self.bind(self.cur, n); self.imports.push((n, m)); let t = self.name(n); v.push(S::Import(t, V::Mod(m))); if !self.eat(",") { break; } } return; }
                "from" => {
                    self.next(); let (m, _) = self.dotted(); self.want("import"); let p = self.eat("(");
                    loop { let n = self.word(); let k = known(n).unwrap_or_else(|| over("an import")); let to = if self.eat("as") { self.word() } else { n }; self.bind(self.cur, to); let t = self.name(to); v.push(S::Import(t, crate::vm::member(m, k as u32).unwrap_or_else(|| over("an import")))); if !self.eat(",") || self.is(")") { break; } }
                    if p { self.want(")"); } return;
                }
                _ => {}
            }
        }
        let a = self.at; let e = self.many(); let p = self.span(a);
        if let T::Op(o) = self.t {
            if o == ":" { self.next(); if matches!(e, E::Tuple(_) | E::List(_)) { self.odd() } self.target(&e); self.skip(|p| p.expr()); if self.eat("=") { let x = self.many(); v.push(S::Assign(vec![(e, p)], x)); } return; }
            if o == "=" {
                let mut t = vec![]; let mut e = (e, p); while self.eat("=") { self.target(&e.0); t.push(e); let a = self.at; let x = self.many(); e = (x, self.span(a)); }
                v.push(S::Assign(t, e.0)); return;
            }
            let op = match o { "+=" => Op::Add, "-=" => Op::Sub, "*=" => Op::Mul, "/=" => Op::Div, "//=" => Op::Floor, "%=" => Op::Mod, "**=" => Op::Pow, "&=" => Op::And, "|=" => Op::Or, "^=" => Op::Xor, "<<=" => Op::Shl, ">>=" => Op::Shr, _ => { v.push(S::Expr(e)); return; } };
            self.next(); if !matches!(e, E::Name(_) | E::Sub(..) | E::Attr(..)) { self.odd() } self.target(&e); let r = self.many(); v.push(S::Aug(e, op, r, self.span(a))); return;
        }
        v.push(S::Expr(e));
    }
    /// The whole module, and what the plain import of it binds.
    fn dotted(&mut self) -> (Mo, (u32, Mo)) {
        let n = self.word(); let first = self.syms[n as usize];
        self.mods.push(first);
        let m = match first { b"sys" => Mo::Sys, b"os" => Mo::Os, b"re" => Mo::Re, b"json" => Mo::Json, b"math" => Mo::Math, b"collections" => Mo::Collections, b"time" => Mo::Time, b"glob" => Mo::Glob, b"pathlib" => Mo::Pathlib, b"statistics" => Mo::Statistics, _ => over(&format!("a module: {}", String::from_utf8_lossy(first))) };
        let mut w = m;
        while self.eat(".") { let k = self.word(); if m != Mo::Os || self.syms[k as usize] != b"path" { over("a module") } w = Mo::OsPath; }
        (w, (n, m))
    }
    /// Makes the names in it belong to the scope.
    fn target(&mut self, e: &E) { match e { E::Name(n) => { let (s, sym) = self.uses[*n as usize]; self.bind(s, sym); } E::Tuple(v) | E::List(v) => for e in v { self.target(e); }, E::Star(e) => self.target(e), E::Sub(..) => {} E::Attr(_, n, _) => self.own.push(*n), _ => over("assigning to such a thing") } }
    fn targets(&mut self) -> E { let mut v = vec![]; let mut comma = false; loop { let e = if self.eat("*") { E::Star(Box::new(self.or_expr())) } else { self.or_expr() }; self.target(&e); v.push(e); if !self.eat(",") { break; } comma = true; if self.is("in") { break; } } if comma { E::Tuple(v) } else { v.pop().unwrap() } }
    fn def(&mut self, name: u32, close: &str, body: impl FnOnce(&mut Parser) -> Vec<S>) -> Arc<Def> {
        let outer = self.cur; let scope = self.scope(true);
        let mut d = Def { name, params: vec![], defaults: vec![], only: usize::MAX, star: None, kw: None, scope, body: vec![], gen: false };
        let (mut star, mut kw) = (None, None);
        while !self.is(close) {
            if self.eat("**") { kw = Some(self.word()); } else if self.eat("*") { d.only = d.params.len(); if !self.is(",") { star = Some(self.word()); } } else if self.is("/") { over("positional parameters") } else {
                let n = self.word(); if close == ")" && self.eat(":") { self.skip(|p| p.expr()); }
                let has = self.eat("="); if has { let e = self.expr(); d.defaults.push(e); }
                self.bind(scope, n); d.params.push((n, has));
            }
            if star.is_some() && close == ")" && self.eat(":") { self.skip(|p| p.expr()); }
            if !self.eat(",") { break; }
        }
        self.want(close);
        d.star = star.map(|n| self.bind(scope, n)); d.kw = kw.map(|n| self.bind(scope, n));
        self.cur = scope; d.body = body(self); self.cur = outer; d.gen = self.scopes[scope].gen;
        Arc::new(d)
    }

    // ---- expressions ----
    fn ends(&self) -> bool { matches!(self.t, T::New | T::End) || matches!(self.t, T::Op(")" | "]" | "}" | ":" | "=" | ";" | "in" | "for" | "!") | T::Op("+=" | "-=" | "*=" | "/=" | "//=" | "%=" | "|=" | "&=")) }
    /// One, or a tuple without brackets.
    fn many(&mut self) -> E { let e = self.starred(); if !self.is(",") { if matches!(e, E::Star(_)) { over("a star") } return e; } let mut v = vec![e]; while self.eat(",") { if self.ends() { break; } v.push(self.starred()); } E::Tuple(v) }
    fn starred(&mut self) -> E { if self.eat("*") { E::Star(Box::new(self.or_expr())) } else { self.named() } }
    fn named(&mut self) -> E {
        let e = self.expr();
        if self.is(":=") { self.next(); let E::Name(n) = e else { self.odd() }; let (mut s, sym) = self.uses[n as usize]; self.puts = self.uses.len(); while self.scopes[s].owner != s { s = self.scopes[s].up; } self.uses[n as usize].0 = s; self.bind(s, sym); let r = self.expr(); return E::Put(Box::new(e), Box::new(r)); }
        e
    }
    pub fn expr(&mut self) -> E {
        let y = self.at; if self.eat("yield") {
            let o = self.scopes[self.cur].owner; if o == 0 || o != self.cur { over("yield outside") } self.scopes[o].gen = true;
            if self.eat("from") { let e = self.expr(); return E::Yield(Some(Box::new(e)), true, self.span(y)); }
            let x = if self.ends() { None } else { Some(Box::new(self.many())) }; return E::Yield(x, false, self.span(y));
        }
        if self.eat("lambda") { return E::Lambda(self.def(u32::MAX, ":", |p| vec![S::Return(Some(p.expr()))])); }
        let e = self.or();
        if self.eat("if") { let c = self.or(); self.want("else"); let b = self.expr(); return E::If(Box::new(c), Box::new(e), Box::new(b)); }
        e
    }
    fn or(&mut self) -> E { let mut e = self.and(); while self.eat("or") { e = E::Or(Box::new(e), Box::new(self.and())); } e }
    fn and(&mut self) -> E { let mut e = self.not(); while self.eat("and") { e = E::And(Box::new(e), Box::new(self.not())); } e }
    fn not(&mut self) -> E { if self.eat("not") { E::Not(Box::new(self.not())) } else { self.compare() } }
    fn compare(&mut self) -> E {
        let a = self.at; let e = self.or_expr(); let mut v = vec![];
        loop {
            let T::Op(o) = self.t else { break };
            let op = match o { "==" => Op::Eq, "!=" => Op::Ne, "<" => Op::Lt, "<=" => Op::Le, ">" => Op::Gt, ">=" => Op::Ge, "in" => Op::In, "is" => Op::Is, "not" => Op::NotIn, _ => break };
            self.next();
            let op = if op == Op::NotIn { self.want("in"); op } else if op == Op::Is && self.eat("not") { Op::IsNot } else { op };
            let r = self.or_expr(); if matches!(op, Op::Is | Op::IsNot) && (matches!(r, E::Const(_) | E::Tuple(_)) && !matches!(r, E::Const(V::None | V::Bool(_))) || matches!(e, E::Const(_))) { over("a warning") } v.push((op, r));
        }
        if v.is_empty() { e } else { E::Cmp(Box::new(e), v, self.span(a)) }
    }
    fn or_expr(&mut self) -> E { self.binary(0) }
    fn binary(&mut self, level: usize) -> E {
        static L: &[&[(&str, Op)]] = &[&[("|", Op::Or)], &[("^", Op::Xor)], &[("&", Op::And)], &[("<<", Op::Shl), (">>", Op::Shr)], &[("+", Op::Add), ("-", Op::Sub)], &[("*", Op::Mul), ("/", Op::Div), ("//", Op::Floor), ("%", Op::Mod)]];
        if level == L.len() { return self.unary(); }
        let a = self.at; let mut e = self.binary(level + 1);
        while let T::Op(o) = self.t { let Some(op) = L[level].iter().find(|x| x.0 == o) else { break }; self.next(); let r = self.binary(level + 1); e = E::Bin(op.1, Box::new(e), Box::new(r), self.span(a)); }
        e
    }
    fn unary(&mut self) -> E {
        let a = self.at;
        if self.eat("-") { return match self.unary() { E::Const(V::Int(i)) => E::Const(V::Int(-i)), E::Const(V::Big(b)) => E::Const(crate::big::op(Op::Sub, &V::Int(0), &V::Big(b)).unwrap()), E::Const(V::Float(f)) => E::Const(V::Float(-f)), e => E::Neg(Box::new(e), 0, self.span(a)) }; }
        if self.eat("+") { let e = self.unary(); return E::Neg(Box::new(e), 1, self.span(a)); }
        if self.eat("~") { let e = self.unary(); return E::Neg(Box::new(e), 2, self.span(a)); }
        let e = self.postfix();
        if self.eat("**") { let r = self.unary(); return E::Bin(Op::Pow, Box::new(e), Box::new(r), self.span(a)); }
        e
    }
    fn postfix(&mut self) -> E {
        let mut a = self.at; let mut e = self.atom();
        loop {
            if self.eat(".") {
                let from = self.end; let n = self.word();
                match &e { E::Name(u) => self.parts.push((self.uses[*u as usize].1, n, None)), E::Attr(o, m, _) => if let E::Name(u) = **o { self.parts.push((self.uses[u as usize].1, *m, Some(n))); }, _ => {} }
                self.attrs.push(n); let at = self.end - self.syms[n as usize].len();
                // In a chain over several lines the marks start at the name.
                if self.s[a..from].contains(&b'\n') { a = at; } e = E::Attr(Box::new(e), n, self.span(a));
            }
            else if self.eat("[") {
                let mut v = vec![]; let mut comma = false;
                loop { v.push(self.subscript()); if !self.eat(",") { break; } comma = true; if self.is("]") { break; } }
                self.want("]"); let k = if comma { E::Tuple(v) } else { v.pop().unwrap() }; if matches!(&e, E::Const(c) if c.text().is_none()) || matches!(e, E::Set(..)) || matches!(e, E::Const(_) | E::Tuple(_) | E::List(_)) && matches!(&k, E::Const(c) if !matches!(c, V::Int(_) | V::Bool(_))) { over("a warning") } e = E::Sub(Box::new(e), Box::new(k), self.span(a));
            } else if self.eat("(") {
                let open = self.end - 1; let (mut args, mut k) = (vec![], vec![]);
                let flat = match &e { E::Name(u) => matches!(known(self.uses[*u as usize].1), Some(N::sum | N::min | N::max | N::any | N::all | N::list | N::tuple | N::set | N::sorted | N::dict | N::next)), E::Attr(_, n, _) => *n == N::join as u32, _ => false };
                while !self.is(")") {
                    if self.eat("**") { let e = self.expr(); k.push((None, e)); } else if self.eat("*") { let e = self.expr(); if k.iter().any(|x: &(Option<u32>, E)| x.0.is_none()) { self.odd() } args.push(E::Star(Box::new(e))); } else {
                        // `name=` is an argument by name.
                        if let T::Name(n) = self.t { let mut j = self.i; while self.s.get(j) == Some(&b' ') { j += 1; } if self.s.get(j) == Some(&b'=') && self.s.get(j + 1) != Some(&b'=') { self.next(); self.next(); let e = self.expr(); if k.iter().any(|x| x.0 == Some(n)) { self.odd() } k.push((Some(n), e)); if !self.eat(",") { break; } continue; } }
                        let mark = (self.uses.len(), self.scopes.len()); let from = self.at; let x = self.named(); let at = self.span(from);
                        if !k.is_empty() { self.odd() } let g = self.is("for"); args.push(if g { let mut e = self.comp(if flat { 3 } else { 4 }, vec![x], mark, at); let p = (open as u32, self.i as u32); if let E::Comp(_, _, v, _) = &mut e { v[0].start = p; } else if let E::Gen(_, _, q) = &mut e { *q = p; } e } else { x }); if g && (args.len() > 1 || self.is(",")) { self.odd() }
                    }
                    if !self.eat(",") { break; }
                }
                self.want(")"); if matches!(e, E::Const(_) | E::Tuple(_) | E::List(_) | E::Dict(..) | E::Set(..) | E::Text(_)) { over("a warning") } e = E::Call(Box::new(e), args, k, self.span(a));
            } else { return e; }
        }
    }
    fn subscript(&mut self) -> E {
        let mut p = [None, None, None]; let mut k = 0;
        loop { if !self.is(":") && !self.is("]") && !self.is(",") { p[k] = Some(self.named()); } if !self.is(":") { break; } self.next(); k += 1; if k > 2 { self.odd() } }
        if k == 0 { p[0].take().unwrap_or_else(|| over("such a sentence")) } else { E::Slice(Box::new(p)) }
    }
    /// 4 is a generator of its own.
    fn comp(&mut self, kind: u8, e: Vec<E>, mark: (usize, usize), at: P) -> E {
        // What was read before the `for` belongs inside it.
        let outer = self.cur; let c = self.scope(kind == 4); if kind == 4 { self.scopes[c].n = 1; } let whole = at;
        for u in &mut self.uses[mark.0..] { if u.0 == outer { u.0 = c; } }
        let owner = self.scopes[outer].owner; for i in mark.1..c { if self.scopes[i].up == outer { self.scopes[i].up = c; } if kind == 4 && self.scopes[i].owner == owner { self.scopes[i].owner = c; for j in 0..self.scopes[i].vars.len() { self.scopes[i].vars[j].1 = self.scopes[c].n; self.scopes[c].n += 1; } } }
        let mut v = vec![]; let mut first = None;
        while self.eat("for") {
            self.cur = c; let a = self.at; let to = self.targets(); let at = self.span(a); self.want("in");
            if v.is_empty() { self.cur = outer; }
            let a = self.at; let mut of = self.or(); let from = self.own(a); self.cur = c;
            if v.is_empty() && kind == 4 { first = Some(core::mem::replace(&mut of, E::First)); }
            let mut ifs = vec![]; while self.eat("if") { let e = self.or(); ifs.push(e); }
            v.push(Loop { to, of, ifs, at, from, start: from });
        }
        self.cur = outer; if kind == 4 && self.puts > mark.0 { over("putting in a generator") }
        let Some(f) = first else { return E::Comp(kind, e, v, whole) };
        let mut body = vec![S::Expr(E::Yield(Some(Box::new(e.into_iter().next().unwrap())), false, whole))];
        for g in v.into_iter().rev() { let mut g = g; for c in core::mem::take(&mut g.ifs).into_iter().rev() { body = vec![S::If(c, body, vec![])]; } body = vec![S::For(Box::new(g), body, vec![])]; }
        E::Gen(Arc::new(Def { name: u32::MAX - 1, params: vec![(u32::MAX, false)], defaults: vec![], only: usize::MAX, star: None, kw: None, scope: c, body, gen: true }), Box::new(f), whole)
    }
    fn atom(&mut self) -> E {
        let mark = (self.uses.len(), self.scopes.len());
        match self.t.clone() {
            T::Name(n) => { self.next(); self.name(n) }
            T::Num(n) => {
                self.next();
                let t = core::str::from_utf8(&n).unwrap();
                E::Const(if n.len() > 1 && n[0] == b'0' && n[1].is_ascii_alphabetic() && n[1] | 32 != b'e' { V::Int(i64::from_str_radix(&t[2..], match n[1] | 32 { b'x' => 16, b'o' => 8, _ => 2 }).unwrap_or_else(|_| over("a big number"))) }
                else if n.iter().all(|c| c.is_ascii_digit()) { if n.len() > 1 && n[0] == b'0' { over("a number") } t.parse().map_or_else(|_| if n.len() > 4300 { over("a huge number") } else { crate::big::Big::read(&n, 10).v() }, V::Int) } else { V::Float(t.parse().unwrap_or_else(|_| over("a number"))) })
            }
            T::Quote { .. } => self.text(),
            T::Op(o) => {
                let a = self.at; self.next();
                match o {
                    "None" => E::Const(V::None), "True" => E::Const(V::Bool(true)), "False" => E::Const(V::Bool(false)),
                    "(" => {
                        if self.eat(")") { return E::Tuple(vec![]); }
                        let from = self.at; let e = self.starred(); let p = self.span(from); if self.is("for") { let mut e = self.comp(4, vec![e], mark, p); self.want(")"); if let E::Gen(_, _, q) = &mut e { *q = self.span(a); } return e; }
                        if !self.is(",") { let p = self.own(from); self.want(")"); self.paren = (a, self.end, p); return e; }
                        let mut v = vec![e]; while self.eat(",") { if self.is(")") { break; } v.push(self.starred()); } self.want(")"); E::Tuple(v)
                    }
                    "[" => { let mut v = vec![]; while !self.is("]") { let from = self.at; v.push(self.starred()); if self.is("for") { let p = self.span(from); let e = self.comp(0, v, mark, p); self.want("]"); return e; } if !self.eat(",") { break; } } self.want("]"); E::List(v) }
                    "{" => {
                        let (mut d, mut v) = (vec![], vec![]);
                        while !self.is("}") {
                            if self.eat("**") { let e = self.or_expr(); d.push((None, e)); } else {
                                let from = self.at; let k = self.starred();
                                if self.eat(":") { let x = self.expr(); if self.is("for") { let p = self.span(from); let e = self.comp(2, vec![k, x], mark, p); self.want("}"); return e; } d.push((Some(k), x)); } else { v.push(k); if self.is("for") { let p = self.span(from); let e = self.comp(1, v, mark, p); self.want("}"); return e; } }
                            }
                            if !self.eat(",") { break; }
                        }
                        self.want("}"); let p = self.span(a); if v.is_empty() { E::Dict(d, p) } else { E::Set(v, p) }
                    }
                    _ => self.odd(),
                }
            }
            _ => self.odd(),
        }
    }
    /// Strings side by side are one.
    fn text(&mut self) -> E {
        let (mut v, mut b, mut plain) = (vec![], vec![], true); let mut kind = None;
        while let T::Quote { raw, bytes, f, q, long } = self.t {
            if *kind.get_or_insert(bytes) != bytes { over("bytes with text") }
            if !f { self.literal(raw, bytes, q, long, false, &mut b); self.i += if long { 3 } else { 1 }; } else {
                plain = false;
                loop {
                    self.literal(raw, false, q, long, true, &mut b);
                    if self.peek(0) == q { self.i += if long { 3 } else { 1 }; break; }
                    if !b.is_empty() { v.push(Piece::Lit(core::mem::take(&mut b))); }
                    self.field(raw, q, long, &mut v);
                }
            }
            self.next();
        }
        if plain { return E::Const(if kind == Some(true) { raw(&b) } else { s(b) }); }
        if !b.is_empty() { v.push(Piece::Lit(b)); }
        E::Text(v)
    }
    /// {value!r:format}, from its opening bracket.
    fn field(&mut self, raw: bool, q: u8, long: bool, v: &mut Vec<Piece>) {
        let z = self.i; self.i += 1; self.depth += 1; let a = self.i; self.next();
        let e = self.many(); let mut conv = 0;
        if self.is("=") { v.push(Piece::Lit(self.s[a..self.i].to_vec())); while matches!(self.peek(0), b' ' | b'\n') { over("spaces after =") } conv = b'r'; self.next(); if self.is(":") { conv = 0; } }
        if self.is("!") { let c = self.word_after(); conv = c; }
        let mut spec = vec![];
        if self.is(":") {
            self.i = self.at + 1;
            let mut b = vec![];
            loop {
                while self.i < self.s.len() && !matches!(self.peek(0), b'{' | b'}') { if self.peek(0) == q && !long || self.peek(0) == b'\\' { over("such a format") } b.push(self.peek(0)); self.i += 1; }
                if !b.is_empty() { spec.push(Piece::Lit(core::mem::take(&mut b))); }
                if self.peek(0) != b'{' { break; }
                self.field(raw, q, long, &mut spec);
            }
            if self.peek(0) != b'}' { over("such a format") }
            self.i += 1; self.depth -= 1;
        } else { if !self.is("}") { over("such a format") } self.i = self.at + 1; }
        v.push(Piece::Val(e, conv, spec, (z as u32, self.i as u32)));
    }
    fn word_after(&mut self) -> u8 { let c = self.peek(0); self.i += 1; if !matches!(c, b'r' | b's') { over("such a format") } self.next(); c }
    /// Up to the closing quote, or to a field.
    fn literal(&mut self, raw: bool, bytes: bool, q: u8, long: bool, f: bool, o: &mut Vec<u8>) {
        loop {
            if self.i >= self.s.len() { over("an open string") }
            let c = self.peek(0);
            if c == q && (!long || self.peek(1) == q && self.peek(2) == q) { return; }
            if c == b'\n' && !long || c == b'\r' || bytes && c >= 128 { over("such a string") }
            if f && (c == b'{' || c == b'}') { if self.peek(1) == c { o.push(c); self.i += 2; continue; } if c == b'{' { return; } over("such a string") }
            self.i += 1;
            if c != b'\\' { o.push(c); continue; }
            let d = self.peek(0); self.i += 1;
            if raw { o.push(c); o.push(d); if f && matches!(d, b'{' | b'}') { o.pop(); self.i -= 1; } continue; }
            let simple = match d { b'\n' => continue, b'n' => 10, b't' => 9, b'r' => 13, b'\\' | b'\'' | b'"' => d, b'a' => 7, b'b' => 8, b'f' => 12, b'v' => 11, _ => 0 };
            if simple != 0 { o.push(simple); continue; }
            let n = match d { b'0'..=b'7' => { let mut x = (d - b'0') as u32; let mut k = 1; while k < 3 && matches!(self.peek(0), b'0'..=b'7') { x = x * 8 + (self.peek(0) - b'0') as u32; self.i += 1; k += 1; } if x > 255 { over("such a string") } x } b'x' => self.hex(2), b'u' if !bytes => self.hex(4), b'U' if !bytes => self.hex(8), _ => over("an escape that warns") };
            if bytes { o.push(n as u8); } else { let c = char::from_u32(n).unwrap_or_else(|| over("half a character")); o.extend(c.encode_utf8(&mut [0; 4]).as_bytes()); }
        }
    }
    fn hex(&mut self, n: usize) -> u32 { let t = self.s.get(self.i..self.i + n).and_then(|t| core::str::from_utf8(t).ok()).and_then(|t| u32::from_str_radix(t, 16).ok()).unwrap_or_else(|| over("such a string")); self.i += n; t }
}
