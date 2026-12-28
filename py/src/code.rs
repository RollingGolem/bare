// From the tree to code for a machine with as many registers as a function needs: its variables, then what expressions leave.
use crate::prelude::*;
use crate::{over, parse::{Def, Except, Loop as Go, Op as B, Piece, Tree, BUILTIN, E, P, S}, val::*};

use core::cell::Cell;

// The parser, interpreter and JIT share one numbering of binary operators.
macro_rules! instructions {
    ($($bin:ident),+; $($more:tt)*) => {
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum Binary { $($bin),+ }
        #[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd)]
        #[repr(u8)]
        pub enum O { $($bin),+, $($more)* }
        pub fn binary_op(n: u8) -> Binary { [$(Binary::$bin),+][n as usize] }
        pub fn ar(b: Binary) -> O { [$(O::$bin),+][b as usize] }
    }
}
instructions! {
    Add, Sub, Mul, Div, Floor, Mod, Pow, And, Or, Xor, Shl, Shr, Eq, Ne, Lt, Le, Gt, Ge, In, NotIn, Is, IsNot;
    /** a += b, where text and lists grow in place */ Grow, Neg,
    /** a = b */ Move, /** a = global b */ Get, /** global a = b */ Set, /** The same for a variable shared with inner functions: b is where its cell is. */ CellGet, CellSet, /** and for one of an outer function: b is which. */ FreeGet, FreeSet, /** Makes a shared one of register a. */ Share, /** Over if a isn't set. */ Check, Unset,
    Attr, SetAttr, Item, SetItem, /** a[b] = a.get(b, c) + x */ Accumulate, DelItem, /** a = b[from c on: start, end, step] */ Slice, SetSlice,
    /** Of c things from b on */ List, Tuple, Dict, SetOf, Push, /** a.append(b) */ Append, PushAll, Put, PutAll, Join, Freeze,
    /** Registers a to a+2 go through b: what it is, and where. */ Iter, /** The same for range(the c numbers from b on). */ Range, /** a = the next of b, or past c. */ Next, /** Into the x registers from a on. */ NextAll, /** Lets go of an unfinished one. */ Done, /** The c things of b into the registers from a on; */ Unpack, /** or with a list in the middle: c before, x after. */ Spread,
    /** a = b(c arguments after b) */ Call, /** x: which names they have */ CallNamed, /** b(*b+1, **b+2) */ CallAll, /** a = b.x(c arguments after b); w: an iterator will do */ Method, MethodNamed,
    /** a = the builtin x of c things from b on */ Builtin, Fun, Class, Format, /** Sums up in a and a+1. */ Sum, /** Keeps the least (c is 0) or most in a. */ Best, IsFile,
    /** From here to Tried exceptions go to `to`, where Caught puts one into a. */ Try, Tried, Caught, /** Whether b is one of the kind c. */ Fits, /** This one's dealt with. */ Over, /** b, because of c if x is 1; 2: once more. */ Raise,
    Jump, /** Past, if a is false or true. */ Unless, When, Return, Yield, /** The start of a loop, and how often it ran. */ Loop,
}
/// t and u say what kinds of values came by, for the JIT. Operands: a register, or with CONST a constant. LAST: nobody needs it afterwards.
#[derive(Clone)]
#[repr(C)]
pub struct Op { pub o: O, pub t: Cell<u8>, pub u: Cell<u8>, pub w: Cell<u8>, pub a: u16, pub b: u16, pub c: u16, pub x: u16 }
pub const CONST: u16 = 0x8000;
pub const LAST: u16 = 0x4000;
impl Op { pub fn to(&self) -> usize { self.b as usize | (self.c as usize) << 16 } }
pub struct Code {
    /** MAX for a lambda; and with what it's in. MAX - 1 for a generator. */ pub name: u32, pub full: String, /** For each instruction, where it is in the script, and where the name of a method. */ pub pos: Vec<P>, pub dots: Vec<(u16, P)>, /** Instructions that are in a generator of their own there, and where that is. */ pub gens: Vec<(usize, usize, P)>, /** Those between Try and Tried. */ pub tries: Vec<(usize, usize)>,
    pub ops: Vec<Op>, pub k: Vec<V>, pub regs: usize, /** Its variables come first. */ pub vars: usize, pub def: usize, pub params: Vec<(u32, bool)>, pub only: usize, pub star: Option<u32>, pub kw: Option<u32>, pub gen: bool, pub class: bool, /** Calls nothing that needs registers behind its own. */ pub leaf: bool,
    /** Variables that may be read before they're set. */ pub unset: Vec<u16>, /** Where the variables of outer functions are when it's made: here in a register, or already from outside. */ pub free: Vec<(bool, u16)>, pub inner: Vec<&'static Code>, pub names: Vec<(u32, u32)>, pub calls: Vec<Vec<u32>>, pub formats: Vec<Vec<(Vec<u8>, u8, u16, P)>>,
    /** Of the module: globals that functions use. */ pub shared: Vec<bool>, pub jit: crate::jit::State,
}
struct Loop { breaks: Vec<usize>, again: usize, next: Vec<usize>, iter: Vec<u16>, /** How many of the ways out are around it. */ outs: usize }
/// What has to be done on the way out of a part of a function.
enum Out<'a> { Tried, Last(&'a [S]), Handled(Option<&'a E>) }
struct C<'a> { t: &'a Tree, f: usize, d: Code, top: usize, set: Vec<bool>, loops: Vec<Loop>, free: Vec<(u32, u32)>, shared: &'a [(u32, u32)], globals: &'a [bool], /** In a body that's there several times. */ flat: bool, loc: P, outs: Vec<Out<'a>>, /** In a `finally`: how many loops and ways out were around it. */ last: Option<usize> }

pub fn compile(t: &Tree) -> &'static Code {
    let mut shared: Vec<(u32, u32)> = vec![]; let mut globals = vec![false; t.scopes[0].n as usize];
    for (o, v, s) in &t.at { if *v == BUILTIN || o == v { continue; } if *v == 0 { globals[*s as usize] = true; } else if !shared.contains(&(*v, *s)) { shared.push((*v, *s)); } }
    let mut c = C::new(t, 0, &shared, &globals); c.block(&t.body); c.d.shared = globals.clone(); c.end()
}
fn pure(e: &E) -> bool { match e { E::Const(_) | E::Name(_) | E::Lambda(_) => true, E::Bin(_, a, b, _) | E::And(a, b) | E::Or(a, b) | E::Sub(a, b, _) => pure(a) && pure(b), E::Neg(a, ..) | E::Not(a) => pure(a), E::Cmp(a, v, _) => pure(a) && v.iter().all(|x| pure(&x.1)), E::If(a, b, c) => pure(a) && pure(b) && pure(c), E::Tuple(v) | E::List(v) => v.iter().all(pure), E::Attr(a, ..) => pure(a), _ => false } }
impl<'a> C<'a> {
    fn new(t: &'a Tree, f: usize, shared: &'a [(u32, u32)], globals: &'a [bool]) -> C<'a> {
        let n = t.scopes[f].n as usize;
        let names = t.scopes[f].vars.clone();
        C { t, f, top: n, set: vec![false; n], loops: vec![], free: vec![], shared, globals, flat: false, loc: (0, 0), outs: vec![], last: None, d: Code { name: u32::MAX, full: String::new(), pos: vec![], dots: vec![], gens: vec![], tries: vec![], ops: vec![], k: vec![], regs: n, vars: n, def: f, params: vec![], only: usize::MAX, star: None, kw: None, gen: false, unset: vec![], free: vec![], inner: vec![], names, class: false, leaf: false, calls: vec![], formats: vec![], shared: vec![], jit: Default::default() } }
    }
    fn end(mut self) -> &'static Code { let n = self.konst(V::None); self.op(O::Return, 0, n, 0); if self.d.regs >= LAST as usize || self.d.ops.len() >= 60000 || self.d.k.len() >= CONST as usize { over("a huge function") }
        let leaf = !self.d.ops.iter().any(|p| matches!(p.o, O::Call | O::CallNamed | O::CallAll | O::Method | O::MethodNamed | O::Class | O::Try)); self.d.leaf = leaf; let c: &'static Code = Box::leak(Box::new(self.d)); crate::g().codes.borrow_mut().push(c); c }
    fn op(&mut self, o: O, a: u16, b: u16, c: u16) -> usize { self.d.pos.push(self.loc); self.d.ops.push(Op { o, t: Cell::new(0), u: Cell::new(0), w: Cell::new(0), a, b, c, x: 0 }); self.d.ops.len() - 1 }
    fn opx(&mut self, o: O, a: u16, b: u16, c: u16, x: usize) -> usize { let i = self.op(o, a, b, c); if x > 65535 { over("a huge script") } self.d.ops[i].x = x as u16; i }
    fn konst(&mut self, v: V) -> u16 { if let Some(i) = self.d.k.iter().position(|k| match (k, &v) { (V::Int(a), V::Int(b)) => a == b, (V::Float(a), V::Float(b)) => a.to_bits() == b.to_bits(), (V::None, V::None) => true, (V::Bool(a), V::Bool(b)) => a == b, (V::Short(..), V::Short(..)) => same(k, &v), (V::Class(a), V::Class(b)) => a.is(b), _ => false }) { return i as u16 | CONST; } self.d.k.push(v); (self.d.k.len() - 1) as u16 | CONST }
    fn temp(&mut self) -> u16 { self.top += 1; self.d.regs = self.d.regs.max(self.top); (self.top - 1) as u16 }
    fn here(&self) -> usize { self.d.ops.len() }
    fn patch(&mut self, j: &[usize]) { let to = self.here(); for &j in j { self.aim(j, to); } }
    fn aim(&mut self, j: usize, to: usize) { let o = &mut self.d.ops[j]; if matches!(o.o, O::Next | O::NextAll) { o.c = (to - j) as u16; } else { o.b = to as u16; o.c = (to >> 16) as u16; } }
    fn jump(&mut self, to: Option<usize>) -> usize { let j = self.op(O::Jump, 0, 0, 0); if let Some(t) = to { self.aim(j, t); } j }

    // ---- variables ----
    fn is_shared(&self, s: u32) -> bool { self.f != 0 && self.shared.contains(&(self.f as u32, s)) }
    fn outer(&mut self, v: (u32, u32)) -> u16 { if let Some(i) = self.free.iter().position(|x| *x == v) { return i as u16; } self.free.push(v); self.free.len() as u16 - 1 }
    fn load(&mut self, n: u32, want: Option<u16>) -> u16 {
        self.loc = self.t.spots[n as usize]; let (_, o, s) = self.t.at[n as usize]; let s16 = s as u16;
        if o == BUILTIN { let v = match known(s).unwrap() { N::__name__ => crate::val::s("__main__"), n if n as u32 <= N::frozenset as u32 => V::Fn(Mo::Builtin, n), n => crate::err::class(n).unwrap_or_else(|| over("an unknown name")) }; return self.konst(v); }
        if o as usize == self.f && !self.is_shared(s) { if !self.set[s as usize] { self.op(O::Check, s16, 0, 0); if !self.d.unset.contains(&s16) { self.d.unset.push(s16); } self.set[s as usize] = true; } return s16; }
        let to = want.unwrap_or_else(|| self.temp());
        if o as usize == self.f { self.op(O::CellGet, to, s16, 0); } else if o == 0 { self.op(O::Get, to, s16, 0); } else { let i = self.outer((o, s)); self.op(O::FreeGet, to, i, 0); }
        if want.is_some() { to } else { to | LAST }
    }
    fn is_reg(&self, n: u32) -> Option<u16> { let (_, o, s) = self.t.at[n as usize]; if o as usize == self.f && !self.is_shared(s) { Some(s as u16) } else { None } }
    fn store(&mut self, t: &'a E, v: u16) {
        match t {
            E::Name(n) => {
                let (_, o, s) = self.t.at[*n as usize]; let s16 = s as u16;
                if let Some(r) = self.is_reg(*n) { if v != r { self.op(O::Move, r, v, 0); } self.set[s as usize] = true; }
                else if o as usize == self.f { self.op(O::CellSet, s16, v, 0); } else if o == 0 { self.op(O::Set, s16, v, 0); } else { let i = self.outer((o, s)); self.op(O::FreeSet, i, v, 0); }
            }
            E::Tuple(t) | E::List(t) => { let b = self.top; self.unpack(t, v); self.top = b; }
            E::Sub(o, k, at) => { let b = self.top; let o = self.ex(o, None); if let E::Slice(p) = &**k { let c = self.bounds(p); self.loc = *at; self.op(O::SetSlice, o, c, v); } else { let k = self.ex(k, None); self.loc = *at; self.op(O::SetItem, o, k, v); } self.top = b; }
            E::Attr(o, n, at) => { let b = self.top; let o = self.ex(o, None); self.loc = *at; self.opx(O::SetAttr, o, v, 0, *n as usize); self.top = b; }
            _ => over("assigning to such a thing"),
        }
    }
    fn unpack(&mut self, t: &'a [E], v: u16) {
        // In a row, so that they go straight there.
        let base = self.top as u16; for _ in t { self.temp(); }
        if let Some(k) = t.iter().position(|e| matches!(e, E::Star(_))) { self.opx(O::Spread, base, v, k as u16, t.len() - k - 1); } else { self.op(O::Unpack, base, v, t.len() as u16); }
        self.stores(t, base);
    }
    fn stores(&mut self, t: &'a [E], base: u16) { for (i, e) in t.iter().enumerate() { self.store(if let E::Star(e) = e { e } else { e }, (base + i as u16) | LAST); } }

    // ---- statements ----
    fn block(&mut self, v: &'a [S]) { for s in v { self.stmt(s); } }
    /// Both ways meet: only what's set in each is set.
    fn meet(&mut self, a: Vec<bool>) { for (x, y) in self.set.iter_mut().zip(a) { *x &= y; } }
    fn stmt(&mut self, x: &'a S) {
        let base = self.top;
        match x {
            S::Expr(E::Const(_)) => {}
            S::Expr(E::Call(f, a, k, at)) if k.is_empty() && matches!((&**f, &a[..]), (E::Attr(_, n, _), [e]) if *n == N::append as u32 && !matches!(e, E::Star(_))) => { let E::Attr(o, _, dot) = &**f else { return }; let o = self.left(o, &a[0]); let v = self.ex(&a[0], None); self.loc = *at; let i = self.op(O::Append, o, v, 0); self.d.dots.push((i as u16, *dot)); }
            S::Expr(e) => { let r = self.ex(e, None); if r & LAST != 0 { self.op(O::Unset, r & !LAST, 0, 0); } }
            S::Assign(t, e) => self.assign(t, e),
            S::Aug(t, op, e, at) => self.aug(t, *op, e, *at),
            S::If(c, a, b) => {
                let no = self.test(c, false); let was = self.set.clone(); self.block(a);
                let done = matches!(a.last(), Some(S::Return(_) | S::Break | S::Continue | S::Raise(..)));
                if b.is_empty() { self.patch(&no); if done { self.set = was; } else { self.meet(was); } } else {
                    let j = if done { None } else { Some(self.jump(None)) }; self.patch(&no); let after = core::mem::replace(&mut self.set, was); self.block(b);
                    if matches!(b.last(), Some(S::Return(_) | S::Break | S::Continue | S::Raise(..))) { self.set = after; } else if !done { self.meet(after); }
                    if let Some(j) = j { self.patch(&[j]); }
                }
            }
            S::For(g, b, e) => { self.each(g, &mut |c| c.block(b), Some(e)); }
            S::While(c, b, e) => {
                // The test is at the end too, so that a round has one jump.
                let forever = matches!(c, E::Const(V::Bool(true))) || matches!(c, E::Const(V::Int(1)));
                let no = if forever { vec![] } else { self.test(c, false) };
                let was = self.set.clone(); let head = self.op(O::Loop, 0, 0, 0);
                self.loops.push(Loop { breaks: vec![], again: head, next: vec![], iter: vec![], outs: self.outs.len() }); self.block(b); let l = self.loops.pop().unwrap();
                self.patch(&l.next);
                if forever { self.jump(Some(l.again)); } else { for j in self.test(c, true) { self.aim(j, l.again); } }
                self.set = was; self.patch(&no); self.block(e); self.patch(&l.breaks);
            }
            S::Def(t, d) => { let r = self.fun(d, None); self.store(t, r); }
            S::Class(t, b, d, at) => { let b = b.as_ref().map(|b| self.ex(b, None)); if b.is_some_and(|b| b & CONST != 0 && !matches!(self.d.k[(b & !CONST) as usize], V::Class(_))) { over("such a base") } let b = b.unwrap_or_else(|| self.konst(V::None)); let i = self.sub(d); let r = self.temp(); self.loc = *at; self.opx(O::Class, r, b, i as u16, d.name as usize); self.store(t, r | LAST); }
            S::Return(e) => {
                if self.last.is_some() { over("a warning") }
                let mut r = match e { Some(e) => self.ex(e, None), None => self.konst(V::None) };
                // What it answers is settled before anything else is done.
                if !self.outs.is_empty() { if r & (CONST | LAST) == 0 { let t = self.temp(); self.op(O::Move, t, r, 0); r = t | LAST; } self.leave(0); } self.op(O::Return, 0, r, 0);
            }
            S::Break => { let l = self.loops.last().unwrap_or_else(|| over("break outside")); let (it, n) = (l.iter.clone(), l.outs); if self.last.is_some_and(|k| n < k) { over("a warning") } self.leave(n); for i in it { self.op(O::Done, i, 0, 0); } let j = self.jump(None); self.loops.last_mut().unwrap().breaks.push(j); }
            S::Continue => { let n = self.loops.last().unwrap_or_else(|| over("continue outside")).outs; if self.last.is_some_and(|k| n < k) { over("a warning") } self.leave(n); let j = self.jump(None); self.loops.last_mut().unwrap().next.push(j); }
            S::Import(t, v) => { let k = self.konst(v.clone()); self.store(t, k); }
            S::Assert(e, m, at) => {
                let ok = self.test(e, true); let k = self.konst(crate::err::class(N::AssertionError).unwrap());
                let x = match m { None => k, Some(m) => { let b = self.top as u16; self.temp(); self.temp(); self.op(O::Move, b, k, 0); self.into(m, b + 1); self.op(O::Call, b, b, 1); b | LAST } }; self.loc = *at; self.op(O::Raise, 0, x, 0); self.patch(&ok);
            }
            S::Block(b) => self.block(b),
            S::Del(E::Sub(o, k, at)) => { let o = self.ex(o, None); if let E::Slice(_) = **k { over("deleting a part") } let k = self.ex(k, None); self.loc = *at; self.op(O::DelItem, o, k, 0); }
            S::Del(E::Name(n)) => { let r = self.load(*n, None); let (_, o, s) = self.t.at[*n as usize]; if o as usize == self.f && r & LAST == 0 { self.op(O::Unset, r, 0, 0); self.set[s as usize] = false; } else { over("deleting such a variable") } }
            S::Del(E::Tuple(v)) => for e in v { if let E::Name(n) = e { let r = self.load(*n, None); if r & LAST != 0 { over("deleting such a variable") } self.op(O::Unset, r, 0, 0); self.set[r as usize] = false; } else { over("deleting such a thing") } },
            S::Del(..) => over("deleting such a thing"),
            S::Raise(x, y, at) => {
                let (x, mode) = match x { Some(x) => (self.ex(x, None), y.is_some() as usize), None => { if self.outs.iter().any(|o| matches!(o, Out::Handled(_))) { (self.konst(V::None), 2) } else { over("raising nothing") } } };
                let y = match y { Some(y) => self.ex(y, None), None => 0 }; self.loc = *at; self.opx(O::Raise, 0, x, y, mode);
            }
            S::Try(b, h, e, f) => if f.is_empty() { self.attempt(b, h, e); } else {
                let was = self.set.clone(); let j = self.guard(|c| { c.outs.push(Out::Last(f)); if h.is_empty() { c.block(b); } else { c.attempt(b, h, e); } c.outs.pop(); });
                let old = self.last.replace(self.outs.len()); self.block(f); let done = self.jump(None); let after = core::mem::replace(&mut self.set, was);
                // The same once more, for when something went wrong.
                self.patch(&[j]); let t = self.temp(); self.op(O::Caught, t, 0, 0); self.outs.push(Out::Handled(None)); let l = self.last.replace(self.outs.len()); self.block(f); self.last = l; self.outs.pop(); self.last = old; self.op(O::Over, 0, 0, 0); self.opx(O::Raise, 0, t | LAST, 0, 2); self.patch(&[done]); self.set = after;
            },
        }
        self.top = base;
    }
    /// Whether exceptions are caught here.
    fn guarded(&self) -> bool { !self.outs.is_empty() }
    /// What's between here and the n-th way out gets done.
    fn leave(&mut self, n: usize) {
        let mut rest = self.outs.split_off(n); let mut all = vec![];
        while let Some(o) = rest.pop() {
            match &o {
                Out::Tried => { self.op(O::Tried, 0, 0, 0); } Out::Handled(e) => { self.op(O::Over, 0, 0, 0); if let Some(E::Name(n)) = e { if let Some(r) = self.is_reg(*n) { self.op(O::Unset, r, 0, 0); } } }
                Out::Last(f) => { self.op(O::Tried, 0, 0, 0); let set = self.set.clone(); let l = core::mem::take(&mut self.loops); let old = self.last.replace(n); self.outs.append(&mut rest); let k = self.outs.len(); self.last = Some(k); self.block(f); rest = self.outs.split_off(n); self.last = old; self.loops = l; self.set = set; }
            }
            all.push(o);
        }
        all.reverse(); self.outs.append(&mut all);
    }
    /// Exceptions of what f makes jump to the answer.
    fn guard(&mut self, f: impl FnOnce(&mut C<'a>)) -> usize { let j = self.op(O::Try, self.top as u16, 0, 0); f(self); self.d.tries.push((j, self.here())); self.op(O::Tried, 0, 0, 0); j }
    fn attempt(&mut self, b: &'a [S], h: &'a [Except], e: &'a [S]) {
        let was = self.set.clone(); let j = self.guard(|c| { c.outs.push(Out::Tried); c.block(b); c.outs.pop(); });
        self.block(e); let mut done = vec![self.jump(None)]; self.patch(&[j]); let mut after = core::mem::replace(&mut self.set, was.clone());
        let x = self.temp(); self.op(O::Caught, x, 0, 0); let top = self.top; let mut open = true;
        for h in h {
            let no = h.kind.as_ref().map(|(k, at)| { let k = self.ex(k, None); let t = self.temp(); self.loc = *at; self.op(O::Fits, t, x, k); self.op(O::Unless, t | LAST, 0, 0) }); self.top = top; if no.is_none() { open = false; }
            if let Some(n) = &h.name { self.store(n, x); } self.outs.push(Out::Handled(h.name.as_ref())); self.block(&h.body); self.outs.pop();
            if let Some(E::Name(n)) = &h.name { if let Some(r) = self.is_reg(*n) { self.op(O::Unset, r, 0, 0); self.set[r as usize] = false; } }
            self.op(O::Over, 0, 0, 0); self.op(O::Unset, x, 0, 0);
            if !matches!(h.body.last(), Some(S::Return(_) | S::Break | S::Continue | S::Raise(..))) { for (a, b) in after.iter_mut().zip(&self.set) { *a &= b; } }
            done.push(self.jump(None)); self.set = was.clone(); if let Some(n) = no { self.patch(&[n]); }
        }
        if open { self.op(O::Over, 0, 0, 0); self.opx(O::Raise, 0, x | LAST, 0, 2); }
        self.patch(&done); self.set = after;
    }
    /// A read-modify-write with no expressions to evaluate between the two lookups.
    fn accumulate(&mut self, target: &E, e: &E) -> Option<()> {
        let (E::Sub(d, k, _), E::Bin(B::Add, left, by, at)) = (target, e) else { return None };
        let (E::Call(f, args, kw, _), E::Const(V::Int(by))) = (&**left, &**by) else { return None };
        let (E::Attr(obj, name, _), [E::Name(key), E::Const(V::Int(initial))], []) = (&**f, &args[..], &kw[..]) else { return None };
        let (E::Name(a), E::Name(b), E::Name(src)) = (&**d, &**k, &**obj) else { return None };
        let (d, k) = (self.is_reg(*a)?, self.is_reg(*b)?);
        if *name != N::get as u32 || d == k || self.is_reg(*src)? != d || self.is_reg(*key)? != k { return None; }
        self.load(*src, None); self.load(*key, None);
        let init = self.konst(V::Int(*initial)); let by = self.konst(V::Int(*by));
        self.loc = *at;
        self.opx(O::Accumulate, d, k, init, by as usize);
        Some(())
    }
    fn assign(&mut self, t: &'a [(E, P)], e: &'a E) {
        if t.len() == 1 && self.accumulate(&t[0].0, e).is_some() { return; }
        if let (1, Some(r)) = (t.len(), if let E::Name(n) = &t[0].0 { self.is_reg(*n) } else { None }) { if self.direct(e) { let v = self.ex(e, Some(r)); if v != r { self.op(O::Move, r, v, 0); } self.set[r as usize] = true; return; } }
        // a, b = b, a needs no tuple.
        if let ([(E::Tuple(t), _)], E::Tuple(v)) = (t, e) { if t.len() == v.len() && !t.iter().chain(v).any(|e| matches!(e, E::Star(_))) { let b = self.row(v); return self.stores(t, b); } }
        let mut v = self.ex(e, None);
        if t.len() > 1 && v & LAST != 0 { v &= !LAST; }
        for (i, (x, at)) in t.iter().enumerate() { self.loc = *at; let l = if t.len() > 1 && i + 1 == t.len() && v & CONST == 0 && v as usize >= self.d.vars { LAST } else { 0 }; self.store(x, v | l); }
    }
    /// Whether it can be worked out in the variable's own register: only at the end is that written.
    fn direct(&self, e: &E) -> bool { matches!(e, E::Bin(..) | E::Sub(..) | E::Neg(..) | E::Call(..) | E::Attr(..) | E::Tuple(_) | E::Text(_) | E::Not(_)) || matches!(e, E::List(v) if !v.iter().any(|e| matches!(e, E::Star(_)))) }
    /// Side by side in registers of their own.
    fn row(&mut self, v: &'a [E]) -> u16 { let b = self.top as u16; for _ in v { self.temp(); } for (i, e) in v.iter().enumerate() { self.into(e, b + i as u16); } b }
    fn into(&mut self, e: &'a E, r: u16) { let top = self.top; let v = self.ex(e, Some(r)); if v != r && v != r | LAST { self.op(O::Move, r, v, 0); } self.top = top; }
    fn aug(&mut self, t: &'a E, op: B, e: &'a E, at: P) {
        match t {
            E::Name(n) => {
                if let Some(r) = self.is_reg(*n) { self.load(*n, None); if self.moving(r) && !pure(e) { let o = self.temp(); self.op(O::Move, o, r, 0); let v = self.ex(e, None); self.loc = at; self.grow(op, o, v); self.op(O::Move, r, o | LAST, 0); } else { let v = self.ex(e, None); self.loc = at; self.grow(op, r, v); } return; }
                let o = self.load(*n, None); let v = self.ex(e, None); let r = o & !LAST; self.grow(op, r, v); self.store(t, r | LAST);
            }
            E::Sub(o, k, p) => {
                if let E::Slice(_) = **k { over("changing a part") }
                let o = self.keep(o); let k = self.keep(k); let r = self.temp(); self.loc = *p; self.op(O::Item, r, o & !LAST, k & !LAST); let v = self.ex(e, None); self.loc = at; self.grow(op, r, v); self.loc = *p; self.op(O::SetItem, o, k, r | LAST);
            }
            E::Attr(o, n, p) => { let o = self.keep(o); let r = self.temp(); self.loc = *p; self.opx(O::Attr, r, o & !LAST, 0, *n as usize); let v = self.ex(e, None); self.loc = at; self.grow(op, r, v); self.loc = *p; self.opx(O::SetAttr, o, r | LAST, 0, *n as usize); }
            _ => over("changing such a thing"),
        }
    }
    fn grow(&mut self, op: B, r: u16, v: u16) { if matches!(op, B::Add | B::Or | B::And | B::Sub | B::Xor) { let i = self.op(O::Grow, r, v, 0); self.d.ops[i].w.set(op as u8); } else { let i = self.op(ar(op), r, r, v); self.d.ops[i].w.set(1); } }
    /// Whether a function may change this variable at any call.
    fn moving(&self, r: u16) -> bool { self.f == 0 && self.globals.get(r as usize) == Some(&true) }
    /// Used twice: a value that stays the same while the rest is worked out.
    fn keep(&mut self, e: &'a E) -> u16 { match e { E::Const(_) => self.ex(e, None), E::Name(n) if self.is_reg(*n).is_some_and(|r| !self.moving(r)) => self.load(*n, None), _ => { let r = self.temp(); self.into(e, r); r | LAST } } }

    // ---- loops ----
    /// Whether it calls the builtin n, with some arguments.
    fn builtin<'e>(&self, e: &'e E, n: N, args: core::ops::Range<usize>) -> Option<&'e [E]> { if let E::Call(f, a, k, _) = e { if let E::Name(f) = &**f { let (_, o, s) = self.t.at[*f as usize]; if o == BUILTIN && s == n as u32 && k.is_empty() && args.contains(&a.len()) && !a.iter().any(|e| matches!(e, E::Star(_) | E::Comp(3, ..) | E::Gen(..))) { return Some(a); } } } None }
    fn start(&mut self, i: &'a E, it: u16, at: P) {
        if let (Some(a), E::Call(_, _, _, p)) = (self.builtin(i, N::range, 1..4), i) { let b = self.row(a); self.loc = *p; self.op(O::Range, it, b, a.len() as u16); return; }
        let v = match i { E::Call(f, a, k, p) => if let E::Attr(o, n, dot) = &**f { self.method(o, *n, a, k, None, true, *p, *dot) } else { self.ex(i, None) }, E::First => { self.loc = at; 0 } _ => self.ex(i, None) };
        self.loc = at; self.op(O::Iter, it, v, 0);
    }
    fn each(&mut self, g: &'a Go, body: &mut dyn FnMut(&mut C<'a>), last: Option<&'a [S]>) {
        let (t, i) = (&g.to, &g.of);
        let base = self.top;
        let row = match t { E::Tuple(v) if v.len() > 1 && !v.iter().any(|e| matches!(e, E::Star(_))) => Some(&v[..]), _ => None };
        // A few pairs that are written out: once through for each, without making them.
        if let (Some(w), E::Tuple(v) | E::List(v)) = (row, i) { if !self.flat && (1..9).contains(&v.len()) && v.iter().all(|e| matches!(e, E::Tuple(x) | E::List(x) if x.len() == w.len() && !x.iter().any(|e| matches!(e, E::Star(_))))) { return self.unroll(w, v, body, last); } }
        // zip() and enumerate() count and step here.
        let (mut from, mut count): (Vec<&'a E>, _) = (vec![i], None);
        if let Some(w) = row { if let Some(a) = self.builtin(i, N::zip, 2..5) { if a.len() == w.len() { from = a.iter().collect(); } } if w.len() == 2 { if let Some(a) = self.builtin(i, N::enumerate, 1..3) { from = vec![&a[0]]; count = Some(a.get(1)); } } }
        let its: Vec<u16> = from.iter().map(|_| { let r = self.temp(); self.temp(); self.temp(); r }).collect(); let counter = count.map(|_| self.temp()); let hold = self.top;
        for (e, it) in from.iter().zip(&its) { self.start(e, *it, g.start); self.top = hold; }
        if let (Some(c), Some(e)) = (counter, count) { match e { Some(e) => self.into(e, c), None => { let z = self.konst(V::Int(0)); self.op(O::Move, c, z, 0); } } }
        let many = its.len() > 1 || counter.is_some();
        let enter = self.jump(None); let head = self.op(O::Loop, 0, 0, 0); let was = self.set.clone();
        // The step is at the end of a round; the first one jumps there.
        self.loops.push(Loop { breaks: vec![], again: head, next: vec![enter], iter: its.clone(), outs: self.outs.len() });
        let own = if let E::Name(n) = t { self.is_reg(*n) } else { None };
        let to = own.unwrap_or(self.top as u16); if own.is_none() { for _ in 0..row.map_or(1, |r| r.len()) { self.temp(); } }
        self.loc = g.at; if let Some(r) = own { self.set[r as usize] = true; } else if let Some(v) = row { self.stores(v, to); } else { self.store(t, to | LAST); }
        self.top = hold;
        body(self);
        let l = self.loops.pop().unwrap(); self.patch(&l.next); self.loc = g.from;
        if many {
            let ends: Vec<usize> = its.iter().enumerate().map(|(k, it)| self.op(O::Next, to + k as u16 + counter.is_some() as u16, *it, 0)).collect();
            if let Some(c) = counter { self.op(O::Move, to, c, 0); let one = self.konst(V::Int(1)); self.op(O::Add, c, c, one); }
            self.jump(Some(l.again)); let mut out = vec![];
            // One of them is at its end: the values of those before it and the others go.
            for (k, e) in ends.iter().enumerate() { self.patch(&[*e]); for j in 0..k { self.op(O::Unset, to + j as u16, 0, 0); } for (j, it) in its.iter().enumerate() { if j != k { self.op(O::Done, *it, 0, 0); } } if k + 1 < ends.len() { out.push(self.jump(None)); } }
            self.patch(&out);
        } else { let n = if let Some(v) = row { self.loc = g.at; self.opx(O::NextAll, to, its[0], 0, v.len()) } else { self.op(O::Next, to, its[0], 0) }; self.jump(Some(l.again)); self.patch(&[n]); }
        self.set = was;
        if let Some(e) = last { self.block(e); }
        self.patch(&l.breaks); self.top = base;
    }
    fn unroll(&mut self, t: &'a [E], v: &'a [E], body: &mut dyn FnMut(&mut C<'a>), last: Option<&'a [S]>) {
        let base = self.top; let all: Vec<&'a E> = v.iter().flat_map(|e| if let E::Tuple(x) | E::List(x) = e { x.iter() } else { [].iter() }).collect();
        let b = self.top as u16; for _ in &all { self.temp(); } for (i, e) in all.iter().enumerate() { self.into(e, b + i as u16); }
        let was = self.set.clone(); let mut breaks = vec![]; let top = self.top; self.flat = true;
        for i in 0..v.len() {
            self.stores(t, b + (i * t.len()) as u16); self.loops.push(Loop { breaks: vec![], again: 0, next: vec![], iter: vec![], outs: self.outs.len() }); body(self); let l = self.loops.pop().unwrap();
            // Leaving early leaves the rest of the values behind.
            if !l.breaks.is_empty() { let go = self.jump(None); self.patch(&l.breaks); for r in b as usize + (i + 1) * t.len()..top { self.op(O::Unset, r as u16, 0, 0); } breaks.push(self.jump(None)); self.patch(&[go]); }
            self.patch(&l.next); self.top = top;
        }
        self.flat = false; self.set = was; if let Some(e) = last { self.block(e); } self.patch(&breaks); self.top = base;
    }
    fn comp(&mut self, v: &'a [Go], give: &mut dyn FnMut(&mut C<'a>)) {
        let Some(g) = v.first() else { return give(self) };
        self.each(g, &mut |c| { let top = c.top; for e in &g.ifs { let j = c.test(e, false); c.loops.last_mut().unwrap().next.extend(j); } c.comp(&v[1..], give); c.top = top; }, None);
    }

    // ---- conditions ----
    /// Jumps if e is `on`; the jumps to be aimed.
    fn test(&mut self, e: &'a E, on: bool) -> Vec<usize> {
        match e {
            E::Not(e) => self.test(e, !on),
            E::And(a, b) | E::Or(a, b) => { let and = matches!(e, E::And(..)); if and != on { let mut v = self.test(a, on); let was = self.set.clone(); v.extend(self.test(b, on)); self.meet(was); v } else { let skip = self.test(a, !on); let was = self.set.clone(); let v = self.test(b, on); self.meet(was); self.patch(&skip); v } }
            E::Cmp(a, v, at) if v.len() > 1 => {
                let base = self.top; let mut l = self.ex(a, None); let mut out = vec![];
                for (i, (op, b)) in v.iter().enumerate() {
                    let last = i + 1 == v.len(); let r = if last || matches!(b, E::Const(_)) || matches!(b, E::Name(_)) && v[i + 1..].iter().all(|x| pure(&x.1)) { self.ex(b, None) } else { self.keep(b) }; let t = self.temp(); self.loc = *at;
                    self.op(ar(*op), t, l, if last { r } else { r & !LAST });
                    if last { if on { out.push(self.op(O::When, t | LAST, 0, 0)); } else { out.push(self.op(O::Unless, t | LAST, 0, 0)); } } else {
                        let kept = r & LAST != 0;
                        if on || kept { let go = self.op(O::When, t | LAST, 0, 0); if kept { self.op(O::Unset, r & !LAST, 0, 0); } let j = self.jump(None); if on { /* It's false: past the rest. */ out.push(j | 1 << 40); } else { out.push(j); } self.patch(&[go]); } else { out.push(self.op(O::Unless, t | LAST, 0, 0)); }
                    }
                    l = r;
                }
                let past: Vec<usize> = out.iter().filter(|j| **j >> 40 != 0).map(|j| j & !(1 << 40)).collect(); self.patch(&past); out.retain(|j| j >> 40 == 0);
                self.top = base; out
            }
            E::Const(v) if !matches!(v, V::Undef) => { if crate::vm::truth(v) == on { vec![self.jump(None)] } else { vec![] } }
            _ => { let base = self.top; let r = self.ex(e, None); self.top = base; vec![self.op(if on { O::When } else { O::Unless }, r, 0, 0)] }
        }
    }

    // ---- expressions ----
    fn sub(&mut self, d: &'a Def) -> usize {
        let mut c = C::new(self.t, d.scope, self.shared, self.globals);
        // Parameters are the first variables.
        c.d.name = d.name; let own = if d.name == u32::MAX { "<lambda>".into() } else if d.name == u32::MAX - 1 { "<genexpr>".into() } else { String::from_utf8_lossy(self.t.syms[d.name as usize]) }; c.d.full = if self.d.def == 0 { own.into_owned() } else if self.d.class { format!("{}.{own}", self.d.full) } else { format!("{}.<locals>.{own}", self.d.full) }; c.d.params = d.params.clone(); c.d.only = d.only; c.d.star = d.star; c.d.kw = d.kw; c.d.gen = d.gen; c.d.class = self.t.scopes[d.scope].class;
        for i in (0..d.params.len() as u32).chain(d.star).chain(d.kw) { c.set[i as usize] = true; }
        for (f, s) in self.shared { if *f as usize == d.scope { c.op(O::Share, *s as u16, 0, 0); } }
        c.block(&d.body);
        let free = core::mem::take(&mut c.free);
        c.d.free = free.iter().map(|v| if v.0 as usize == self.f { (true, v.1 as u16) } else { (false, self.outer(*v)) }).collect();
        self.d.inner.push(c.end()); self.d.inner.len() - 1
    }
    fn fun(&mut self, d: &'a Def, want: Option<u16>) -> u16 { let b = self.row(&d.defaults); let i = self.sub(d); let r = want.unwrap_or_else(|| self.temp()); self.opx(O::Fun, r, b, i as u16, d.defaults.len()); if want.is_some() { r } else { r | LAST } }
    /// The left of two, safe from what the right one does.
    fn left(&mut self, a: &'a E, b: &'a E) -> u16 { let r = self.ex(a, None); if r & (LAST | CONST) == 0 && !pure(b) && (self.moving(r) || has_put(b)) { let t = self.temp(); self.op(O::Move, t, r, 0); return t | LAST; } r }
    fn bounds(&mut self, p: &'a [Option<E>; 3]) -> u16 { let b = self.top as u16; for _ in 0..3 { self.temp(); } for (i, e) in p.iter().enumerate() { match e { Some(e) => self.into(e, b + i as u16), None => { let k = self.konst(V::None); self.op(O::Move, b + i as u16, k, 0); } } } b }
    /// Where the value ends up: in `want`, or wherever it is anyway.
    fn ex(&mut self, e: &'a E, want: Option<u16>) -> u16 {
        let base = self.top;
        // The result takes the first free register, once what it's made of is gone.
        macro_rules! done { ($($o:tt)*) => {{ self.top = base; let r = want.unwrap_or_else(|| self.temp()); { let $crate::code::Emit(f) = $($o)*; f(self, r); } if want.is_some() { r } else { r | LAST } }} }
        match e {
            E::Const(v) => self.konst(v.clone()),
            E::Name(n) => self.load(*n, want),
            E::Bin(op, a, b, at) => { let x = self.left(a, b); let y = self.ex(b, None); self.loc = *at; done!(Emit(|c: &mut C, r| { c.op(ar(*op), r, x, y); })) }
            E::Neg(a, k, at) => { let x = self.ex(a, None); self.loc = *at; done!(Emit(|c: &mut C, r| { c.opx(O::Neg, r, x, 0, *k as usize); })) }
            E::Cmp(..) | E::Not(_) if !matches!(e, E::Cmp(_, v, _) if v.len() == 1) => {
                let j = self.test(e, false); self.top = base; let r = want.unwrap_or_else(|| self.temp());
                let (y, n) = (self.konst(V::Bool(true)), self.konst(V::Bool(false))); self.op(O::Move, r, y, 0); let k = self.jump(None); self.patch(&j); self.op(O::Move, r, n, 0); self.patch(&[k]); if want.is_some() { r } else { r | LAST }
            }
            E::Cmp(a, v, at) => { let x = self.left(a, &v[0].1); let y = self.ex(&v[0].1, None); self.loc = *at; done!(Emit(|c: &mut C, r| { c.op(ar(v[0].0), r, x, y); })) }
            E::And(a, b) | E::Or(a, b) => { let r = self.temp(); self.into(a, r); let j = self.op(if matches!(e, E::And(..)) { O::Unless } else { O::When }, r, 0, 0); let was = self.set.clone(); self.into(b, r); self.meet(was); self.patch(&[j]); r | LAST }
            E::If(c, a, b) => { let r = self.temp(); let no = self.test(c, false); let was = self.set.clone(); self.into(a, r); let j = self.jump(None); self.patch(&no); let one = core::mem::replace(&mut self.set, was); self.into(b, r); self.meet(one); self.patch(&[j]); r | LAST }
            E::Attr(o, n, at) => { let o = self.ex(o, None); let n = *n as usize; self.loc = *at; done!(Emit(|c: &mut C, r| { c.opx(O::Attr, r, o, 0, n); })) }
            E::Sub(o, k, at) => if let E::Slice(p) = &**k { let o = if p.iter().flatten().all(pure) { self.ex(o, None) } else { let t = self.temp(); self.into(o, t); t | LAST }; let c0 = self.bounds(p); self.loc = *at; done!(Emit(|c: &mut C, r| { c.op(O::Slice, r, o, c0); })) } else { let x = self.left(o, k); let y = self.ex(k, None); self.loc = *at; done!(Emit(|c: &mut C, r| { c.op(O::Item, r, x, y); })) },
            E::Call(f, a, k, at) => {
                if let E::Attr(o, n, dot) = &**f { return self.method(o, *n, a, k, want, false, *at, *dot); }
                if let (E::Name(n), [E::Comp(3, g, v, _)], true) = (&**f, &a[..], k.is_empty()) { let (_, o, s) = self.t.at[*n as usize]; if o == BUILTIN { let f = known(s).unwrap(); if let Some(r) = self.gathered(f, g, v, None, if let N::any | N::all = f { self.t.spots[*n as usize] } else { *at }) { return r; } } }
                if let (E::Name(n), [E::Comp(3, g, v, _), d], true) = (&**f, &a[..], k.is_empty()) { let (_, o, s) = self.t.at[*n as usize]; if o == BUILTIN && known(s) == Some(N::next) { if let Some(r) = self.gathered(N::next, g, v, Some(d), *at) { return r; } } }
                if a.iter().any(|e| matches!(e, E::Star(_))) || k.iter().any(|k| k.0.is_none()) {
                    let b = self.top as u16; for _ in 0..3 { self.temp(); } self.into(f, b); let l = self.many(a, false, *at); if l != b + 1 { self.op(O::Move, b + 1, l, 0); }
                    self.op(O::Dict, b + 2, 0, 0); for (n, e) in k { let v = self.ex(e, None); match n { Some(n) => { let n = crate::val::s(self.t.syms[*n as usize]); let n = self.konst(n); self.op(O::Put, b + 2, n, v); } None => { self.op(O::PutAll, b + 2, v, 0); } } self.top = b as usize + 3; }
                    self.loc = *at; return done!(Emit(|c: &mut C, r| { c.op(O::CallAll, r, b, 0); }));
                }
                if let (E::Name(n), true) = (&**f, k.is_empty()) { let (_, o, s) = self.t.at[*n as usize]; if o == BUILTIN && s <= N::frozenset as u32 { let b = self.top as u16; for _ in a { self.temp(); } let plain = !matches!(known(s), Some(N::next | N::iter | N::print | N::type_ | N::isinstance | N::repr | N::str | N::bool | N::len)); let own = if let (Some(N::list | N::tuple | N::set), [_]) = (known(s), &a[..]) { self.t.spots[*n as usize] } else { *at }; for (i, e) in a.iter().enumerate() { self.arg(e, b + i as u16, plain, own); } self.loc = *at; return done!(Emit(|c: &mut C, r| { c.opx(O::Builtin, r, b, a.len() as u16, s as usize); })); } }
                let b = self.top as u16; for _ in 0..1 + a.len() + k.len() { self.temp(); }
                self.into(f, b); let plain = if let E::Name(n) = &**f { let (_, o, s) = self.t.at[*n as usize]; o == BUILTIN && !matches!(known(s), Some(N::next | N::iter | N::print | N::type_ | N::isinstance | N::repr | N::str | N::bool | N::len)) } else { false };
                for (i, e) in a.iter().chain(k.iter().map(|k| &k.1)).enumerate() { self.arg(e, b + 1 + i as u16, plain, *at); }
                self.loc = *at; let n = (a.len() + k.len()) as u16;
                if k.is_empty() { done!(Emit(|c: &mut C, r| { c.op(O::Call, r, b, n); })) } else { self.d.calls.push(k.iter().map(|k| k.0.unwrap()).collect()); let i = self.d.calls.len(); done!(Emit(|c: &mut C, r| { c.opx(O::CallNamed, r, b, n, i); })) }
            }
            E::Tuple(v) | E::List(v) | E::Set(v, _) => {
                if v.iter().any(|e| matches!(e, E::Star(_))) { let l = self.many(v, matches!(e, E::Set(..)), self.loc); if let E::Tuple(_) = e { self.op(O::Freeze, l & !LAST, 0, 0); } return l; }
                if let E::Tuple(v) = e { if v.iter().all(|e| matches!(e, E::Const(_))) { let t = v.iter().map(|e| if let E::Const(v) = e { v.clone() } else { V::None }).collect(); return self.konst(tuple(t)); } }
                let o = match e { E::Tuple(_) => O::Tuple, E::List(_) => O::List, _ => O::SetOf }; let b = self.row(v); if let E::Set(_, at) = e { self.loc = *at; } done!(Emit(|c: &mut C, r| { c.op(o, r, b, v.len() as u16); }))
            }
            E::Dict(v, at) => {
                if v.iter().all(|x| x.0.is_some()) && v.len() < 200 { let b = self.top as u16; for _ in 0..v.len() * 2 { self.temp(); } for (i, (k, x)) in v.iter().enumerate() { self.into(k.as_ref().unwrap(), b + i as u16 * 2); self.into(x, b + i as u16 * 2 + 1); } self.loc = *at; return done!(Emit(|c: &mut C, r| { c.op(O::Dict, r, b, v.len() as u16); })); }
                let r = self.temp(); self.op(O::Dict, r, 0, 0); for (k, x) in v { let top = self.top; match k { Some(k) => { let t = self.temp(); self.into(k, t); let x = self.ex(x, None); self.op(O::Put, r, t | LAST, x); } None => { let x = self.ex(x, None); self.op(O::PutAll, r, x, 0); } } self.top = top; } r | LAST
            }
            E::Slice(_) => { over("a slice by itself") }
            E::Lambda(d) => { let r = self.fun(d, want); if want.is_none() && r & !LAST != base as u16 { self.top = base; let t = self.temp(); self.op(O::Move, t, r, 0); return t | LAST; } r }
            E::Comp(3, ..) | E::First => over("a generator for a function of the script's"),
            E::Gen(d, x, at) => { let b = self.top as u16; for _ in 0..3 { self.temp(); } let i = self.sub(d); self.opx(O::Fun, b, 0, i as u16, 0); self.into(x, b + 2); self.loc = *at; self.opx(O::Builtin, b + 1, b + 2, 1, N::iter as usize); done!(Emit(|c: &mut C, r| { c.op(O::Call, r, b, 1); })) }
            E::Comp(k, g, v, at) => self.listing(*k, g, v, *at, None),
            E::Text(v) => { let (b, n) = self.text(v); done!(Emit(|c: &mut C, r| { c.op(O::Format, r, b, n); })) }
            E::Star(_) | E::Not(_) => over("a star"),
            E::Put(t, x) => { let r = self.temp(); self.into(x, r); self.store(t, r); r | LAST }
            E::File(x) => { let r = self.temp(); self.into(x, r); self.op(O::IsFile, r, 0, 0); r | LAST }
            E::Yield(x, all, at) => {
                let v = match x { Some(x) => self.ex(x, None), None => self.konst(V::None) };
                if *all { if self.guarded() { over("yield in try") } self.loc = *at; self.top = base; let it = self.temp(); self.temp(); self.temp(); self.op(O::Iter, it, v, 0); let t = self.temp(); let h = self.op(O::Next, t, it, 0); self.op(O::Yield, 0, t | LAST, 0); self.jump(Some(h)); self.patch(&[h]); self.top = base; } else { if self.guarded() { over("yield in try") } self.op(O::Yield, 0, v, 0); }
                self.konst(V::None)
            }
        }
    }
    /// What only gets gone through may be a list instead of a generator.
    fn arg(&mut self, e: &'a E, r: u16, plain: bool, at: P) { if let (E::Comp(3, g, v, p), true) = (e, plain) { let top = self.top; let x = self.listing(0, g, v, *p, Some(at)); self.op(O::Move, r, x, 0); self.top = top; } else { self.into(e, r); } }
    /// Gen: where it's used, if it's a generator there.
    fn listing(&mut self, k: u8, g: &'a [E], v: &'a [Go], at: P, gen: Option<P>) -> u16 {
        let r = self.temp(); self.op(match k { 0 => O::List, 1 => O::SetOf, _ => O::Dict }, r, 0, 0);
        self.comp(v, &mut |c| { let top = c.top; if k == 2 { let t = c.temp(); c.into(&g[0], t); let x = c.ex(&g[1], None); c.loc = at; c.op(O::Put, r, t | LAST, x); } else { let x = c.ex(&g[0], None); c.loc = at; c.op(if k == 1 { O::Join } else { O::Push }, r, x, 0); } c.top = top; });
        if let Some(at) = gen { self.within(r as usize, at); }
        r | LAST
    }
    /// All since the first loop began belongs to a generator.
    fn within(&mut self, r: usize, at: P) { let n = self.here(); let i = (0..n).rev().find(|i| matches!(self.d.ops[*i].o, O::Iter | O::Range) && self.d.ops[*i].a as usize <= r + 2).unwrap_or(n); self.d.gens.push((i + 1, n, at)); }
    fn many(&mut self, v: &'a [E], set: bool, at: P) -> u16 { let r = self.temp(); self.op(if set { O::SetOf } else { O::List }, r, 0, 0); for e in v { let top = self.top; if let E::Star(e) = e { if set { over("a star in a set") } let x = self.ex(e, None); self.loc = at; self.op(O::PushAll, r, x, 0); } else { let x = self.ex(e, None); self.op(if set { O::Join } else { O::Push }, r, x, 0); } self.top = top; } r | LAST }
    #[allow(clippy::too_many_arguments)]
    fn method(&mut self, o: &'a E, n: u32, a: &'a [E], k: &'a [(Option<u32>, E)], want: Option<u16>, lazy: bool, at: P, dot: P) -> u16 {
        let base = self.top;
        if a.iter().any(|e| matches!(e, E::Star(_))) || k.iter().any(|k| k.0.is_none()) {
            let b = self.top as u16; for _ in 0..3 { self.temp(); } let x = self.ex(o, None); self.loc = dot; self.opx(O::Attr, b, x, 0, n as usize); let l = self.many(a, false, at); self.op(O::Move, b + 1, l, 0); self.op(O::Dict, b + 2, 0, 0);
            for (n, e) in k { let v = self.ex(e, None); match n { Some(n) => { let n = crate::val::s(self.t.syms[*n as usize]); let n = self.konst(n); self.op(O::Put, b + 2, n, v); } None => { self.op(O::PutAll, b + 2, v, 0); } } self.top = b as usize + 3; }
            self.loc = at; self.top = base; let r = want.unwrap_or_else(|| self.temp()); self.op(O::CallAll, r, b, 0); return if want.is_some() { r } else { r | LAST };
        }
        // A register before it is for a function that belongs to a class.
        self.temp(); let b = self.top as u16; for _ in 0..1 + a.len() + k.len() { self.temp(); }
        self.into(o, b);
        let plain = matches!(known(n), Some(N::join | N::extend | N::update | N::union | N::writelines));
        for (i, e) in a.iter().chain(k.iter().map(|k| &k.1)).enumerate() { self.arg(e, b + 1 + i as u16, plain, at); }
        self.loc = at; self.top = base; let r = want.unwrap_or_else(|| self.temp()); let c = (a.len() + k.len()) as u16;
        let i = if k.is_empty() { self.opx(O::Method, r, b, c, n as usize) } else { self.d.calls.push(k.iter().map(|k| k.0.unwrap()).collect()); let i = self.d.calls.len(); let j = self.opx(O::MethodNamed, r, b, c, n as usize); self.d.ops[j].t.set(i as u8); if i > 255 { over("a huge function") } j };
        self.d.ops[i].w.set(lazy as u8); self.d.dots.push((i as u16, dot));
        if want.is_some() { r } else { r | LAST }
    }
    /// sum(x for ...) and the like, without a list in between.
    fn gathered(&mut self, f: N, g: &'a [E], v: &'a [Go], or: Option<&'a E>, at: P) -> Option<u16> {
        let r = self.temp();
        match f {
            N::sum => { let z = self.konst(V::Int(0)); self.temp(); let n = self.konst(V::None); self.op(O::Move, r, z, 0); self.op(O::Move, r + 1, n, 0); self.comp(v, &mut |c| { let top = c.top; let x = c.ex(&g[0], None); c.loc = at; c.op(O::Sum, r, x, 0); c.top = top; }); self.within(r as usize, at); self.op(O::Sum, r, r, 1); self.top = r as usize + 1; }
            N::min | N::max => { self.op(O::Unset, r, 0, 0); self.comp(v, &mut |c| { let top = c.top; let x = c.ex(&g[0], None); c.loc = at; c.op(O::Best, r, x, (f == N::max) as u16); c.top = top; }); self.within(r as usize, at); self.loc = at; self.op(O::Best, r, r, 2 + (f == N::max) as u16); }
            N::any | N::all => {
                let on = f == N::any; let (y, n) = (self.konst(V::Bool(on)), self.konst(V::Bool(!on)));
                self.op(O::Move, r, y, 0); let mut out = vec![]; self.comp(v, &mut |c| { let j = c.test(&g[0], on); let past = c.jump(None); c.patch(&j); for i in (0..v.len()).rev() { let k = c.loops[c.loops.len() - v.len() + i].iter.clone(); for k in k { c.op(O::Done, k, 0, 0); } } out.push(c.jump(None)); c.patch(&[past]); });
                self.within(r as usize, at); self.op(O::Move, r, n, 0); self.patch(&out);
            }
            N::next => {
                let mut out = vec![]; self.comp(v, &mut |c| { c.into(&g[0], r); for i in (0..v.len()).rev() { let k = c.loops[c.loops.len() - v.len() + i].iter.clone(); for k in k { c.op(O::Done, k, 0, 0); } } out.push(c.jump(None)); });
                self.within(r as usize, at); self.loc = at; match or { Some(e) => self.into(e, r), None => { let k = self.konst(crate::err::class(N::StopIteration).unwrap()); self.op(O::Raise, 0, k, 0); } } self.patch(&out);
            }
            _ => { self.top = r as usize; return None; }
        }
        Some(r | LAST)
    }
    fn text(&mut self, v: &'a [Piece]) -> (u16, u16) {
        // Each piece: text before it, how it's shown, and its format, if that's fixed.
        let b = self.top as u16; let mut f: Vec<(Vec<u8>, u8, u16, P)> = vec![]; let mut lit = vec![];
        let n = v.iter().filter(|p| matches!(p, Piece::Val(..))).count(); for _ in 0..n * 2 { self.temp(); }
        let mut i = 0;
        for p in v { match p { Piece::Lit(t) => lit.extend(t), Piece::Val(e, c, spec, at) => {
            self.into(e, b + i * 2);
            let k = match &spec[..] { [] => self.konst(V::None), [Piece::Lit(t)] => self.konst(crate::val::s(t)), _ => { let top = self.top; let (x, n) = self.text(spec); self.op(O::Format, b + i * 2 + 1, x, n); self.top = top; (b + i * 2 + 1) | LAST } };
            f.push((core::mem::take(&mut lit), *c, k, *at)); self.loc = *at; i += 1;
        } } }
        f.push((lit, 0, 0, (0, 0))); self.d.formats.push(f); (b, self.d.formats.len() as u16 - 1)
    }
}
struct Emit<F>(F);
fn has_put(e: &E) -> bool { !pure(e) && match e { E::Put(..) | E::Comp(..) | E::Gen(..) | E::Yield(..) => true, E::Call(f, a, k, _) => has_put(f) || a.iter().any(has_put) || k.iter().any(|k| has_put(&k.1)), E::Bin(_, a, b, _) | E::And(a, b) | E::Or(a, b) | E::Sub(a, b, _) => has_put(a) || has_put(b), E::Attr(a, ..) | E::Neg(a, ..) | E::Not(a) => has_put(a), E::Cmp(a, v, _) => has_put(a) || v.iter().any(|v| has_put(&v.1)), E::Tuple(v) | E::List(v) => v.iter().any(has_put), E::Text(_) | E::Slice(_) | E::Dict(..) | E::Set(..) | E::Lambda(_) => true, _ => true } }
