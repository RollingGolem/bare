// Runs the code, and what its instructions do.
use crate::prelude::*;
use crate::{code::*, files, g, iter::*, jit, over, parse::Op as B, text, val::*};
use core::ptr;

pub fn truth(v: &V) -> bool { match v { V::Bool(b) => *b, V::None => false, V::Int(i) => *i != 0, V::Float(f) => *f != 0.0, V::Short(n, _) => *n > 0, V::Str(_) => true, V::Bytes(s) => !s.b().is_empty(), V::List(l) => l.len() > 0, V::Tuple(l) => !l.is_empty(), V::Dict(d) | V::Set(d) => d.n > 0, V::Range(_) | V::View(_) => len(v) > 0, V::Undef => over("an unset name"), _ => true } }
pub fn len(v: &V) -> usize { match v { V::Short(..) | V::Str(_) => v.text().unwrap().len(), V::Bytes(s) => s.b().len(), V::List(l) => l.len(), V::Tuple(l) => l.len(), V::Dict(d) | V::Set(d) => d.len(), V::View(d) => d.0.len(), V::Range(r) => { let (a, b, s) = **r; if s > 0 && b > a { ((b - a - 1) / s + 1) as usize } else if s < 0 && a > b { ((a - b - 1) / -s + 1) as usize } else { 0 } } _ => over("the length of such a thing") } }
pub fn index(i: i64, n: usize) -> usize { let j = if i < 0 { i + n as i64 } else { i }; if j < 0 || j >= n as i64 { over("beyond the end") } j as usize }

// ---- registers ----
#[inline(always)]
unsafe fn see<'a>(c: &'static Code, r: *mut V, x: u16) -> &'a V { if x & CONST != 0 { &*c.k.as_ptr().add((x & !CONST) as usize) } else { &*r.add((x & !LAST) as usize) } }
/// The value itself, out of its register if nobody needs it afterwards.
#[inline(always)]
unsafe fn take(c: &'static Code, r: *mut V, x: u16) -> V { if x & CONST == 0 && x & LAST != 0 { let p = r.add((x & !LAST) as usize); let v = ptr::read(p); *(p as *mut u8) = 0; v } else { see(c, r, x).clone() } }
#[inline(always)]
unsafe fn put(r: *mut V, x: u16, v: V) { let p = r.add(x as usize); let old = ptr::replace(p, v); if old.tag() >= HEAP { drop(old); } else { core::mem::forget(old); } }
/// Lets go of what nobody needs any more.
#[inline(always)]
unsafe fn done(r: *mut V, x: u16) { if x & (CONST | LAST) == LAST { clear(r.add((x & !LAST) as usize)); } }
#[inline(always)]
pub unsafe fn clear(p: *mut V) { if (*p).tag() >= HEAP { let v = ptr::replace(p, V::Undef); drop(v); } }
/// What kinds of values met, for the JIT: 1 two ints, 2 floats, 3 int and float, 4 float and int, 6 two short texts, 5 others, MIXED several of these.
pub const MIXED: u8 = 255;
#[inline(always)]
fn note(t: &mut u8, now: u8) { if *t != now { *t = if *t == 0 { now } else { MIXED }; } }
#[inline(always)]
fn pair(a: &V, b: &V) -> u8 { match (a, b) { (V::Short(..), V::Short(..)) => 6, (V::Int(_), V::Int(_)) => 1, (V::Float(_), V::Float(_)) => 2, (V::Int(_), V::Float(_)) => 3, (V::Float(_), V::Int(_)) => 4, _ => 5 } }
/// 1 to 4 a list, by its kind; 5 a tuple; 6 other things.
#[inline(always)]
fn holder(o: &V, i: &V) -> u8 { match (o, i) { (V::List(l), V::Int(_)) => 1 + l.kind, (V::Tuple(_), V::Int(_)) => 6, (V::Short(..) | V::Str(_), V::Int(_)) => 8, _ => 7 } }

const NONE: usize = usize::MAX;
pub const DEEP: usize = 950;
/// From pc until it returns, or yields.
pub fn exec(c: &'static Code, r: *mut V, mut pc: usize) -> V {
    let ops = c.ops.as_ptr() as *mut Op; let top = if c.gen && c.leaf { g().top } else { unsafe { r.add(c.regs) } };
    g().top = top;
    unsafe {
        loop {
            let p = &mut *ops.add(pc); pc += 1;
            match p.o {
                O::Add | O::Sub | O::Mul => {
                    let (a, b) = (see(c, r, p.b), see(c, r, p.c)); let k = pair(a, b); note(&mut p.t, k);
                    if let (V::Int(a), V::Int(b)) = (a, b) { if let Some(x) = match p.o { O::Add => a.checked_add(*b), O::Sub => a.checked_sub(*b), _ => a.checked_mul(*b) } { put(r, p.a, V::Int(x)); continue; } }
                    if let (V::Float(a), V::Float(b)) = (a, b) { put(r, p.a, V::Float(match p.o { O::Add => a + b, O::Sub => a - b, _ => a * b })); continue; }
                    step(c, p, r);
                }
                O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge => { let (a, b) = (see(c, r, p.b), see(c, r, p.c)); let k = pair(a, b); note(&mut p.t, k); let y = if let (V::Int(a), V::Int(b)) = (a, b) { match p.o { O::Eq => a == b, O::Ne => a != b, O::Lt => a < b, O::Le => a <= b, O::Gt => a > b, _ => a >= b } } else { let y = compare(core::mem::transmute::<u8, B>(p.o as u8), a, b); done(r, p.b); done(r, p.c); y }; put(r, p.a, V::Bool(y)); }
                O::Move => { let v = take(c, r, p.b); put(r, p.a, v); }
                O::Jump => pc = p.to(),
                O::Unless | O::When => { let v = see(c, r, p.a); let y = if let V::Bool(b) = v { note(&mut p.t, 1); *b } else { note(&mut p.t, 2); let y = truth(v); done(r, p.a); y }; if y == (p.o == O::When) { pc = p.to(); } }
                O::Next => if !next(r, p) { pc += p.c as usize - 1; } else if p.t == 8 { g().top = top; },
                O::NextAll => { let y = next_all(r, p); g().top = top; if !y { clear(r.add(p.b as usize)); pc += p.c as usize - 1; } }
                O::Loop => {
                    p.x = p.x.wrapping_add(1);
                    if p.x >= jit::LOOPS { pc = jit::loop_at(c, r, pc - 1); g().top = top; }
                }
                O::Call => {
                    let b = r.add(p.b as usize);
                    if let V::Fun(f) = &*b { if f.code.simple(p.c as usize) { if p.t == 0 { c.jit.call(pc - 1, f.code); } let v = enter(f.code, b.add(1)); clear(b); g().top = top; note(&mut p.t, v.tag()); put(r, p.a, v); continue; } }
                    if p.t == 0 { if let V::Class(k) = &*b { p.w = 1; c.jit.meet(pc - 1, k); } }
                    step(c, p, r); g().top = top; let k = (*r.add(p.a as usize)).tag(); note(&mut p.t, k);
                }
                O::Item => { let (o, k) = (see(c, r, p.b), see(c, r, p.c)); note(&mut p.t, holder(o, k)); step(c, p, r); let k = (*r.add(p.a as usize)).tag(); note(&mut p.u, k); }
                O::SetItem => { let (o, k) = (see(c, r, p.a), see(c, r, p.b)); let h = holder(o, k); note(&mut p.t, h); step(c, p, r); }
                O::Builtin => { if p.c > 0 { let k = (*r.add(p.b as usize)).tag(); note(&mut p.u, k); } step(c, p, r); g().top = top; let k = (*r.add(p.a as usize)).tag(); note(&mut p.t, k); }
                O::CellGet | O::FreeGet => { step(c, p, r); let k = (*r.add(p.a as usize)).tag(); note(&mut p.t, k); }
                O::SetAttr => { if p.t == 0 { p.t = 1; if let V::Obj(o) = see(c, r, p.a) { c.jit.meet(pc - 1, &o.class); } } step(c, p, r); }
                O::Get => { let v = (*g().base.add(p.b as usize)).clone(); if let V::Undef = v { over("an unset name") } note(&mut p.t, v.tag()); put(r, p.a, v); }
                O::Attr | O::Method => {
                    if p.o == O::Attr && p.t == 0 { if let V::Obj(o) = see(c, r, p.b) { c.jit.meet(pc - 1, &o.class); } } else if p.t == 0 { if let V::Obj(o) = &*r.add(p.b as usize) { c.jit.meet(pc - 1, &o.class); } }
                    step(c, p, r); g().top = top; { let k = (*r.add(p.a as usize)).tag(); note(&mut p.t, k); } }
                O::Return => {
                    let v = if p.b & CONST == 0 && c.def != 0 { let q = r.add((p.b & !LAST) as usize); let v = ptr::read(q); *(q as *mut u8) = 0; v } else { see(c, r, p.b).clone() };
                    if !c.class { for i in 0..c.regs { clear(r.add(i)); } }
                    return v;
                }
                O::Yield => { let v = take(c, r, p.b); g().pause = pc; return v; }
                _ => { step(c, p, r); g().top = top; }
            }
        }
    }
}
impl Code { #[inline(always)] pub fn simple(&self, n: usize) -> bool { self.params.len() == n && self.star.is_none() && self.kw.is_none() && !self.gen && self.only == NONE } }
/// Runs a function whose arguments are in place, right behind the function itself.
#[inline(always)]
pub unsafe fn enter(c: &'static Code, r: *mut V) -> V {
    if let Some(f) = c.jit.ready() { return core::mem::transmute::<jit::Two, V>(f(r)); }
    for i in &c.unset { ptr::write(r.add(*i as usize), V::Undef); }
    g().deep += 1; if g().deep > DEEP { over("deep recursion") }
    jit::called(c, r); let v = exec(c, r, 0); g().deep -= 1; v
}
/// Puts arguments where the function wants them: n by position are there already.
unsafe fn bind(f: &Fun, r: *mut V, n: usize, kw: Vec<(u32, V)>) {
    let c = f.code; let want = c.params.len(); let most = want.min(c.only);
    g().top = r.add(c.regs.max(n));
    let rest: Vec<V> = (most..n).map(|i| ptr::replace(r.add(i), V::Undef)).collect();
    for i in n.min(most)..c.vars { ptr::write(r.add(i), V::Undef); }
    if let Some(s) = c.star { ptr::write(r.add(s as usize), tuple(rest)); } else if !rest.is_empty() { over("too many arguments") }
    let mut more = Dict::new();
    for (k, x) in kw { match c.params.iter().position(|p| p.0 == k) { Some(i) => { if !matches!(*r.add(i), V::Undef) { over("an argument given twice") } ptr::write(r.add(i), x); } None => if c.kw.is_some() { more.put(s(g().syms[k as usize]), x) } else { over("an unknown argument") } } }
    if let Some(k) = c.kw { ptr::write(r.add(k as usize), V::Dict(Rc::new(more))); }
    let mut j = 0; for (i, p) in c.params.iter().enumerate() { if let V::Undef = *r.add(i) { if !p.1 { over("a missing argument") } ptr::write(r.add(i), f.defaults[j].clone()); } j += p.1 as usize; }
}
/// Calls what's at p[0] with the n arguments behind it, and clears them away.
unsafe fn call_at(p: *mut V, n: usize, kw: Vec<(u32, V)>) -> V {
    if let V::Fun(f) = &*p {
        let r = p.add(1); if !f.code.simple(n) || !kw.is_empty() { bind(f, r, n, kw); }
        let v = if f.code.gen { let code = f.code; let v: Vec<V> = (0..=code.regs).map(|i| ptr::replace(p.add(i), V::Undef)).collect(); V::Iter(Rc::new(It::Gen(Box::new(Gen { code, regs: v, pc: 0 })))) } else { enter(f.code, r) };
        clear(p); return v;
    }
    if let V::Class(k) = &*p { if let Some(f @ V::Fun(_)) = k.find(N::__init__ as u32) {
        let o = V::Obj(Obj::new(k.clone())); let f = f.clone(); ptr::copy(p.add(1), p.add(2), n); ptr::write(p.add(1), o.clone()); clear(p); ptr::write(p, f);
        if !matches!(call_at(p, n + 1, kw), V::None) { over("a result of __init__") } return o;
    } }
    let a: Vec<V> = (1..=n).map(|i| ptr::replace(p.add(i), V::Undef)).collect(); let t = ptr::replace(p, V::Undef);
    call(&t, a, kw)
}
pub type Kw = Vec<(u32, V)>;
pub fn call(t: &V, a: Vec<V>, kw: Kw) -> V {
    match t {
        V::Fun(_) => unsafe { let p = g().top; let n = a.len(); ptr::write(p, t.clone()); for (i, x) in a.into_iter().enumerate() { ptr::write(p.add(1 + i), x); } let v = call_at(p, n, kw); g().top = p; v },
        V::Fn(Mo::Of, n) => { let mut a = a; if a.is_empty() { over("a missing argument") } let o = a.remove(0); method(&o, *n as u32, a, kw, false) }
        V::Fn(Mo::Builtin, n) => crate::builtin::call(*n, a, kw), V::Fn(m, n) => crate::builtin::of(*m, *n, a, kw),
        V::Bound(b) => method(&b.0, b.1, a, kw, false),
        V::Class(k) => {
            let o = V::Obj(Obj::new(k.clone()));
            match k.find(N::__init__ as u32) { Some(f) => { let mut a = a; a.insert(0, o.clone()); let f = f.clone(); if !matches!(call(&f, a, kw), V::None) { over("a result of __init__") } } None => if !a.is_empty() || !kw.is_empty() { over("too many arguments") } } o
        }
        _ => over("calling such a thing"),
    }
}
/// A function that waits in the middle.
pub struct Gen { code: &'static Code, /** The function, and its registers. */ regs: Vec<V>, pc: usize }
pub fn resume(gen: &mut Gen) -> Option<V> {
    if gen.pc == NONE { return None; }
    unsafe {
        let n = gen.regs.len(); g().pause = NONE; g().deep += 1; if g().deep > DEEP { over("deep recursion") }
        if gen.code.leaf { let pc = core::mem::replace(&mut gen.pc, NONE); let v = exec(gen.code, gen.regs.as_mut_ptr().add(1), pc); g().deep -= 1; let at = core::mem::replace(&mut g().pause, NONE); if at == NONE { return None; } gen.pc = at; return Some(v); }
        let p = g().top; let r = p.add(1);
        for i in 0..n { ptr::write(p.add(i), ptr::read(gen.regs.as_ptr().add(i))); } gen.regs.set_len(0);
        let pc = core::mem::replace(&mut gen.pc, NONE); let v = exec(gen.code, r, pc);
        g().deep -= 1; let at = core::mem::replace(&mut g().pause, NONE); g().top = p;
        if at == NONE { clear(p); return None; }
        for i in 0..n { ptr::write(gen.regs.as_mut_ptr().add(i), ptr::read(p.add(i))); *(p.add(i) as *mut u8) = 0; } gen.regs.set_len(n);
        gen.pc = at; Some(v)
    }
}
/// The next one into a register. If there is none, the iterator is let go.
#[inline(always)]
pub unsafe fn next(r: *mut V, p: &mut Op) -> bool {
    let i = r.add(p.b as usize);
    let v = match (&*i, &mut *i.add(1)) {
        (V::Int(st), V::Int(x)) => { note(&mut p.t, 1); let V::Int(left) = &mut *i.add(2) else { core::hint::unreachable_unchecked() }; if *left == 0 { None } else { *left -= 1; let v = *x; *x = v.wrapping_add(*st); Some(V::Int(v)) } }
        (V::List(l), V::Int(x)) => { let k = *x as usize; note(&mut p.t, 2 + l.kind); if k < l.len() { *x += 1; Some(l.at(k)) } else { None } }
        (V::Tuple(l), V::Int(x)) => { let k = *x as usize; note(&mut p.t, 7); if k < l.len() { *x += 1; Some(l[k].clone()) } else { None } }
        (V::Iter(l), _) => { note(&mut p.t, 8); l.m().next() }
        _ => over("a lost iterator"),
    };
    match v { Some(v) => { note(&mut p.u, v.tag()); put(r, p.a, v); true } None => { clear(i); false } }
}
/// Several variables at once, without a tuple if that's only made for them.
pub unsafe fn next_all(r: *mut V, p: &mut Op) -> bool {
    let i = r.add(p.b as usize); let n = p.x as usize;
    if let V::Iter(l) = &*i { match l.m() {
        It::Enum(l, k) if n == 2 => { let Some(x) = l.next() else { return false }; put(r, p.a, V::Int(*k)); *k += 1; put(r, p.a + 1, x); return true; }
        It::Zip(l) if n == l.len() => { for (j, l) in l.iter_mut().enumerate() { let Some(x) = l.next() else { return false }; put(r, p.a + j as u16, x); } return true; }
        It::Dict(d, N::items, at, had) if n == 2 => { if d.n != *had { over("a dict that changes meanwhile") } let Some((j, k, v)) = d.next(*at) else { return false }; *at = j; put(r, p.a, k.clone()); put(r, p.a + 1, v.clone()); return true; }
        _ => {}
    } }
    let v = match (&*i, &mut *i.add(1)) { (V::Iter(l), _) => l.m().next(), (V::List(l), V::Int(x)) => { let k = *x as usize; if k < l.len() { *x += 1; Some(l.at(k)) } else { None } } (V::Tuple(l), V::Int(x)) => { let k = *x as usize; *x += 1; l.get(k).cloned() } (V::Int(_), _) => over("a number to unpack"), _ => over("a lost iterator") };
    match v { Some(v) => { note(&mut p.t, if matches!((&*i, &v), (V::List(_), V::Tuple(_))) { 1 } else { 2 }); unpack(r, p, &v, n); true } None => false }
}
/// The kinds of the first four values unpacked, four bits each, 15 for others.
pub fn seen(p: &Op, i: usize) -> u8 { match i { 0 => p.u & 15, 1 => p.u >> 4, 2 => p.w & 15, 3 => p.w >> 4, _ => 15 } }
unsafe fn unpack(r: *mut V, p: &mut Op, v: &V, n: usize) {
    let to = p.a;
    match v {
        V::Tuple(l) => {
            if l.len() != n { over("the wrong number to unpack") }
            for (i, x) in l.iter().enumerate() { if i < 4 { let t = x.tag(); let t = if (2..5).contains(&t) { t } else { 15 }; let old = seen(p, i); if old != t { let b = if i < 2 { &mut p.u } else { &mut p.w }; let k = i as u8 % 2 * 4; *b = *b & !(15 << k) | (if old == 0 { t } else { 15 }) << k; } } put(r, to + i as u16, x.clone()); }
        }
        V::List(l) => { if l.len() != n { over("the wrong number to unpack") } for (i, x) in l.iter().enumerate() { put(r, to + i as u16, x); } }
        _ => { let l = all(v); if l.len() != n { over("the wrong number to unpack") } for (i, x) in l.into_iter().enumerate() { put(r, to + i as u16, x); } }
    }
}
/// Every instruction but jumps, returns and iterators. The JIT leaves to it what it has no better way for.
pub unsafe fn step(c: &'static Code, p: &mut Op, r: *mut V) {
    let of = |x: u16, n: usize| -> Vec<V> { (0..n).map(|i| ptr::replace(r.add(x as usize + i), V::Undef)).collect() };
    let v = match p.o {
        O::Add | O::Sub | O::Mul | O::Div | O::Floor | O::Mod | O::Pow | O::And | O::Or | O::Xor | O::Shl | O::Shr => { let (a, b) = (see(c, r, p.b), see(c, r, p.c)); note(&mut p.t, pair(a, b)); let v = bin(core::mem::transmute::<u8, B>(p.o as u8), a, b); done(r, p.b); done(r, p.c); v }
        O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge | O::In | O::NotIn | O::Is | O::IsNot => { let y = compare(core::mem::transmute::<u8, B>(p.o as u8), see(c, r, p.b), see(c, r, p.c)); done(r, p.b); done(r, p.c); V::Bool(y) }
        O::Grow => {
            let s = &mut *r.add(p.a as usize); let v = see(c, r, p.b); let op = core::mem::transmute::<u8, B>(p.w); note(&mut p.t, pair(s, v));
            if let V::Undef = s { over("an unset name") }
            match (&mut *s, op) {
                (V::Str(a), B::Add) if a.alone() => if let Some(t) = v.text() { a.push(t.b); done(r, p.b); return; },
                (V::List(l), B::Add) => { match v { V::List(o) if !o.is(l) => l.m().add(o), _ => { let o = listed(v); l.m().add(&o); } } done(r, p.b); return; }
                (V::Set(l), B::Or) => if let V::Set(b) = v { for (k, _) in b.iter() { l.m().join(k.clone()); } done(r, p.b); return; },
                (V::Set(_) | V::Dict(_), _) => over("changing a set"), _ => {}
            }
            let v = bin(op, s, v); done(r, p.b); v
        }
        O::Neg => { let v = match num(see(c, r, p.b)) { Some(Num::I(i)) => V::Int(i.checked_neg().unwrap_or_else(|| over("a big whole number"))), Some(Num::F(x)) => V::Float(-x), _ => over("minus such a thing") }; note(&mut p.t, v.tag()); v }
        O::Pos | O::Not => over("an odd instruction"), O::Move => take(c, r, p.b),
        O::Get => { let v = (*g().base.add(p.b as usize)).clone(); if let V::Undef = v { over("an unset name") } v }
        O::Set => { let v = take(c, r, p.b); put(g().base, p.a, v); return; }
        O::CellGet => { let V::Cell(x) = &*r.add(p.b as usize) else { over("a lost variable") }; let v = (**x).clone(); if let V::Undef = v { over("an unset name") } v }
        O::CellSet => { let v = take(c, r, p.b); let V::Cell(x) = &*r.add(p.a as usize) else { over("a lost variable") }; *x.m() = v; return; }
        O::FreeGet => { let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; let V::Cell(x) = &f.free[p.b as usize] else { over("a lost variable") }; let v = (**x).clone(); if let V::Undef = v { over("an unset name") } v }
        O::FreeSet => { let v = take(c, r, p.b); let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; let V::Cell(x) = &f.free[p.a as usize] else { over("a lost variable") }; *x.m() = v; return; }
        O::Share => { let q = r.add(p.a as usize); let v = if (p.a as usize) < c.params.len() + c.star.is_some() as usize + c.kw.is_some() as usize { ptr::read(q) } else { V::Undef }; ptr::write(q, V::Cell(Rc::new(v))); return; }
        O::Check => { if let V::Undef = *r.add(p.a as usize) { over("an unset name") } return; }
        O::Unset => { let q = r.add(p.a as usize); clear(q); *(q as *mut u8) = 0; return; }
        O::Attr => { let o = take(c, r, p.b); attr(&o, p.x as u32) }
        O::SetAttr => { let v = take(c, r, p.b); let V::Obj(o) = see(c, r, p.a) else { over("setting such a thing's attribute") }; let k = o.class.m();
            // A field in place of a method: the JIT counts on there being none.
            let i = k.fields.iter().position(|f| *f == p.x as u32).unwrap_or_else(|| { if let Some(V::Fun(_)) = k.find(p.x as u32) { over("a method of one object") } k.fields.push(p.x as u32); k.fields.len() - 1 }); o.set(i, v); done(r, p.a); return; }
        O::Item => { let v = item(see(c, r, p.b), see(c, r, p.c)); done(r, p.b); done(r, p.c); v }
        O::SetItem => {
            let v = take(c, r, p.c); let o = see(c, r, p.a);
            match (o, see(c, r, p.b)) { (V::List(l), V::Int(i)) => { let i = index(*i, l.len()); l.m().set(i, v); } (V::Dict(d), k) => { match d.m().slot(k) { Some(x) => *x = v, None => { let k = take(c, r, p.b); d.m().put(k, v); } } } _ => over("assigning to a part of such a thing") }
            done(r, p.a); done(r, p.b); return;
        }
        O::DelItem => { match (see(c, r, p.a), see(c, r, p.b)) { (V::Dict(d), k) => { d.m().take(k).unwrap_or_else(|| over("a missing key")); } (V::List(l), V::Int(i)) => { let i = index(*i, l.len()); l.m().pop(i); } _ => over("deleting from such a thing") } done(r, p.a); done(r, p.b); return; }
        O::Slice => { let v = slice(see(c, r, p.b), core::slice::from_raw_parts(r.add(p.c as usize), 3)); done(r, p.b); v }
        O::SetSlice => { let v = take(c, r, p.c); let V::List(l) = see(c, r, p.a) else { over("assigning to a part of such a thing") }; let (a, b, st) = part(core::slice::from_raw_parts(r.add(p.b as usize), 3), l.len()); if st != 1 { over("assigning in steps") } let v = listed(&v); let mut o = l.part(0, a as usize); o.add(&v); o.add(&l.part(b.max(a) as usize, l.len())); *l.m() = o; done(r, p.a); return; }
        O::List => { let n = p.c as usize; let mut l = List::new(); for i in 0..n { let v = ptr::replace(r.add(p.b as usize + i), V::Undef); l.push(v); if i == 0 { l.reserve(n); } } V::List(Rc::new(l)) }
        O::Tuple => { let q = r.add(p.b as usize); let t = Tup::from(q, p.c as usize); for i in 0..p.c as usize { *(q.add(i) as *mut u8) = 0; } V::Tuple(t) }
        O::Dict => { let mut d = Dict::new(); for i in 0..p.c as usize { let q = r.add(p.b as usize + i * 2); d.put(ptr::replace(q, V::Undef), ptr::replace(q.add(1), V::Undef)); } V::Dict(Rc::new(d)) }
        O::SetOf => { let mut d = Dict::set(); for k in of(p.b, p.c as usize) { d.join(k); } V::Set(Rc::new(d)) }
        O::Push => { let v = take(c, r, p.b); note(&mut p.t, v.tag()); if let V::List(l) = &*r.add(p.a as usize) { l.m().push(v); } return; }
        O::Append => { let v = take(c, r, p.b); note(&mut p.t, v.tag()); if let V::List(l) = see(c, r, p.a) { l.m().push(v); } else { method(see(c, r, p.a), N::append as u32, vec![v], vec![], false); } done(r, p.a); return; }
        O::PushAll => { let v = take(c, r, p.b); if let V::List(l) = &*r.add(p.a as usize) { each(&v, &mut |x| { l.m().push(x); true }); } return; }
        O::Join => { let v = take(c, r, p.b); if let V::Set(l) = &*r.add(p.a as usize) { l.m().join(v); } return; }
        O::Put => { let k = take(c, r, p.b); let v = take(c, r, p.c); if let V::Dict(d) = &*r.add(p.a as usize) { d.m().put(k, v); } return; }
        O::PutAll => { let v = take(c, r, p.b); let (V::Dict(d), V::Dict(o)) = (&*r.add(p.a as usize), &v) else { over("such a dict") }; for (k, x) in o.iter() { d.m().put(k.clone(), x.clone()); } return; }
        O::Freeze => { let V::List(l) = &*r.add(p.a as usize) else { return }; tuple(l.all()) }
        O::Iter => {
            let v = take(c, r, p.b); let q = r.add(p.a as usize);
            let (a, x, n) = match v { V::Range(ref w) => (V::Int(w.2), V::Int(w.0), V::Int(len(&v) as i64)), V::List(_) | V::Tuple(_) => (v, V::Int(0), V::Undef), V::Iter(_) => (v, V::Undef, V::Undef), v => (V::Iter(Rc::new(It::new(&v))), V::Undef, V::Undef) };
            note(&mut p.t, a.tag()); put(q, 0, a); put(q, 1, x); put(q, 2, n); return;
        }
        O::Range => {
            let v = of(p.b, p.c as usize); let i = |k: usize| if let V::Int(i) = v[k] { i } else { over("such a range") }; let w = match p.c { 1 => (0, i(0), 1), 2 => (i(0), i(1), 1), _ => (i(0), i(1), i(2)) }; if w.2 == 0 { over("such a range") }
            put(r, p.a, V::Int(w.2)); put(r, p.a + 1, V::Int(w.0)); put(r, p.a + 2, V::Int(len(&V::Range(Rc::new(w))) as i64)); return;
        }
        O::Done => { clear(r.add(p.a as usize)); return; }
        O::Unpack => { let v = take(c, r, p.b); note(&mut p.t, if let V::Tuple(_) = v { 1 } else { 2 }); let n = p.c as usize; unpack(r, p, &v, n); return; }
        O::Spread => { let v = take(c, r, p.b); let mut v = all(&v); let (n, m) = (p.c as usize, p.x as usize); if v.len() < n + m { over("too few to unpack") } let end = v.split_off(v.len() - m); let mid = v.split_off(n); for (i, x) in v.into_iter().chain(Some(list(mid))).chain(end).enumerate() { put(r, p.a + i as u16, x); } return; }
        O::Call => call_at(r.add(p.b as usize), p.c as usize, vec![]),
        O::Builtin => {
            let q = r.add(p.b as usize); let n = core::mem::transmute::<u8, N>(p.x as u8);
            let quick = match (n, p.c, &*q) {
                (N::len, 1, v) => Some(V::Int(len(v) as i64)), (N::abs, 1, V::Int(i)) if *i != i64::MIN => Some(V::Int(i.abs())), (N::abs, 1, V::Float(f)) => Some(V::Float(f.abs())), (N::int, 1, V::Int(i)) => Some(V::Int(*i)), (N::float, 1, V::Int(_) | V::Float(_)) => Some(V::Float(num(&*q).unwrap().f())),
                (N::min | N::max, 2, a) => { let b = &*q.add(1); Some(if compare(if n == N::min { B::Lt } else { B::Gt }, b, a) { b.clone() } else { a.clone() }) }
                (N::ord, 1, V::Short(1, c)) if c[0] < 128 => Some(V::Int(c[0] as i64)), (N::chr, 1, V::Int(i @ 0..128)) => Some(letter(*i as u8)), (N::str, 1, V::Int(_)) => { let mut o = Vec::with_capacity(24); text::write(&*q, &mut o); Some(s(o)) } _ => None,
            };
            if let Some(v) = quick { for i in 0..p.c as usize { clear(q.add(i)); } v } else { let a = of(p.b, p.c as usize); crate::builtin::call(n, a, vec![]) }
        }
        O::CallNamed => { let names = &c.calls[p.x as usize - 1]; let n = p.c as usize - names.len(); let kw = names.iter().copied().zip(of(p.b + 1 + n as u16, names.len())).collect(); call_at(r.add(p.b as usize), n, kw) }
        O::CallAll => { let mut a = of(p.b, 3); let (V::Dict(d), l) = (a.pop().unwrap(), a.pop().unwrap()) else { over("such arguments") }; let kw = d.iter().map(|(k, v)| { let k = k.bytes().unwrap_or_else(|| over("such arguments")); (g().syms.iter().position(|s| *s == k).unwrap_or_else(|| over("such arguments")) as u32, v.clone()) }).collect(); call(&a[0], all(&l), kw) }
        O::Method | O::MethodNamed => {
            let b = r.add(p.b as usize); let mut n = p.c as usize; let mut kw = vec![];
            if p.o == O::MethodNamed { let names = &c.calls[p.t as usize - 1]; n -= names.len(); kw = names.iter().copied().zip(of(p.b + 1 + n as u16, names.len())).collect(); } else { let k = &mut *(&mut p.u as *mut u8); note(k, (*b).tag()); }
            let sym = p.x as u32;
            if let V::Obj(o) = &*b { if o.field(sym).is_none() { if let Some(f @ V::Fun(_)) = o.class.find(sym) { let q = b.sub(1); ptr::write(q, f.clone()); let v = call_at(q, n + 1, kw); put(r, p.a, v); return; } } }
            // Frequent ones need no list of arguments.
            if (*b).text().is_some() { let k = known(sym).unwrap_or_else(|| over("an attribute")); let v = text::method(&*b, k, core::slice::from_raw_parts(b.add(1), n), &kw, p.w != 0); for i in 0..=n { clear(b.add(i)); } put(r, p.a, v); return; }
            if let (V::Mod(Mo::Math), 1, Some(f)) = (&*b, n, num(&*b.add(1))) { let f = f.f(); let v = match known(sym) { Some(N::sqrt) if f >= 0.0 => Some(V::Float(text::sqrt(f))), Some(N::fabs) => Some(V::Float(f.abs())), _ => None }; if let Some(v) = v { put(r, p.a, v); return; } }
            if let (V::Dict(d), true, 1 | 2) = (&*b, sym == N::get as u32 && kw.is_empty(), n) { let v = match d.get(&*b.add(1)) { Some(v) => v.clone(), None => if n == 2 { (*b.add(2)).clone() } else { V::None } }; for i in 0..=n { clear(b.add(i)); } put(r, p.a, v); return; }
            if let (V::List(l), true, 0) = (&*b, sym == N::pop as u32, n) { let k = l.len(); let v = l.m().pop(index(-1, k)); clear(b); put(r, p.a, v); return; }
            if let (V::List(l), N::append, 1, true) = (&*b, core::mem::transmute::<u8, N>(if sym < KNOWN.len() as u32 { sym as u8 } else { 0 }), n, kw.is_empty()) { let v = ptr::replace(b.add(1), V::Undef); note(&mut p.w, 128 | v.tag()); l.m().push(v); clear(b); V::None } else {
            let a = of(p.b + 1, n); let o = ptr::replace(b, V::Undef); method(&o, sym, a, kw, p.w & 127 != 0) }
        }
        O::Fun => {
            let code = c.inner[p.c as usize];
            let free = code.free.iter().map(|(here, i)| if *here { (*r.add(*i as usize)).clone() } else { let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; f.free[*i as usize].clone() }).collect();
            V::Fun(Rc::new(Fun { code, defaults: of(p.b, p.x as usize), free }))
        }
        O::Class => {
            let base = match take(c, r, p.b) { V::None => None, V::Class(k) => Some(k), _ => over("such a base") };
            let code = c.inner[p.c as usize]; let free = code.free.iter().map(|(here, i)| if *here { (*r.add(*i as usize)).clone() } else { let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; f.free[*i as usize].clone() }).collect();
            let q = g().top; ptr::write(q, V::Fun(Rc::new(Fun { code, defaults: vec![], free }))); let q = q.add(1); for i in 0..code.regs { ptr::write(q.add(i), V::Undef); }
            exec(code, q, 0);
            let own: Vec<(u32, V)> = code.names.iter().map(|n| (n.0, ptr::replace(q.add(n.1 as usize), V::Undef))).filter(|x| !matches!(x.1, V::Undef)).collect(); for i in 0..code.regs { clear(q.add(i)); } clear(q.sub(1));
            // What changes how operators and the like work is left to the original.
            for (n, _) in &own { let t = g().syms[*n as usize]; if t.starts_with(b"__") && !matches!(t, b"__init__" | b"__slots__") { over("a class with such a method") } }
            V::Class(Rc::new(Class { name: p.x as u32, own, fields: base.as_ref().map_or(vec![], |b| b.fields.clone()), base }))
        }
        O::Format => {
            let f = &c.formats[p.c as usize]; let mut o = vec![];
            for (i, (lit, how, spec)) in f.iter().enumerate() {
                o.extend(lit); if i + 1 == f.len() { break; }
                let mut v = ptr::replace(r.add(p.b as usize + i * 2), V::Undef); match how { b'r' => v = s(text::repr(&v)), b's' => v = s(text::string(&v)), _ => {} }
                let sp = take(c, r, *spec); if let V::None = sp { text::write(&v, &mut o); } else { text::format(&v, sp.bytes().unwrap_or(b""), &mut o); }
            }
            s(o)
        }
        O::Sum => {
            let q = &mut *r.add(p.a as usize); let e = &mut *q_add(q, 1);
            if p.c == 1 { if let (V::Float(s), V::Float(x)) = (&*q, &*e) { if *x != 0.0 && x.is_finite() { *q = V::Float(*s + *x); } } return; }
            let v = take(c, r, p.b); note(&mut p.t, pair(q, &v)); crate::builtin::sum_up(q, e, &v); return;
        }
        O::Best => { let v = take(c, r, p.b); let q = &*r.add(p.a as usize); if !matches!(q, V::Undef) && !compare(if p.c == 0 { B::Lt } else { B::Gt }, &v, q) { return; } v }
        O::IsFile => { if !matches!(*r.add(p.a as usize), V::File(_)) { over("with such a thing") } return; }
        O::Fail => over("a failed assertion or an exception"),
        _ => over("an odd instruction"),
    };
    put(r, p.a, v);
}
unsafe fn q_add(q: &mut V, n: usize) -> *mut V { (q as *mut V).add(n) }

// ---- what values can do ----
/// The bounds of a slice: start, end and step over n things. Empty if end is before start.
fn part(k: &[V], n: usize) -> (i64, i64, i64) {
    let n = n as i64; let get = |v: &V| match v { V::Int(i) => Some(*i), V::None => None, _ => over("such a part") };
    let st = get(&k[2]).unwrap_or(1); if st == 0 { over("a step of 0") }
    let fix = |i: i64| { let i = if i < 0 { i.saturating_add(n) } else { i }; if st > 0 { i.clamp(0, n) } else { i.clamp(-1, n - 1) } };
    (get(&k[0]).map_or(if st > 0 { 0 } else { n - 1 }, fix), get(&k[1]).map_or(if st > 0 { n } else { -1 }, fix), st)
}
fn slice(o: &V, k: &[V]) -> V {
    if let Some(t) = o.text() {
        let (a, b, st) = part(k, t.len()); if st == 1 { if b <= a { return s(""); } if a == 0 && b as usize == t.len() { return o.clone(); } let (a, b) = (t.byte(a as usize), t.byte(b as usize)); return s(&t.b[a..b]); }
        let c: Vec<char> = t.str().chars().collect(); let mut o = String::new(); let mut i = a; while if st > 0 { i < b } else { i > b } { o.push(c[i as usize]); i += st; } return s(o);
    }
    let steps = |(a, b, s): (i64, i64, i64)| { let mut i = a; core::iter::from_fn(move || if if s > 0 { i < b } else { i > b } { i += s; Some((i - s) as usize) } else { None }) };
    match o {
        V::Bytes(x) => { let (a, b, st) = part(k, x.b().len()); if st != 1 { over("bytes in steps") } raw(&x.b()[a as usize..b.max(a) as usize]) }
        V::List(l) => { let p = part(k, l.len()); if p.2 == 1 { V::List(Rc::new(l.part(p.0 as usize, p.1.max(p.0) as usize))) } else { let mut o = List::new(); for i in steps(p) { o.push(l.at(i)); } V::List(Rc::new(o)) } }
        V::Tuple(l) => tuple(steps(part(k, l.len())).map(|i| l[i].clone()).collect()), _ => over("a part of such a thing"),
    }
}
/// One ASCII character.
#[inline(always)]
pub fn letter(c: u8) -> V { let mut b = [0; 14]; b[0] = c; V::Short(1, b) }
pub fn item(o: &V, k: &V) -> V {
    match (o, k) {
        (V::List(l), V::Int(i)) => l.at(index(*i, l.len())), (V::Tuple(l), V::Int(i)) => l[index(*i, l.len())].clone(),
        (V::Short(..) | V::Str(_), V::Int(i)) => { let t = o.text().unwrap(); if t.len() == t.b.len() { return letter(t.b[index(*i, t.b.len())]); } let i = index(*i, t.len()); let (a, b) = (t.byte(i), t.byte(i + 1)); s(&t.b[a..b]) }
        (V::Bytes(b), V::Int(i)) => V::Int(b.b()[index(*i, b.b().len())] as i64),
        (V::Range(r), V::Int(i)) => V::Int(r.0 + index(*i, len(o)) as i64 * r.2),
        (V::Dict(d), _) => match d.get(k) { Some(v) => v.clone(), None => match d.kind { 1 => V::Int(0), 2 => { let v = call(d.make.as_ref().unwrap(), vec![], vec![]); d.m().put(k.clone(), v.clone()); v } _ => over("a missing key") } },
        (V::Match(m), _) => m.group(k),
        (V::Fn(Mo::Environ, _), n) if n.text().is_some() => match bare::rt::getenv(n.bytes().unwrap()) { Some(v) => files::utf8(v.to_vec()), None => over("a missing variable") },
        (V::List(l), V::Bool(b)) => l.at(index(*b as i64, l.len())), (V::Tuple(l), V::Bool(b)) => l[index(*b as i64, l.len())].clone(),
        _ => over("a part of such a thing"),
    }
}
pub fn compare(op: B, a: &V, b: &V) -> bool {
    use core::cmp::Ordering::*;
    match op {
        B::Eq => same(a, b), B::Ne => !same(a, b), B::In => within(a, b), B::NotIn => !within(a, b),
        B::Is | B::IsNot => { let y = match (a, b) { (V::None, V::None) => true, (V::Bool(a), V::Bool(b)) => a == b, _ => false }; y == (op == B::Is) }
        _ => { if let (V::Set(a), V::Set(b)) = (a, b) { let sub = |a: &Dict, b: &Dict| a.iter().all(|(k, _)| b.has(k)); return match op { B::Le => sub(a, b), B::Ge => sub(b, a), B::Lt => a.n < b.n && sub(a, b), _ => b.n < a.n && sub(b, a) }; }
            match cmp(a, b) { None => false, Some(o) => match op { B::Lt => o == Less, B::Le => o != Greater, B::Gt => o == Greater, _ => o != Less } } }
    }
}
fn within(a: &V, b: &V) -> bool {
    if let (Some(a), Some(b)) = (a.bytes(), b.bytes()) { return a.is_empty() || bare::sys::find(b, a).is_some(); }
    match (a, b) {
        (V::Bytes(a), V::Bytes(b)) => a.b().is_empty() || bare::sys::find(b.b(), a.b()).is_some(),
        (_, V::Dict(d) | V::Set(d)) => d.has(a), (_, V::List(l)) => l.iter().any(|x| same(a, &x)), (_, V::Tuple(l)) => l.iter().any(|x| same(a, x)),
        (_, V::Fn(Mo::Environ, _)) if a.text().is_some() => bare::rt::getenv(a.bytes().unwrap()).is_some(),
        (V::Int(i), V::Range(r)) => { let k = i - r.0; k % r.2 == 0 && k / r.2 >= 0 && ((k / r.2) as usize) < len(b) }
        (_, V::View(w)) if w.1 == N::keys => w.0.has(a), (_, V::Range(_) | V::View(_) | V::Iter(_)) => { let mut y = false; each(b, &mut |x| { y = same(a, &x); !y }); y }
        _ => over("looking in such a thing"),
    }
}
pub fn bin(op: B, a: &V, b: &V) -> V {
    let big = || -> ! { over("a big whole number") };
    if let (Some(x), Some(y)) = (num(a), num(b)) {
        if let (V::Bool(x), V::Bool(y), B::And | B::Or | B::Xor) = (a, b, op) { return V::Bool(match op { B::And => x & y, B::Or => x | y, _ => x ^ y }); }
        if let (Num::I(x), Num::I(y)) = (x, y) {
            let r = match op {
                B::Add => x.checked_add(y), B::Sub => x.checked_sub(y), B::Mul => x.checked_mul(y),
                B::Div => { if y == 0 { over("dividing by 0") } return V::Float(Num::I(x).exact() / Num::I(y).exact()); }
                B::Floor | B::Mod => { if y == 0 { over("dividing by 0") } let (q, r) = (x.wrapping_div(y), x.wrapping_rem(y)); let low = r != 0 && (r < 0) != (y < 0); Some(if op == B::Floor { q - low as i64 } else if low { r + y } else { r }) }
                B::Pow => if y < 0 { over("a power") } else { u32::try_from(y).ok().and_then(|y| x.checked_pow(y)) },
                B::And => Some(x & y), B::Or => Some(x | y), B::Xor => Some(x ^ y),
                B::Shl => if (0..63).contains(&y) { x.checked_mul(1 << y) } else if x == 0 && y >= 0 { Some(0) } else { None }, B::Shr => if y < 0 { None } else { Some(x >> y.min(63)) }, _ => None,
            };
            return V::Int(r.unwrap_or_else(|| big()));
        }
        let (x, y) = (x.f(), y.f());
        return V::Float(match op {
            B::Add => x + y, B::Sub => x - y, B::Mul => x * y, B::Div => { if y == 0.0 { over("dividing by 0") } x / y }
            B::Floor | B::Mod => { if y == 0.0 { over("dividing by 0") } let mut m = x % y; let mut d = (x - m) / y; if m != 0.0 { if (y < 0.0) != (m < 0.0) { m += y; d -= 1.0; } } else { m = f64::from_bits(y.to_bits() & 1 << 63); } if op == B::Mod { m } else if d == 0.0 { f64::from_bits((x / y).to_bits() & 1 << 63) } else { let fl = text::floor(d); if d - fl > 0.5 { fl + 1.0 } else { fl } } }
            B::Pow => if y == 2.0 { x * x } else if y == 0.5 && x > 0.0 { text::sqrt(x) } else if y == 1.0 { x } else { over("a power") }, _ => over("such arithmetic"),
        });
    }
    if let (B::Add, Some(x), Some(y)) = (op, a.bytes(), b.bytes()) { if x.len() + y.len() > 14 { return V::Str(Str::cat(x, y)); } let mut o = [0; 14]; o[..x.len()].copy_from_slice(x); o[x.len()..x.len() + y.len()].copy_from_slice(y); return V::Short((x.len() + y.len()) as u8, o); }
    match (op, a, b) {
        (B::Add, V::Bytes(a), V::Bytes(b)) => V::Bytes(Str::cat(a.b(), b.b())),
        (B::Add, V::List(a), V::List(b)) => { let mut l = List::new(); l.add(a); l.add(b); V::List(Rc::new(l)) } (B::Add, V::Tuple(a), V::Tuple(b)) => tuple([&a[..], b].concat()),
        (B::Mul, V::List(l), V::Int(n)) | (B::Mul, V::Int(n), V::List(l)) => { let n = (*n).max(0) as usize; let mut o = List::new(); if n > 0 && l.len() > 0 { o.add(l); o.reserve(n * l.len()); if l.len() == 1 { let v = l.at(0); for _ in 1..n { o.push(v.clone()); } } else { for _ in 1..n { o.add(l); } } } V::List(Rc::new(o)) }
        (B::Mul, V::Tuple(l), V::Int(n)) => { let mut o = vec![]; for _ in 0..(*n).max(0) { o.extend_from_slice(l); } tuple(o) }
        (B::Mul, t, V::Int(n)) | (B::Mul, V::Int(n), t) if t.text().is_some() => { let (t, n) = (t.bytes().unwrap(), (*n).max(0) as usize); if n * t.len() > 1 << 28 { over("a huge text") } s(t.repeat(n)) }
        (B::Mod, t, _) if t.text().is_some() => s(text::percent(t.bytes().unwrap(), b)),
        (B::Div, V::Path(_), V::Path(_)) => files::join(a, b), (B::Div, V::Path(_), t) | (B::Div, t, V::Path(_)) if t.text().is_some() => files::join(a, b),
        (B::Or, V::Set(a), V::Set(b)) => { let mut d = Dict::set(); for x in [a, b] { for (k, _) in x.iter() { d.join(k.clone()); } } V::Set(Rc::new(d)) }
        (B::Or, V::Dict(a), V::Dict(b)) if a.kind + b.kind == 0 => { let mut d = Dict::new(); for x in [a, b] { for (k, v) in x.iter() { d.put(k.clone(), v.clone()); } } V::Dict(Rc::new(d)) }
        (B::And | B::Sub, V::Set(a), V::Set(b)) => { let mut d = Dict::set(); for (k, _) in a.iter() { if b.has(k) == (op == B::And) { d.join(k.clone()); } } V::Set(Rc::new(d)) }
        _ => over("such an operation"),
    }
}
pub fn member(m: Mo, n: u32) -> V {
    use N::*; use crate::val::List as L; let n = known(n).unwrap_or_else(|| over("a part of a module"));
    let own: &[N] = match m {
        Mo::Sys => &[exit], Mo::Os => &[getenv, listdir, getcwd], Mo::OsPath => &[join, exists, basename, dirname, isfile, isdir, getsize, getmtime, splitext, expanduser],
        Mo::Re => &[search, match_, fullmatch, findall, finditer, N::sub, subn, N::split, compile, escape], Mo::Json => &[load, loads, dump, dumps], Mo::Math => &[N::sqrt, N::floor, ceil, radians, degrees, isnan, fabs, gcd],
        Mo::Collections => &[Counter, defaultdict], Mo::Time => &[time, perf_counter, monotonic], Mo::Glob => &[glob], Mo::Pathlib => &[N::Path], Mo::Statistics => &[median], _ => &[],
    };
    if own.contains(&n) { return if matches!(m, Mo::Collections | Mo::Pathlib) { V::Fn(Mo::Builtin, n) } else { V::Fn(m, n) }; }
    match (m, n) {
        (Mo::Sys, argv) => { let mut l = L::new(); for x in &g().argv { l.push(x.clone()); } V::List(Rc::new(l)) } (Mo::Sys, stdin) => V::File(Rc::new(File::Stdin)), (Mo::Sys, stdout) => V::File(Rc::new(File::Stdout)), (Mo::Sys, stderr) => V::File(Rc::new(File::Stderr)),
        (Mo::Os, path) => V::Mod(Mo::OsPath), (Mo::Os, environ) => V::Fn(Mo::Environ, environ), (Mo::Os, sep) => s("/"),
        (Mo::Re, S | DOTALL) => V::Int(16), (Mo::Re, N::M | MULTILINE) => V::Int(8), (Mo::Re, I | IGNORECASE) => V::Int(2),
        (Mo::Math, pi) => V::Float(core::f64::consts::PI), (Mo::Math, e) => V::Float(core::f64::consts::E), (Mo::Math, inf) => V::Float(f64::INFINITY), (Mo::Math, nan) => V::Float(f64::NAN), (Mo::Math, tau) => V::Float(core::f64::consts::TAU),
        _ => over("a part of a module"),
    }
}
impl Obj { pub fn field(&self, n: u32) -> Option<&V> { let i = self.class.fields.iter().position(|f| *f == n)?; self.v().get(i).filter(|v| !matches!(v, V::Undef)) } }
fn attr(o: &V, n: u32) -> V {
    match o {
        V::Obj(x) => match x.field(n) { Some(v) => v.clone(), None => match x.class.find(n) { Some(V::Fun(_)) => V::Bound(Rc::new((o.clone(), n))), Some(v) => v.clone(), None => over("a missing attribute") } },
        V::Class(k) => k.find(n).unwrap_or_else(|| over("a missing attribute")).clone(),
        V::Mod(m) => member(*m, n), V::Undef => over("an unset name"),
        _ => {
            let k = known(n).unwrap_or_else(|| over("an attribute"));
            match o {
                V::Fn(Mo::Builtin, t @ (N::str | N::list | N::dict | N::set | N::int)) => { if *t != N::str && k == N::fromkeys { over("fromkeys") } V::Fn(Mo::Of, k) }
                V::Path(p) => files::attr(p, k).unwrap_or_else(|| V::Bound(Rc::new((o.clone(), n)))),
                V::Stat(t) => match k { N::st_size => V::Int(t.0), N::st_mtime => V::Float(t.1), _ => over("a file's detail") },
                V::Match(_) if k == N::string => over("a match's text"), V::Re(r) if k == N::pattern => s(&r.src),
                _ => V::Bound(Rc::new((o.clone(), n))),
            }
        }
    }
}
/// Lazy: an iterator will do where the original makes a list.
pub fn method(o: &V, n: u32, a: Vec<V>, kw: Kw, lazy: bool) -> V {
    match o {
        V::Mod(m) => return call(&member(*m, n), a, kw),
        V::Obj(x) => return match x.field(n) { Some(f) => call(&f.clone(), a, kw), None => { let f = x.class.find(n).unwrap_or_else(|| over("a missing method")).clone(); let mut a = a; if let V::Fun(_) = f { a.insert(0, o.clone()); } call(&f, a, kw) } },
        V::Class(_) => return call(&attr(o, n), a, kw), _ => {}
    }
    let sym = n; let n = known(n).unwrap_or_else(|| over("an attribute"));
    match o {
        V::Short(..) | V::Str(_) => text::method(o, n, &a, &kw, lazy),
        V::Path(p) => files::path(p, n, &a, &kw), V::File(l) => files::method(l, n, &a),
        V::Re(r) => crate::re::method(r, n, &a, &kw), V::Match(m) => m.method(n, &a, &kw),
        V::Fn(Mo::Builtin, N::dict) if n == N::fromkeys && !a.is_empty() => { let mut d = Dict::new(); let v = a.get(1).cloned().unwrap_or(V::None); each(&a[0], &mut |k| { d.put(k, v.clone()); true }); V::Dict(Rc::new(d)) }
        V::Fn(Mo::Environ, _) if n == N::get => crate::builtin::of(Mo::Os, N::getenv, a, kw),
        V::Fn(..) => call(&attr(o, sym), a, kw),
        _ => crate::builtin::method(o, n, a, kw),
    }
}
