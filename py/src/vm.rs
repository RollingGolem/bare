// Runs the code, and what its instructions do.
use crate::err::{Py, Raised};
use crate::prelude::*;
use crate::{big, code::*, err::{self, fail, kind}, files, g, iter::*, jit, over, parse::Op as B, text, val::*};
use core::{cell::Cell, ptr};

pub fn truth(v: &V) -> bool { match v { V::Bool(b) => *b, V::None => false, V::Int(i) => *i != 0, V::Float(f) => *f != 0.0, V::Short(n, _) => *n > 0, V::Str(_) => true, V::Bytes(s) => !s.b().is_empty(), V::List(l) => l.len() > 0, V::Tuple(l) => !l.is_empty(), V::Dict(d) | V::Set(d) => d.r().n > 0, V::Range(_) | V::View(_) => len(v).unwrap() > 0, V::Undef => over("an unset name"), _ => true } }
pub fn len(v: &V) -> Py<usize> { Ok(match v { V::Short(..) | V::Str(_) => v.text().unwrap().len(), V::Bytes(s) => s.b().len(), V::List(l) => l.len(), V::Tuple(l) => l.len(), V::Dict(d) | V::Set(d) => d.r().len(), V::View(d) => d.0.r().len(), V::Range(r) => { let (a, b, s) = **r; if s > 0 && b > a { ((b - a - 1) / s + 1) as usize } else if s < 0 && a > b { ((a - b - 1) / -s + 1) as usize } else { 0 } } _ => fail!(TypeError, "object of type '{}' has no len()", kind(v)) }) }
/// What: of which kind of thing, for when it's beyond the end.
#[inline(always)]
pub fn index(i: i64, n: usize, what: &str) -> Py<usize> { let j = if i < 0 { i.wrapping_add(n as i64) } else { i }; if j < 0 || j >= n as i64 { return Err(beyond(what)) } Ok(j as usize) }
#[cold]
fn beyond(what: &str) -> Raised { crate::err::error!(IndexError, "{what}index out of range") }

// ---- registers ----
#[inline(always)]
unsafe fn see<'a>(c: &'static Code, r: *mut V, x: u16) -> &'a V { if x & CONST != 0 { &c.k[(x & !CONST) as usize] } else { &*r.add((x & !LAST) as usize) } }
/// The value itself, out of its register if nobody needs it afterwards.
#[inline(always)]
unsafe fn take(c: &'static Code, r: *mut V, x: u16) -> V { if x & CONST == 0 && x & LAST != 0 { let p = r.add((x & !LAST) as usize); ptr::replace(p, V::Undef) } else { see(c, r, x).clone() } }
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
fn note(t: &Cell<u8>, now: u8) { if t.get() != now { t.set(if t.get() == 0 { now } else { MIXED }); } }
#[inline(always)]
fn pair(a: &V, b: &V) -> u8 { match (a, b) { (V::Short(..), V::Short(..)) => 6, (V::Int(_), V::Int(_)) => 1, (V::Float(_), V::Float(_)) => 2, (V::Int(_), V::Float(_)) => 3, (V::Float(_), V::Int(_)) => 4, _ => 5 } }
/// 1 to 4 a list, by its kind; 5 a tuple; 6 other things.
#[inline(always)]
fn holder(o: &V, i: &V) -> u8 { match (o, i) { (V::List(l), V::Int(_)) => 1 + l.kind(), (V::Tuple(_), V::Int(_)) => 6, (V::Short(..) | V::Str(_), V::Int(_)) => 8, _ => 7 } }

const NONE: usize = usize::MAX;
pub const DEEP: usize = 999;
pub const REGISTERS: usize = (DEEP + 8) * LAST as usize;
/// The interpreter and generic JIT operations both see mixed numeric inputs.
#[inline(always)]
fn arithmetic(op: O, a: &V, b: &V) -> Option<V> {
    let (a, b) = match (a, b) {
        (V::Int(a), V::Int(b)) => return Some(V::Int(match op {
            O::Add => a.checked_add(*b)?, O::Sub => a.checked_sub(*b)?, O::Mul => a.checked_mul(*b)?, _ => return None,
        })),
        (V::Float(a), V::Float(b)) => (*a, *b),
        (V::Float(a), V::Int(b)) => (*a, *b as f64),
        (V::Int(a), V::Float(b)) => (*a as f64, *b),
        _ => return None,
    };
    Some(V::Float(match op { O::Add => a + b, O::Sub => a - b, O::Mul => a * b, _ => return None }))
}

pub fn exec(c: &'static Code, r: *mut V, pc: usize) -> Py<V> {
    let end = run(c, r, pc)?;
    let p = &c.ops[end - 1];
    if p.o != O::Return { over("a misplaced return") }
    unsafe {
        let v = if p.b & CONST == 0 && c.def != 0 {
            ptr::replace(r.add((p.b & !LAST) as usize), V::Undef)
        } else { see(c, r, p.b).clone() };
        if !c.class { for i in 0..c.regs { clear(r.add(i)); } }
        Ok(v)
    }
}

/// Return the instruction after the return, yield or end of a try block.
fn run(c: &'static Code, r: *mut V, mut pc: usize) -> Py<usize> {
    let state = g();
    let top = if c.gen && c.leaf { state.top.get() } else { unsafe { r.add(c.regs) } };
    state.top.set(top);
    unsafe {
        loop {
            let p = &c.ops[pc]; pc += 1; state.at.set(p as *const Op as usize);
            match p.o {
                O::Add | O::Sub | O::Mul => {
                    let (a, b) = (see(c, r, p.b), see(c, r, p.c)); let k = pair(a, b); note(&p.t, k);
                    if let Some(v) = arithmetic(p.o, a, b) { put(r, p.a, v); continue; }
                    step(c, p, r)?;
                }
                O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge => { let (a, b) = (see(c, r, p.b), see(c, r, p.c)); let k = pair(a, b); note(&p.t, k); let y = if let (V::Int(a), V::Int(b)) = (a, b) { match p.o { O::Eq => a == b, O::Ne => a != b, O::Lt => a < b, O::Le => a <= b, O::Gt => a > b, _ => a >= b } } else { let y = compare(binary_op(p.o as u8), a, b)?; done(r, p.b); done(r, p.c); y }; put(r, p.a, V::Bool(y)); }
                O::Move => { let v = take(c, r, p.b); put(r, p.a, v); }
                O::Jump => pc = p.to(),
                O::Unless | O::When => { let v = see(c, r, p.a); let y = if let V::Bool(b) = v { note(&p.t, 1); *b } else { note(&p.t, 2); let y = truth(v); done(r, p.a); y }; if y == (p.o == O::When) { pc = p.to(); } }
                O::Next => if !next(r, p)? { pc += p.c as usize - 1; } else if p.t.get() == 8 { state.top.set(top); },
                O::NextAll => { let y = next_all(r, p)?; state.top.set(top); if !y { clear(r.add(p.b as usize)); pc += p.c as usize - 1; } }
                O::Loop => {
                    p.t.set(p.t.get().saturating_add(1));
                    if p.t.get() >= jit::LOOPS { pc = jit::loop_at(c, r, pc - 1)?; state.top.set(top); }
                }
                O::Call => {
                    let b = r.add(p.b as usize);
                    if let V::Fun(f) = &*b { if f.code.simple(p.c as usize) { if p.t.get() == 0 { c.jit.call(pc - 1, f.code); } let v = enter(f.code, b.add(1))?; clear(b); state.top.set(top); note(&p.t, v.tag()); put(r, p.a, v); continue; } }
                    if p.t.get() == 0 { if let V::Class(k) = &*b { p.w.set(1); c.jit.meet(pc - 1, k); } }
                    step(c, p, r)?; state.top.set(top); let k = (*r.add(p.a as usize)).tag(); note(&p.t, k);
                }
                O::Item => { let (o, k) = (see(c, r, p.b), see(c, r, p.c)); note(&p.t, holder(o, k)); step(c, p, r)?; let k = (*r.add(p.a as usize)).tag(); note(&p.u, k); }
                O::SetItem => { let (o, k) = (see(c, r, p.a), see(c, r, p.b)); let h = holder(o, k); note(&p.t, h); step(c, p, r)?; }
                O::Builtin => { if p.c > 0 { let k = (*r.add(p.b as usize)).tag(); note(&p.u, k); } step(c, p, r)?; state.top.set(top); let k = (*r.add(p.a as usize)).tag(); note(&p.t, k); }
                O::CellGet | O::FreeGet => { step(c, p, r)?; let k = (*r.add(p.a as usize)).tag(); note(&p.t, k); }
                O::SetAttr => { if p.t.get() == 0 { p.t.set(1); if let V::Obj(o) = see(c, r, p.a) { c.jit.meet(pc - 1, &o.class); } } step(c, p, r)?; }
                O::Get => { let v = (*state.base.add(p.b as usize)).clone(); if let V::Undef = v { return Err(no_global(p.b)) } note(&p.t, v.tag()); put(r, p.a, v); }
                O::Attr | O::Method => {
                    if p.o == O::Attr && p.t.get() == 0 { if let V::Obj(o) = see(c, r, p.b) { c.jit.meet(pc - 1, &o.class); } } else if p.t.get() == 0 { if let V::Obj(o) = &*r.add(p.b as usize) { c.jit.meet(pc - 1, &o.class); } }
                    step(c, p, r)?; state.top.set(top); { let k = (*r.add(p.a as usize)).tag(); note(&p.t, k); } }
                O::Return | O::Tried | O::Yield => return Ok(pc),
                O::Try => {
                    let (deep, gen, handled) = (state.deep.get(), state.gen.get(), state.handled.borrow().len());
                    let outer = state.guard.replace(Some(deep));
                    let result = run(c, r, pc);
                    state.guard.set(outer);
                    if let Ok(end) = result {
                        if c.ops[end - 1].o != O::Tried { over("a misplaced end of try") }
                        pc = end;
                    } else {
                        state.deep.set(deep);
                        state.gen.set(gen);
                        state.handled.borrow_mut().truncate(handled);
                        let mut slot = r.add(p.a as usize);
                        let end = state.top.get().max(top);
                        if end > state.base.wrapping_add(REGISTERS) { over("invalid call frame") }
                        while slot < end { *slot = V::Undef; slot = slot.add(1); }
                        pc = p.to();
                    }
                    state.top.set(top);
                }
                _ => { step(c, p, r)?; state.top.set(top); }
            }
        }
    }
}
impl Code { #[inline(always)] pub fn simple(&self, n: usize) -> bool { self.params.len() == n && self.star.is_none() && self.kw.is_none() && !self.gen && self.only == NONE } }
/// Runs a function whose arguments are in place, right behind the function itself.
#[inline(always)]
pub unsafe fn enter(c: &'static Code, r: *mut V) -> Py<V> {
    let at = g().at.get();
    if let Some(f) = c.jit.ready() { let v = core::mem::transmute::<jit::Two, V>(f(r, at)); if matches!(v, V::Undef) { return Err(Raised); } g().at.set(at); return Ok(v); }
    for i in &c.unset { ptr::write(r.add(*i as usize), V::Undef); }
    deeper()?; jit::called(c, r); let v = exec(c, r, 0)?; g().deep.set(g().deep.get() - 1); g().at.set(at); Ok(v)
}
#[inline(always)]
fn deeper() -> Py<()> { let g = g(); if g.deep.get() >= DEEP { return Err(too_deep()) } g.calls[g.deep.get()].set(g.at.get()); g.deep.set(g.deep.get() + 1); Ok(()) }
#[cold]
pub fn too_deep() -> Raised { crate::err::error!(RecursionError, "maximum recursion depth exceeded") }
/// Puts arguments where the function wants them: n by position are there already.
unsafe fn bind(f: &Fun, r: *mut V, n: usize, kw: Vec<(u32, V)>) -> Py<()> {
    let c = f.code; let want = c.params.len(); let most = want.min(c.only);
    g().top.set(r.add(c.regs.max(n)));
    let rest: Vec<V> = (most..n).map(|i| ptr::replace(r.add(i), V::Undef)).collect();
    for i in n.min(most)..c.vars { ptr::write(r.add(i), V::Undef); }
    let name = |i: u32| String::from_utf8_lossy(g().name(i as usize));
    let mut more = Dict::new();
    for (k, x) in kw { match c.params.iter().position(|p| p.0 == k) { Some(i) => { if !matches!(*r.add(i), V::Undef) { fail!(TypeError, "{}() got multiple values for argument '{}'", c.full, name(k)) } ptr::write(r.add(i), x); } None => if c.kw.is_some() { more.put(s(g().name(k as usize)), x)? } else { over("an unknown argument") } } }
    if let Some(s) = c.star { ptr::write(r.add(s as usize), tuple(rest)); } else if !rest.is_empty() {
        let least = most - c.params[..most].iter().filter(|p| p.1).count(); let only = (most..want).filter(|i| !matches!(*r.add(*i), V::Undef)).count(); let s = |n: usize| if n == 1 { "" } else { "s" };
        fail!(TypeError, "{}() takes {} positional argument{} but {n}{} {} given", c.full, if least < most { format!("from {least} to {most}") } else { most.to_string() }, if least < most { "s" } else { s(most) }, if only > 0 { format!(" positional argument{} (and {only} keyword-only argument{})", s(n), s(only)) } else { String::new() }, if n == 1 && only == 0 { "was" } else { "were" })
    }
    if let Some(k) = c.kw { ptr::write(r.add(k as usize), V::Dict(Shared::new(more))); }
    for (a, b, what) in [(0, most, "positional"), (most, want, "keyword-only")] {
        let v: Vec<String> = (a..b).filter(|i| !c.params[*i].1 && matches!(*r.add(*i), V::Undef)).map(|i| format!("'{}'", name(c.params[i].0))).collect();
        if let [x @ .., z] = &v[..] { fail!(TypeError, "{}() missing {} required {what} argument{}: {}", c.full, v.len(), if x.is_empty() { "" } else { "s" }, match x { [] => z.clone(), [y] => format!("{y} and {z}"), _ => format!("{}, and {z}", x.join(", ")) }) }
    }
    let mut j = 0; for (i, p) in c.params.iter().enumerate() { if let V::Undef = *r.add(i) { ptr::write(r.add(i), f.defaults[j].clone()); } j += p.1 as usize; }
    Ok(())
}
/// Calls what's at p[0] with the n arguments behind it, and clears them away.
unsafe fn call_at(p: *mut V, n: usize, kw: Vec<(u32, V)>) -> Py<V> {
    if let V::Fun(f) = &*p {
        let r = p.add(1); if !f.code.simple(n) || !kw.is_empty() { bind(f, r, n, kw)?; }
        let v = if f.code.gen { let code = f.code; let v: Vec<V> = (0..=code.regs).map(|i| ptr::replace(p.add(i), V::Undef)).collect(); V::Iter(Shared::new(It::Gen(Box::new(Gen { code, regs: v, pc: 0 })))) } else { enter(f.code, r)? };
        clear(p); return Ok(v);
    }
    if let V::Class(k) = &*p { if let Some(f @ V::Fun(_)) = k.find(N::__init__ as u32) {
        let o = if k.exc { if !kw.is_empty() { over("an exception with named parts") } err::make(k, (1..=n).map(|i| (*p.add(i)).clone()).collect()) } else { V::Obj(Obj::new(k.clone())) }; let f = f.clone(); ptr::copy(p.add(1), p.add(2), n); ptr::write(p.add(1), o.clone()); clear(p); ptr::write(p, f);
        result_of(&call_at(p, n + 1, kw)?)?; return Ok(o);
    } }
    let a: Vec<V> = (1..=n).map(|i| ptr::replace(p.add(i), V::Undef)).collect(); let t = ptr::replace(p, V::Undef);
    call(&t, a, kw)
}
pub fn result_of(v: &V) -> Py<()> { if !matches!(v, V::None) { fail!(TypeError, "__init__() should return None, not '{}'", kind(v)) } Ok(()) }
pub type Kw = Vec<(u32, V)>;
pub fn call(t: &V, a: Vec<V>, kw: Kw) -> Py<V> {
    Ok(match t {
        V::Fun(_) => unsafe { let p = g().top.get(); let n = a.len(); if n >= LAST as usize { over("many arguments") } ptr::write(p, t.clone()); for (i, x) in a.into_iter().enumerate() { ptr::write(p.add(1 + i), x); } let v = call_at(p, n, kw)?; g().top.set(p); v },
        V::Fn(Mo::Of, n) => { let mut a = a; if a.is_empty() { over("a missing argument") } let o = a.remove(0); method(&o, *n as u32, a, kw, false)? }
        V::Fn(Mo::Builtin, n) => crate::builtin::call(*n, a, kw)?, V::Fn(m, n) => crate::builtin::of(*m, *n, a, kw)?,
        V::Bound(b) => method(&b.0, b.1, a, kw, false)?,
        V::Class(k) => {
            if k.exc && kw.is_empty() && k.find(N::__init__ as u32).is_none() { return Ok(err::make(k, a)); }
            let o = if k.exc { over("an exception with named parts") } else { V::Obj(Obj::new(k.clone())) };
            match k.find(N::__init__ as u32) { Some(f) => { let mut a = a; a.insert(0, o.clone()); let f = f.clone(); result_of(&call(&f, a, kw)?)?; } None => if !a.is_empty() || !kw.is_empty() { fail!(TypeError, "{}() takes no arguments", String::from_utf8_lossy(g().name(k.name as usize))) } } o
        }
        _ => fail!(TypeError, "'{}' object is not callable", kind(t)),
    })
}
/// A function that waits in the middle.
pub struct Gen { code: &'static Code, /** The function, and its registers. */ regs: Vec<V>, pc: usize }
#[inline]
pub fn resume(gen: &mut Gen) -> Py<Option<V>> {
    if gen.pc == NONE { return Ok(None); }
    let pc = core::mem::replace(&mut gen.pc, NONE);
    let state = g();
    let (top, at) = (state.top.get(), state.at.get());
    deeper()?;
    let out = state.gen.replace(state.deep.get());
    let code = gen.code;
    let n = gen.regs.len();
    unsafe {
        // Leaf generators can keep their own registers across suspension.
        let p = if code.leaf { gen.regs.as_mut_ptr() } else {
            for (i, v) in gen.regs.drain(..).enumerate() { ptr::write(top.add(i), v); }
            top
        };
        let r = p.add(1);
        let end = run(code, r, pc)?;
        state.deep.set(state.deep.get() - 1);
        state.at.set(at);
        state.gen.set(out);
        state.top.set(top);
        let op = &code.ops[end - 1];
        if op.o == O::Return {
            if code.leaf { gen.regs.clear(); } else { for i in 0..n { clear(p.add(i)); } }
            return Ok(None);
        }
        if op.o != O::Yield { over("a misplaced yield") }
        let v = match see(code, r, op.b) {
            V::Int(i) => V::Int(*i), V::Float(x) => V::Float(*x), _ => take(code, r, op.b),
        };
        if !code.leaf { gen.regs.extend((0..n).map(|i| ptr::replace(p.add(i), V::Undef))); }
        gen.pc = end;
        Ok(Some(v))
    }
}
/// The next one into a register. If there is none, the iterator is let go.
#[inline(always)]
pub unsafe fn next(r: *mut V, p: &Op) -> Py<bool> {
    let i = r.add(p.b as usize);
    let v = match (&*i, &mut *i.add(1)) {
        (V::Int(st), V::Int(x)) => { note(&p.t, 1); let V::Int(left) = &mut *i.add(2) else { over("an invalid range counter") }; if *left == 0 { None } else { *left -= 1; let v = *x; *x = v.wrapping_add(*st); Some(V::Int(v)) } }
        (V::List(l), V::Int(x)) => { let k = *x as usize; note(&p.t, 2 + l.kind()); if k < l.len() { *x += 1; Some(l.at(k)) } else { None } }
        (V::Tuple(l), V::Int(x)) => { let k = *x as usize; note(&p.t, 7); if k < l.len() { *x += 1; Some(l[k].clone()) } else { None } }
        (V::Iter(l), _) => {
            note(&p.t, 8);
            let mut iter = l.m();
            match &mut *iter { It::Gen(g) => resume(g)?, i => i.next()? }
        }
        _ => over("a lost iterator"),
    };
    Ok(match v { Some(v) => { note(&p.u, v.tag()); put(r, p.a, v); true } None => { clear(i); false } })
}
#[cold]
pub fn changed(d: &Dict) -> Raised { crate::err::error!(RuntimeError, "{} changed size during iteration", if d.is_set() { "Set" } else { "dictionary" }) }
/// Several variables at once, without a tuple if that's only made for them.
pub unsafe fn next_all(r: *mut V, p: &Op) -> Py<bool> {
    let i = r.add(p.b as usize); let n = p.x as usize;
    if let V::Iter(l) = &*i { match &mut *l.m() {
        It::Enum(l, k) if n == 2 => { let Some(x) = l.next()? else { return Ok(false) }; put(r, p.a, V::Int(*k)); *k += 1; put(r, p.a + 1, x); return Ok(true); }
        It::Zip(l) if n == l.len() => { for (j, l) in l.iter_mut().enumerate() { let Some(x) = l.next()? else { return Ok(false) }; put(r, p.a + j as u16, x); } return Ok(true); }
        It::Dict(d, N::items, at, had) if n == 2 => { let d = d.r(); if d.n != *had { return Err(changed(&d)) } let Some((j, k, v)) = d.next(*at) else { return Ok(false) }; *at = j; put(r, p.a, k.clone()); put(r, p.a + 1, v.clone()); return Ok(true); }
        _ => {}
    } }
    let v = match (&*i, &mut *i.add(1)) { (V::Iter(l), _) => l.m().next()?, (V::List(l), V::Int(x)) => { let k = *x as usize; if k < l.len() { *x += 1; Some(l.at(k)) } else { None } } (V::Tuple(l), V::Int(x)) => { let k = *x as usize; *x += 1; l.get(k).cloned() } (V::Int(_), _) => fail!(TypeError, "cannot unpack non-iterable int object"), _ => over("a lost iterator") };
    Ok(match v { Some(v) => { note(&p.t, if matches!((&*i, &v), (V::List(_), V::Tuple(_))) { 1 } else { 2 }); unpack(r, p, &v, n)?; true } None => false })
}
/// The kinds of the first four values unpacked, four bits each, 15 for others.
pub fn seen(p: &Op, i: usize) -> u8 { match i { 0 => p.u.get() & 15, 1 => p.u.get() >> 4, 2 => p.w.get() & 15, 3 => p.w.get() >> 4, _ => 15 } }
unsafe fn unpack(r: *mut V, p: &Op, v: &V, n: usize) -> Py<()> {
    let to = p.a; let wrong = |k: usize| { if k < n { return err::error!(ValueError, "not enough values to unpack (expected {n}, got {k})") } if matches!(v, V::Tuple(_) | V::List(_)) { return err::error!(ValueError, "too many values to unpack (expected {n}, got {k})") } err::error!(ValueError, "too many values to unpack (expected {n})") };
    match v {
        V::Tuple(l) => {
            if l.len() != n { return Err(wrong(l.len())) }
            for (i, x) in l.iter().enumerate() { if i < 4 { let t = x.tag(); let t = if (2..5).contains(&t) { t } else { 15 }; let old = seen(p, i); if old != t { let b = if i < 2 { &p.u } else { &p.w }; let k = i as u8 % 2 * 4; b.set(b.get() & !(15 << k) | (if old == 0 { t } else { 15 }) << k); } } put(r, to + i as u16, x.clone()); }
        }
        V::List(l) => { if l.len() != n { return Err(wrong(l.len())) } for (i, x) in l.iter().enumerate() { put(r, to + i as u16, x); } }
        _ => { unpackable(v)?; let mut l = vec![]; each(v, &mut |x| { l.push(x); Ok(l.len() <= n) })?; if l.len() != n { return Err(wrong(l.len())) } for (i, x) in l.into_iter().enumerate() { put(r, to + i as u16, x); } }
    }
    Ok(())
}
fn unpackable(v: &V) -> Py<()> { if !iterable(v) { fail!(TypeError, "cannot unpack non-iterable {} object", kind(v)) } Ok(()) }
/// A name that nothing has been put into, or not any more.
#[cold]
fn no_global(slot: u16) -> Raised { err::unset(g().codes.borrow().last().copied().unwrap(), slot) }
/// Every instruction but jumps, returns and iterators. The JIT leaves to it what it has no better way for.
pub unsafe fn step(c: &'static Code, p: &Op, r: *mut V) -> Py<()> {
    let of = |x: u16, n: usize| -> Vec<V> { (0..n).map(|i| ptr::replace(r.add(x as usize + i), V::Undef)).collect() };
    let v = match p.o {
        O::Add | O::Sub | O::Mul | O::Div | O::Floor | O::Mod | O::Pow | O::And | O::Or | O::Xor | O::Shl | O::Shr => { let (a, b) = (see(c, r, p.b), see(c, r, p.c)); note(&p.t, pair(a, b)); if let Some(v) = arithmetic(p.o, a, b) { put(r, p.a, v); return Ok(()); } let v = binary(binary_op(p.o as u8), a, b, p.w.get() == 1)?; done(r, p.b); done(r, p.c); v }
        O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge | O::In | O::NotIn | O::Is | O::IsNot => { let y = compare(binary_op(p.o as u8), see(c, r, p.b), see(c, r, p.c))?; done(r, p.b); done(r, p.c); V::Bool(y) }
        O::Grow => {
            let copy;
            let v = if p.b & !LAST == p.a { copy = see(c, r, p.b).clone(); &copy } else { see(c, r, p.b) };
            let s = &mut *r.add(p.a as usize); let op = binary_op(p.w.get()); note(&p.t, pair(s, v));
            if let Some(v) = arithmetic(ar(op), s, v) { *s = v; return Ok(()); }
            if let V::Undef = s { over("an unset name") }
            if let (V::Set(l), B::And | B::Sub | B::Xor, V::Set(_)) = (&*s, op, v) { if let V::Set(n) = binary(op, s, v, true)? { core::mem::swap(&mut *l.m(), &mut *n.m()); done(r, p.b); return Ok(()); } }
            match (&mut *s, op) {
                (V::Str(a), B::Add) if a.alone() => if let Some(t) = v.text() { a.push(t.b); done(r, p.b); return Ok(()); },
                (V::List(l), B::Add) => { match v { V::List(o) if !o.is(l) => l.m().add(&o.r()), _ => { let o = listed(v)?; l.m().add(&o); } } done(r, p.b); return Ok(()); }
                (V::Set(l), B::Or) => if let V::Set(b) = v { if !b.is(l) { for (k, _) in b.r().iter() { l.m().join(k.clone())?; } } done(r, p.b); return Ok(()); },
                (V::Dict(l), B::Or) => if let V::Dict(b) = v { if !b.is(l) { for (k, x) in b.r().iter() { l.m().put(k.clone(), x.clone())?; } } done(r, p.b); return Ok(()); },
                _ => {}
            }
            let v = binary(op, s, v, true)?; done(r, p.b); v
        }
        O::Neg => { let x = see(c, r, p.b); let v = match (num(x), p.x) { (Some(Num::I(i)), 0) if i != i64::MIN => V::Int(-i), (Some(Num::F(x)), 0) => V::Float(-x), (Some(_), 1) => if let V::Bool(b) = x { V::Int(*b as i64) } else { x.clone() }, (Some(Num::I(i)), 2) => { if let V::Bool(_) = x { over("a warning") } V::Int(!i) } _ => { if let Some(b) = big::Big::of(x) { match p.x { 0 => big::op(B::Sub, &V::Int(0), x)?.unwrap(), 1 => b.v(), _ => big::op(B::Sub, &V::Int(-1), x)?.unwrap() } } else { fail!(TypeError, "bad operand type for unary {}: '{}'", ["-", "+", "~"][p.x as usize], kind(x)) } } }; note(&p.t, v.tag()); v }
        O::Move => take(c, r, p.b),
        O::Get => { let v = (*g().base.add(p.b as usize)).clone(); if let V::Undef = v { return Err(no_global(p.b)) } v }
        O::Set => { let v = take(c, r, p.b); put(g().base, p.a, v); return Ok(()); }
        O::CellGet => { let V::Cell(x) = &*r.add(p.b as usize) else { over("a lost variable") }; let v = copy(x).unwrap_or(V::Undef); if let V::Undef = v { return Err(err::unset(c, p.b)) } v }
        O::CellSet => { let v = take(c, r, p.b); let V::Cell(x) = &*r.add(p.a as usize) else { over("a lost variable") }; x.set(v); return Ok(()); }
        O::FreeGet => { let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; let V::Cell(x) = &f.free[p.b as usize] else { over("a lost variable") }; let v = copy(x).unwrap_or(V::Undef); if let V::Undef = v { over("an unset name") } v }
        O::FreeSet => { let v = take(c, r, p.b); let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; let V::Cell(x) = &f.free[p.a as usize] else { over("a lost variable") }; x.set(v); return Ok(()); }
        O::Share => { let q = r.add(p.a as usize); let v = if (p.a as usize) < c.params.len() + c.star.is_some() as usize + c.kw.is_some() as usize { ptr::read(q) } else { V::Undef }; ptr::write(q, V::Cell(Rc::new(Cell::new(v)))); return Ok(()); }
        O::Check => { if let V::Undef = *r.add(p.a as usize) { return Err(err::unset(c, p.a)) } return Ok(()); }
        O::Unset => { *r.add(p.a as usize) = V::Undef; return Ok(()); }
        O::Attr => { let o = take(c, r, p.b); attr(&o, p.x as u32)? }
        O::SetAttr => { let v = take(c, r, p.b); let V::Obj(o) = see(c, r, p.a) else { let o = see(c, r, p.a); if matches!(o, V::None | V::Int(_) | V::Float(_) | V::Bool(_) | V::Short(..) | V::Str(_) | V::List(_) | V::Tuple(_) | V::Set(_)) && err::lacks(o, p.x as u32) { fail!(AttributeError, "'{}' object has no attribute '{}' and no __dict__ for setting new attributes", kind(o), String::from_utf8_lossy(g().name(p.x as usize))) } over("setting such a thing's attribute") }; let k = &o.class;
            // A field in place of a method: the JIT counts on there being none.
            let mut fields = k.fields.borrow_mut(); let i = fields.iter().position(|f| *f == p.x as u32).unwrap_or_else(|| { if let Some(V::Fun(_)) = k.find(p.x as u32) { over("a method of one object") } fields.push(p.x as u32); fields.len() - 1 }); drop(fields); o.set(i, v); done(r, p.a); return Ok(()); }
        O::Item => { let v = item(see(c, r, p.b), see(c, r, p.c))?; done(r, p.b); done(r, p.c); v }
        O::SetItem => {
            let v = take(c, r, p.c); let o = see(c, r, p.a);
            match (o, see(c, r, p.b)) { (V::List(l), V::Int(i)) => { let i = index(*i, l.len(), "list assignment ")?; l.m().set(i, v); } (V::Dict(d), k) => { let mut d = d.m(); match d.slot(k)? { Some(x) => *x = v, None => { let k = take(c, r, p.b); d.put(k, v)?; } } } (V::List(l), V::Bool(i)) => { let i = index(*i as i64, l.len(), "list assignment ")?; l.m().set(i, v); } (V::List(_), k) => return Err(not_index("list", k)), (V::Obj(_) | V::None | V::Int(_) | V::Float(_) | V::Bool(_) | V::Short(..) | V::Str(_) | V::Tuple(_) | V::Set(_) | V::Bytes(_) | V::Range(_), _) => fail!(TypeError, "'{}' object does not support item assignment", kind(o)), _ => over("assigning to a part of such a thing") }
            done(r, p.a); done(r, p.b); return Ok(());
        }
        O::DelItem => { match (see(c, r, p.a), see(c, r, p.b)) { (V::Dict(d), k) => { if d.m().take(k)?.is_none() { return Err(err::fail_with(N::KeyError, vec![k.clone()])) } } (V::List(l), V::Int(i)) => { let i = index(*i, l.len(), "list assignment ")?; l.m().pop(i); } (V::List(_), V::Bool(_)) => over("such a place"), (V::List(_), k) => return Err(not_index("list", k)), (o @ (V::Obj(_) | V::None | V::Int(_) | V::Float(_) | V::Bool(_) | V::Short(..) | V::Str(_) | V::Tuple(_) | V::Set(_) | V::Bytes(_) | V::Range(_)), _) => fail!(TypeError, "'{}' object doesn't support item deletion", kind(o)), _ => over("deleting from such a thing") } done(r, p.a); done(r, p.b); return Ok(()); }
        O::Slice => { let v = slice(see(c, r, p.b), core::slice::from_raw_parts(r.add(p.c as usize), 3))?; done(r, p.b); v }
        O::SetSlice => { let v = take(c, r, p.c); let V::List(l) = see(c, r, p.a) else { over("assigning to a part of such a thing") }; if !iterable(&v) { over("assigning such a thing") } let (a, b, st) = part(core::slice::from_raw_parts(r.add(p.b as usize), 3), l.len())?; if st != 1 { over("assigning in steps") } let v = listed(&v)?; let mut o = l.part(0, a as usize); o.add(&v); o.add(&l.part(b.max(a) as usize, l.len())); *l.m() = o; done(r, p.a); return Ok(()); }
        O::List => { let n = p.c as usize; let mut l = List::new(); for i in 0..n { let v = ptr::replace(r.add(p.b as usize + i), V::Undef); l.push(v); if i == 0 { l.reserve(n); } } V::List(Shared::new(l)) }
        O::Tuple => { let items = core::slice::from_raw_parts_mut(r.add(p.b as usize), p.c as usize); V::Tuple(Tup::take(items)) }
        O::Dict => { let mut d = Dict::new(); for i in 0..p.c as usize { let q = r.add(p.b as usize + i * 2); d.put(ptr::replace(q, V::Undef), ptr::replace(q.add(1), V::Undef))?; } V::Dict(Shared::new(d)) }
        O::SetOf => { let mut d = Dict::set(); for k in of(p.b, p.c as usize) { d.join(k)?; } V::Set(Shared::new(d)) }
        O::Push => { let v = take(c, r, p.b); note(&p.t, v.tag()); if let V::List(l) = &*r.add(p.a as usize) { l.m().push(v); } return Ok(()); }
        O::Append => { let v = take(c, r, p.b); note(&p.t, v.tag()); if let V::List(l) = see(c, r, p.a) { l.m().push(v); } else { method(see(c, r, p.a), N::append as u32, vec![v], vec![], false)?; } done(r, p.a); return Ok(()); }
        O::PushAll => { let v = take(c, r, p.b); if !iterable(&v) { over("a star before such a thing") } if let V::List(l) = &*r.add(p.a as usize) { each(&v, &mut |x| { l.m().push(x); Ok(true) })?; } return Ok(()); }
        O::Join => { let v = take(c, r, p.b); if let V::Set(l) = &*r.add(p.a as usize) { l.m().join(v)?; } return Ok(()); }
        O::Put => { let k = take(c, r, p.b); let v = take(c, r, p.c); if let V::Dict(d) = &*r.add(p.a as usize) { d.m().put(k, v)?; } return Ok(()); }
        O::PutAll => { let v = take(c, r, p.b); let (V::Dict(d), V::Dict(o)) = (&*r.add(p.a as usize), &v) else { over("such a dict") }; for (k, x) in o.r().iter() { d.m().put(k.clone(), x.clone())?; } return Ok(()); }
        O::Freeze => { let V::List(l) = &*r.add(p.a as usize) else { return Ok(()) }; tuple(l.all()) }
        O::Iter => {
            let v = take(c, r, p.b); let q = r.add(p.a as usize);
            let (a, x, n) = match v { V::Range(ref w) => (V::Int(w.2), V::Int(w.0), V::Int(len(&v)? as i64)), V::List(_) | V::Tuple(_) => (v, V::Int(0), V::Undef), V::Iter(_) => (v, V::Undef, V::Undef), v => (V::Iter(Shared::new(It::new(&v)?)), V::Undef, V::Undef) };
            note(&p.t, a.tag()); put(q, 0, a); put(q, 1, x); put(q, 2, n); return Ok(());
        }
        O::Range => {
            let v = of(p.b, p.c as usize); let w = range_of(&v)?;
            put(r, p.a, V::Int(w.2)); put(r, p.a + 1, V::Int(w.0)); put(r, p.a + 2, V::Int(len(&V::Range(Rc::new(w)))? as i64)); return Ok(());
        }
        O::Done => { clear(r.add(p.a as usize)); return Ok(()); }
        O::Unpack => { let v = take(c, r, p.b); note(&p.t, if let V::Tuple(_) = v { 1 } else { 2 }); let n = p.c as usize; unpack(r, p, &v, n)?; return Ok(()); }
        O::Spread => { let v = take(c, r, p.b); unpackable(&v)?; let mut v = all(&v)?; let (n, m) = (p.c as usize, p.x as usize); if v.len() < n + m { fail!(ValueError, "not enough values to unpack (expected at least {}, got {})", n + m, v.len()) } let end = v.split_off(v.len() - m); let mid = v.split_off(n); for (i, x) in v.into_iter().chain(Some(list(mid))).chain(end).enumerate() { put(r, p.a + i as u16, x); } return Ok(()); }
        O::Call => call_at(r.add(p.b as usize), p.c as usize, vec![])?,
        O::Builtin => {
            let q = r.add(p.b as usize); let n = known(p.x as u32).unwrap();
            let quick = match (n, p.c, &*q) {
                (N::len, 1, V::List(_) | V::Dict(_) | V::Short(..) | V::Str(_) | V::Tuple(_) | V::Set(_)) => Some(V::Int(len(&*q)? as i64)), (N::abs, 1, V::Int(i)) if *i != i64::MIN => Some(V::Int(i.abs())), (N::abs, 1, V::Float(f)) => Some(V::Float(f.abs())), (N::int, 1, V::Int(i)) => Some(V::Int(*i)), (N::float, 1, V::Int(_) | V::Float(_)) => Some(V::Float(num(&*q).unwrap().f())),
                (N::min | N::max, 2, a) => { let b = &*q.add(1); Some(if compare(if n == N::min { B::Lt } else { B::Gt }, b, a)? { b.clone() } else { a.clone() }) }
                (N::ord, 1, V::Short(1, c)) if c[0] < 128 => Some(V::Int(c[0] as i64)), (N::chr, 1, V::Int(i @ 0..128)) => Some(letter(*i as u8)), (N::str, 1, V::Int(_)) => { let mut o = Vec::with_capacity(24); text::write(&*q, &mut o)?; Some(s(o)) } _ => None,
            };
            if let Some(v) = quick { for i in 0..p.c as usize { clear(q.add(i)); } v } else { let a = of(p.b, p.c as usize); crate::builtin::call(n, a, vec![])? }
        }
        O::CallNamed => { let names = &c.calls[p.x as usize - 1]; let n = p.c as usize - names.len(); let kw = names.iter().copied().zip(of(p.b + 1 + n as u16, names.len())).collect(); call_at(r.add(p.b as usize), n, kw)? }
        O::CallAll => { let mut a = of(p.b, 3); let (V::Dict(d), l) = (a.pop().unwrap(), a.pop().unwrap()) else { over("such arguments") }; let kw = d.r().iter().map(|(k, v)| { let k = k.bytes().unwrap_or_else(|| over("such arguments")); (g().intern(k), v.clone()) }).collect(); if !iterable(&l) { over("a star before such a thing") } call(&a[0], all(&l)?, kw)? }
        O::Method | O::MethodNamed => {
            let b = r.add(p.b as usize); let mut n = p.c as usize; let mut kw = vec![];
            if p.o == O::MethodNamed { let names = &c.calls[p.t.get() as usize - 1]; n -= names.len(); kw = names.iter().copied().zip(of(p.b + 1 + n as u16, names.len())).collect(); } else { note(&p.u, (*b).tag()); }
            let sym = p.x as u32;
            if let V::Obj(o) = &*b { if o.field(sym).is_none() { if let Some(f @ V::Fun(_)) = o.class.find(sym) { let q = b.sub(1); ptr::write(q, f.clone()); let v = call_at(q, n + 1, kw)?; put(r, p.a, v); return Ok(()); } } }
            // Frequent ones need no list of arguments.
            if (*b).text().is_some() { let k = known(sym).ok_or_else(|| err::no_attr(&*b, sym))?; let v = text::method(&*b, k, core::slice::from_raw_parts(b.add(1), n), &kw, p.w.get() != 0)?; for i in 0..=n { clear(b.add(i)); } put(r, p.a, v); return Ok(()); }
            if let (V::Mod(Mo::Math), 1, Some(f)) = (&*b, n, num(&*b.add(1))) { let f = f.f(); let v = match known(sym) { Some(N::sqrt) if f >= 0.0 => Some(V::Float(text::sqrt(f))), Some(N::fabs) => Some(V::Float(f.abs())), Some(N::exp) if f < 700.0 => Some(V::Float(crate::math::exp(f))), Some(N::log) if f > 0.0 => Some(V::Float(crate::math::log(f))), _ => None }; if let Some(v) = v { put(r, p.a, v); return Ok(()); } }
            if let (V::Dict(d), true, 1 | 2) = (&*b, sym == N::get as u32 && kw.is_empty(), n) { let v = match d.r().get(&*b.add(1))? { Some(v) => v.clone(), None => if n == 2 { (*b.add(2)).clone() } else { V::None } }; for i in 0..=n { clear(b.add(i)); } put(r, p.a, v); return Ok(()); }
            if let (V::List(l), true, 0) = (&*b, sym == N::pop as u32, n) { let k = l.len(); if k == 0 { fail!(IndexError, "pop from empty list") } let v = l.m().pop(k - 1); clear(b); put(r, p.a, v); return Ok(()); }
            if let (V::List(l), N::append, 1, true) = (&*b, known(sym).unwrap_or(N::print), n, kw.is_empty()) { let v = ptr::replace(b.add(1), V::Undef); note(&p.w, 128 | v.tag()); l.m().push(v); clear(b); V::None } else {
            let a = of(p.b + 1, n); let o = ptr::replace(b, V::Undef); method(&o, sym, a, kw, p.w.get() & 127 != 0)? }
        }
        O::Fun => {
            let code = c.inner[p.c as usize];
            let free = code.free.iter().map(|(here, i)| if *here { (*r.add(*i as usize)).clone() } else { let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; f.free[*i as usize].clone() }).collect();
            V::Fun(Rc::new(Fun::new(code, of(p.b, p.x as usize), free)))
        }
        O::Class => {
            let base = match take(c, r, p.b) { V::None => None, V::Class(k) => Some(k), _ => over("such a base") }; let exc = base.as_ref().is_some_and(|b| b.exc);
            let code = c.inner[p.c as usize]; let free = code.free.iter().map(|(here, i)| if *here { (*r.add(*i as usize)).clone() } else { let V::Fun(f) = &*r.sub(1) else { over("a lost function") }; f.free[*i as usize].clone() }).collect();
            let q = g().top.get(); ptr::write(q, V::Fun(Rc::new(Fun::new(code, vec![], free)))); let q = q.add(1); for i in 0..code.regs { ptr::write(q.add(i), V::Undef); }
            let at = g().at.get(); deeper()?; exec(code, q, 0)?; g().deep.set(g().deep.get() - 1); g().at.set(at);
            let own: Vec<(u32, V)> = code.names.iter().map(|n| (n.0, ptr::replace(q.add(n.1 as usize), V::Undef))).filter(|x| !matches!(x.1, V::Undef)).collect(); for i in 0..code.regs { clear(q.add(i)); } clear(q.sub(1));
            V::Class(Rc::new(Class { name: p.x as u32, own, fields: base.as_ref().map_or_else(Default::default, |b| b.fields.clone()), base, exc }))
        }
        O::Format => {
            let f = &c.formats[p.c as usize]; let mut o = vec![];
            for (i, (lit, how, spec, _)) in f.iter().enumerate() {
                o.extend(lit); if i + 1 == f.len() { break; } g().piece.set(i);
                let mut v = ptr::replace(r.add(p.b as usize + i * 2), V::Undef); match how { b'r' => v = s(text::repr(&v)?), b's' => v = s(text::string(&v)?), _ => {} }
                let sp = take(c, r, *spec); if let V::None = sp { text::write(&v, &mut o)?; } else { text::format(&v, sp.bytes().unwrap_or(b""), &mut o)?; }
            }
            s(o)
        }
        O::Sum => {
            let q = r.add(p.a as usize); let e = &mut *q.add(1); let q = &mut *q;
            if p.c == 1 { if let (V::Float(s), V::Float(x)) = (&*q, &*e) { if *x != 0.0 && x.is_finite() { *q = V::Float(*s + *x); } } return Ok(()); }
            let v = take(c, r, p.b); note(&p.t, pair(q, &v)); crate::builtin::sum_up(q, e, &v)?; return Ok(());
        }
        O::Best => { if p.c > 1 { if let V::Undef = *r.add(p.a as usize) { fail!(ValueError, "{}() iterable argument is empty", if p.c == 2 { "min" } else { "max" }) } return Ok(()); } let v = take(c, r, p.b); let q = &*r.add(p.a as usize); if !matches!(q, V::Undef) && !compare(if p.c == 0 { B::Lt } else { B::Gt }, &v, q)? { return Ok(()); } v }
        O::IsFile => { if !matches!(*r.add(p.a as usize), V::File(_)) { over("with such a thing") } return Ok(()); }
        O::Caught => { let e = g().exc.replace(V::None); g().handled.borrow_mut().push(e.clone()); e }
        O::Fits => V::Bool(err::fits(see(c, r, p.b), see(c, r, p.c))?),
        O::Over => { g().handled.borrow_mut().pop(); return Ok(()); }
        O::Raise => { let x = take(c, r, p.b); let y = if p.x == 1 { take(c, r, p.c) } else { V::None }; return err::raise(x, y, p.x) }
        _ => over("an odd instruction"),
    };
    put(r, p.a, v);
    Ok(())
}

// ---- what values can do ----
/// The bounds of a slice: start, end and step over n things. Empty if end is before start.
fn part(k: &[V], n: usize) -> Py<(i64, i64, i64)> {
    let n = n as i64; let get = |v: &V| Ok(match v { V::Int(i) => Some(*i), V::None => None, V::Bool(b) => Some(*b as i64), V::Big(_) => over("a huge place"), _ => fail!(TypeError, "slice indices must be integers or have an __index__ method") });
    let st = get(&k[2])?.unwrap_or(1); if st == 0 { fail!(ValueError, "slice step cannot be zero") }
    let fix = |i: i64| { let i = if i < 0 { i.saturating_add(n) } else { i }; if st > 0 { i.clamp(0, n) } else { i.clamp(-1, n - 1) } };
    Ok((get(&k[0])?.map_or(if st > 0 { 0 } else { n - 1 }, fix), get(&k[1])?.map_or(if st > 0 { n } else { -1 }, fix), st))
}
fn slice(o: &V, k: &[V]) -> Py<V> {
    if let Some(t) = o.text() {
        let (a, b, st) = part(k, t.len())?; if st == 1 { if b <= a { return Ok(s("")); } if a == 0 && b as usize == t.len() { return Ok(o.clone()); } let (a, b) = (t.byte(a as usize), t.byte(b as usize)); return Ok(s(&t.b[a..b])); }
        let c: Vec<char> = t.str().chars().collect(); let mut o = String::new(); let mut i = a; while if st > 0 { i < b } else { i > b } { o.push(c[i as usize]); i += st; } return Ok(s(o));
    }
    let steps = |(a, b, s): (i64, i64, i64)| { let mut i = a; core::iter::from_fn(move || if if s > 0 { i < b } else { i > b } { i += s; Some((i - s) as usize) } else { None }) };
    Ok(match o {
        V::Bytes(x) => { let (a, b, st) = part(k, x.b().len())?; if st != 1 { over("bytes in steps") } raw(&x.b()[a as usize..b.max(a) as usize]) }
        V::List(l) => { let p = part(k, l.len())?; if p.2 == 1 { V::List(Shared::new(l.part(p.0 as usize, p.1.max(p.0) as usize))) } else { let mut o = List::new(); for i in steps(p) { o.push(l.at(i)); } V::List(Shared::new(o)) } }
        V::Tuple(l) => tuple(steps(part(k, l.len())?).map(|i| l[i].clone()).collect()), V::None | V::Int(_) | V::Float(_) | V::Bool(_) | V::Set(_) | V::Obj(_) => fail!(TypeError, "'{}' object is not subscriptable", kind(o)), _ => over("a part of such a thing"),
    })
}
/// One ASCII character.
#[inline(always)]
pub fn letter(c: u8) -> V { let mut b = [0; 14]; b[0] = c; V::Short(1, b) }
pub fn item(o: &V, k: &V) -> Py<V> {
    Ok(match (o, k) {
        (V::List(l), V::Int(i)) => l.at(index(*i, l.len(), "list ")?), (V::Tuple(l), V::Int(i)) => l[index(*i, l.len(), "tuple ")?].clone(),
        (V::Short(..) | V::Str(_), V::Int(i)) => { let t = o.text().unwrap(); if t.len() == t.b.len() { return Ok(letter(t.b[index(*i, t.b.len(), "string ")?])); } let i = index(*i, t.len(), "string ")?; let (a, b) = (t.byte(i), t.byte(i + 1)); s(&t.b[a..b]) }
        (V::Bytes(b), V::Int(i)) => V::Int(b.b()[index(*i, b.b().len(), "")?] as i64),
        (V::Range(r), V::Int(i)) => V::Int(r.0 + index(*i, len(o)?, "range object ")? as i64 * r.2),
        (V::Dict(d), _) => {
            let data = d.r();
            if let Some(v) = data.get(k)? { return Ok(v.clone()); }
            if data.kind == 1 { return Ok(V::Int(0)); }
            let make = data.make.as_deref().cloned();
            drop(data);
            let Some(make) = make else { return Err(err::fail_with(N::KeyError, vec![k.clone()])) };
            let v = call(&make, vec![], vec![])?;
            d.m().put(k.clone(), v.clone())?;
            v
        },
        (V::Match(m), _) => m.group(k)?,
        (V::Fn(Mo::Environ, _), n) if n.text().is_some() => match bare::rt::getenv(n.bytes().unwrap()) { Some(v) => files::utf8(v.to_vec()), None => return Err(err::inside(N::KeyError, vec![n.clone()])) },
        (_, V::Bool(b)) => item(o, &V::Int(*b as i64))?,
        (V::List(_), _) => return Err(not_index("list", k)), (V::Tuple(_), _) => return Err(not_index("tuple", k)), (V::Short(..) | V::Str(_), _) => { if let V::Big(_) = k { over("a huge place") } fail!(TypeError, "string indices must be integers, not '{}'", kind(k)) }
        (V::None | V::Int(_) | V::Float(_) | V::Set(_) | V::Obj(_) | V::Fun(_), _) => fail!(TypeError, "'{}' object is not subscriptable", kind(o)),
        _ => over("a part of such a thing"),
    })
}
fn not_index(o: &str, k: &V) -> Raised { if let V::Big(_) = k { over("a huge place") } crate::err::error!(TypeError, "{o} indices must be integers or slices, not {}", kind(k)) }
/// From range()'s arguments.
pub fn range_of(v: &[V]) -> Py<(i64, i64, i64)> { let i = |k: usize| Ok(match &v[k] { V::Int(i) => *i, V::Bool(b) => *b as i64, V::Big(_) => over("a huge range"), x => fail!(TypeError, "'{}' object cannot be interpreted as an integer", kind(x)) }); let r = match v.len() { 1 => (0, i(0)?, 1), 2 => (i(0)?, i(1)?, 1), 3 => (i(0)?, i(1)?, i(2)?), _ => over("such a range") }; if r.2 == 0 { fail!(ValueError, "range() arg 3 must not be zero") } Ok(r) }
pub fn sign(op: B) -> &'static str { ["+", "-", "*", "/", "//", "%", "** or pow()", "&", "|", "^", "<<", ">>", "==", "!=", "<", "<=", ">", ">="][op as usize] }
pub fn compare(op: B, a: &V, b: &V) -> Py<bool> {
    use core::cmp::Ordering::*;
    Ok(match op {
        B::Eq => same(a, b), B::Ne => !same(a, b), B::In => within(a, b)?, B::NotIn => !within(a, b)?,
        B::Is | B::IsNot => { let y = match (a, b) { (V::None, V::None) => true, (V::Bool(a), V::Bool(b)) => a == b, (V::List(a), V::List(b)) => a.is(b), (V::Dict(a) | V::Set(a), V::Dict(b) | V::Set(b)) => a.is(b), (V::Obj(a), V::Obj(b)) => a.is(b), (V::Class(a), V::Class(b)) => a.is(b), (V::Fn(a, x), V::Fn(b, y)) => a == b && x == y, _ => { if a.tag() == b.tag() || a.text().is_some() && b.text().is_some() { over("which one it is") } false } }; y == (op == B::Is) }
        _ => { if let (V::Set(a), V::Set(b)) = (a, b) { let (a, b) = (&*a.r(), &*b.r()); let sub = |a: &Dict, b: &Dict| {
                for (k, _) in a.iter() { if !b.has(k)? { return Ok(false); } }
                Ok(true)
            };
            return Ok(match op { B::Le => sub(a, b)?, B::Ge => sub(b, a)?, B::Lt => a.n < b.n && sub(a, b)?, _ => b.n < a.n && sub(b, a)? }); }
            match cmp(a, b, sign(op))? { None => false, Some(o) => match op { B::Lt => o == Less, B::Le => o != Greater, B::Gt => o == Greater, _ => o != Less } } }
    })
}
fn within(a: &V, b: &V) -> Py<bool> {
    if let (Some(a), Some(b)) = (a.bytes(), b.bytes()) { return Ok(a.is_empty() || bare::sys::find(b, a).is_some()); }
    Ok(match (a, b) {
        (V::Bytes(a), V::Bytes(b)) => a.b().is_empty() || bare::sys::find(b.b(), a.b()).is_some(),
        (_, V::Dict(d) | V::Set(d)) => d.r().has(a)?, (_, V::List(l)) => l.iter().any(|x| same(a, &x)), (_, V::Tuple(l)) => l.iter().any(|x| same(a, x)),
        (_, V::Fn(Mo::Environ, _)) if a.text().is_some() => bare::rt::getenv(a.bytes().unwrap()).is_some(),
        (V::Int(i), V::Range(r)) => { let k = i - r.0; k % r.2 == 0 && k / r.2 >= 0 && ((k / r.2) as usize) < len(b)? }
        (_, V::View(w)) if w.1 == N::keys => w.0.r().has(a)?, (_, V::Range(_) | V::View(_) | V::Iter(_) | V::File(_)) => { let mut y = false; each(b, &mut |x| { y = same(a, &x); Ok(!y) })?; y }
        (_, V::Short(..) | V::Str(_)) => fail!(TypeError, "'in <string>' requires string as left operand, not {}", kind(a)),
        (_, V::None | V::Int(_) | V::Big(_) | V::Float(_) | V::Bool(_) | V::Obj(_) | V::Fun(_)) => fail!(TypeError, "argument of type '{}' is not a container or iterable", kind(b)),
        _ => over("looking in such a thing"),
    })
}
pub fn bin(op: B, a: &V, b: &V) -> Py<V> { binary(op, a, b, false) }
fn by_zero() -> Raised { crate::err::error!(ZeroDivisionError, "division by zero") }
/// Own: as in a += b.
pub fn binary(op: B, a: &V, b: &V, own: bool) -> Py<V> {
    if let (Some(x), Some(y)) = (num(a), num(b)) {
        if let (V::Bool(x), V::Bool(y), B::And | B::Or | B::Xor) = (a, b, op) { return Ok(V::Bool(match op { B::And => x & y, B::Or => x | y, _ => x ^ y })); }
        if let (Num::I(x), Num::I(y)) = (x, y) {
            let r = match op {
                B::Add => x.checked_add(y), B::Sub => x.checked_sub(y), B::Mul => x.checked_mul(y),
                B::Div => { if y == 0 { return Err(by_zero()) } if x.unsigned_abs().max(y.unsigned_abs()) >> 53 > 0 { None } else { return Ok(V::Float(x as f64 / y as f64)) } }
                B::Floor | B::Mod => { if y == 0 { return Err(by_zero()) } if y == -1 && x == i64::MIN { None } else { let (q, r) = (x / y, x % y); let low = r != 0 && (r < 0) != (y < 0); Some(if op == B::Floor { q - low as i64 } else if low { r + y } else { r }) } }
                B::Pow => if y < 0 { return power(x as f64, y as f64) } else { u32::try_from(y).ok().and_then(|y| x.checked_pow(y)) },
                B::And => Some(x & y), B::Or => Some(x | y), B::Xor => Some(x ^ y),
                B::Shl => if (0..63).contains(&y) { x.checked_mul(1 << y) } else if x == 0 && y >= 0 { Some(0) } else { None }, B::Shr => if y < 0 { None } else { Some(x >> y.min(63)) }, _ => None,
            };
            return Ok(match r { Some(r) => V::Int(r), None => big::op(op, a, b)?.unwrap() });
        }
        if op as u8 <= B::Pow as u8 { return fraction(op, x.f(), y.f()); }
    } else if let (V::Big(_), V::Big(_) | V::Int(_) | V::Bool(_)) | (V::Int(_) | V::Bool(_), V::Big(_)) = (a, b) { if let Some(v) = big::op(op, a, b)? { return Ok(v); } }
    else if let (V::Big(x), V::Float(y), 0..=6) = (a, b, op as u8) { return fraction(op, x.f()?, *y); } else if let (V::Float(x), V::Big(y), 0..=6) = (a, b, op as u8) { return fraction(op, *x, y.f()?); }
    if let (B::Add, Some(x), Some(y)) = (op, a.bytes(), b.bytes()) { if x.len() + y.len() > 14 { return Ok(V::Str(Str::cat(x, y))); } let mut o = [0; 14]; o[..x.len()].copy_from_slice(x); o[x.len()..x.len() + y.len()].copy_from_slice(y); return Ok(V::Short((x.len() + y.len()) as u8, o)); }
    let row = |v: &V| matches!(v, V::Short(..) | V::Str(_) | V::List(_) | V::Tuple(_) | V::Bytes(_));
    Ok(match (op, a, b) {
        (B::Add, V::Bytes(a), V::Bytes(b)) => V::Bytes(Str::cat(a.b(), b.b())),
        (B::Add, V::List(a), V::List(b)) => { let mut l = List::new(); l.add(&a.r()); l.add(&b.r()); V::List(Shared::new(l)) } (B::Add, V::Tuple(a), V::Tuple(b)) => tuple([&a[..], b].concat()),
        (B::Mul, x, V::Bool(n)) if row(x) => bin(op, x, &V::Int(*n as i64))?, (B::Mul, V::Bool(n), x) if row(x) => bin(op, x, &V::Int(*n as i64))?,
        (B::Mul, V::List(l), V::Int(n)) | (B::Mul, V::Int(n), V::List(l)) => { let l = &*l.r(); let n = (*n).max(0) as usize; let mut o = List::new(); if n > 0 && l.len() > 0 { if n.saturating_mul(l.len()) > 1 << 31 { over("a huge list") } o.add(l); o.reserve(n * l.len()); if l.len() == 1 { o.fill(l.at(0), n); } else { for _ in 1..n { o.add(l); } } } V::List(Shared::new(o)) }
        (B::Mul, V::Tuple(l), V::Int(n)) | (B::Mul, V::Int(n), V::Tuple(l)) => { let n = (*n).max(0) as usize; if n.saturating_mul(l.len()) > 1 << 31 { over("a huge tuple") } let mut o = Vec::with_capacity(n * l.len()); for _ in 0..n { o.extend_from_slice(l); } tuple(o) }
        (B::Mul, t, V::Int(n)) | (B::Mul, V::Int(n), t) if row(t) => { let (x, n) = (match t { V::Bytes(b) => b.b(), _ => t.bytes().unwrap() }, (*n).max(0) as usize); if n.saturating_mul(x.len()) > 1 << 31 { over("a huge text") } let r = x.repeat(n); if let V::Bytes(_) = t { raw(&r) } else { s(r) } }
        (B::Mul, x, V::Big(_)) | (B::Mul, V::Big(_), x) if row(x) => over("a huge number of them"),
        (B::Mul, x, y) | (B::Mul, y, x) if row(x) => fail!(TypeError, "can't multiply sequence by non-int of type '{}'", kind(y)),
        (B::Mod, t, _) if t.text().is_some() => s(text::percent(t.bytes().unwrap(), b)?), (B::Mod, V::Bytes(_), _) => over("bytes with formats"),
        (B::Div, V::Path(_), V::Path(_)) => files::join(a, b)?, (B::Div, V::Path(_), t) | (B::Div, t, V::Path(_)) if t.text().is_some() => files::join(a, b)?,
        (B::Or, V::Set(a), V::Set(b)) => { let mut d = Dict::set(); for x in [a, b] { for (k, _) in x.r().iter() { d.join(k.clone())?; } } V::Set(Shared::new(d)) }
        (B::Or, V::Dict(a), V::Dict(b)) if a.r().kind + b.r().kind == 0 => { let mut d = Dict::new(); for x in [a, b] { for (k, v) in x.r().iter() { d.put(k.clone(), v.clone())?; } } V::Dict(Shared::new(d)) }
        (B::And | B::Sub, V::Set(a), V::Set(b)) => { let mut d = Dict::set(); for (k, _) in a.r().iter() { if b.r().has(k)? == (op == B::And) { d.join(k.clone())?; } } V::Set(Shared::new(d)) }
        (B::Xor, V::Set(a), V::Set(b)) => { let mut d = Dict::set(); for (a, b) in [(a, b), (b, a)] { for (k, _) in a.r().iter() { if !b.r().has(k)? { d.join(k.clone())?; } } } V::Set(Shared::new(d)) }
        (_, V::Dict(d), V::Dict(e)) if d.r().kind + e.r().kind > 0 => over("arithmetic with counters"), (_, V::View(_), _) | (_, _, V::View(_)) | (B::Or, V::Class(_) | V::Fn(..) | V::None, V::Class(_) | V::Fn(..) | V::None) => over("such an operation"),
        (B::Add, V::Short(..) | V::Str(_), _) => fail!(TypeError, "can only concatenate str (not \"{}\") to str", kind(b)), (B::Add, V::List(_) | V::Tuple(_), _) => { let k = kind(a); fail!(TypeError, "can only concatenate {k} (not \"{}\") to {k}", kind(b)) }
        (B::Add, V::Bytes(_), _) => fail!(TypeError, "can't concat {} to bytes", kind(b)),
        _ => fail!(TypeError, "unsupported operand type(s) for {}: '{}' and '{}'", if own { if op == B::Pow { "**=".to_string() } else { format!("{}=", sign(op)) } } else { sign(op).to_string() }, kind(a), kind(b)),
    })
}
fn fraction(op: B, x: f64, y: f64) -> Py<V> {
    Ok(V::Float(match op {
        B::Add => x + y, B::Sub => x - y, B::Mul => x * y, B::Div => { if y == 0.0 { return Err(by_zero()) } x / y }
        B::Pow => return power(x, y),
        _ => { if y == 0.0 { return Err(by_zero()) } let mut m = x % y; let mut d = (x - m) / y; if m != 0.0 { if (y < 0.0) != (m < 0.0) { m += y; d -= 1.0; } } else { m = f64::from_bits(y.to_bits() & 1 << 63); } if op == B::Mod { m } else if d == 0.0 { f64::from_bits((x / y).to_bits() & 1 << 63) } else { let fl = text::floor(d); if d - fl > 0.5 { fl + 1.0 } else { fl } } }
    }))
}
fn power(x: f64, y: f64) -> Py<V> {
    if x == 0.0 && y < 0.0 { fail!(ZeroDivisionError, "zero to a negative power") } if x < 0.0 && x.is_finite() && y.is_finite() && text::floor(y) != y { over("a complex number") }
    let r = crate::math::pow(x, y); if r.is_infinite() && x.is_finite() && y.is_finite() { return Err(err::fail_with(N::OverflowError, vec![V::Int(34), s("Numerical result out of range")])) } Ok(V::Float(r))
}
/// Whether ours has this part of a module.
pub fn has(m: Mo, n: u32) -> bool { member(m, n).is_some() }
pub fn member(m: Mo, n: u32) -> Option<V> {
    use N::*; use crate::val::List as L; let n = known(n)?;
    let own: &[N] = match m {
        Mo::Sys => &[exit], Mo::Os => &[getenv, listdir, getcwd], Mo::OsPath => &[join, exists, basename, dirname, isfile, isdir, getsize, getmtime, splitext, expanduser],
        Mo::Re => &[search, match_, fullmatch, findall, finditer, N::sub, subn, N::split, compile, escape], Mo::Json => &[load, loads, dump, dumps], Mo::Math => &[N::sqrt, N::floor, ceil, radians, degrees, isnan, fabs, gcd, exp, log, log2, N::pow],
        Mo::Collections => &[Counter, defaultdict], Mo::Time => &[time, perf_counter, monotonic], Mo::Glob => &[glob], Mo::Pathlib => &[N::Path], Mo::Statistics => &[median], _ => &[],
    };
    if own.contains(&n) { return Some(if matches!(m, Mo::Collections | Mo::Pathlib) { V::Fn(Mo::Builtin, n) } else { V::Fn(m, n) }); }
    Some(match (m, n) {
        (Mo::Sys, argv) => { let mut l = L::new(); for x in &g().argv { l.push(x.clone()); } V::List(Shared::new(l)) } (Mo::Sys, stdin) => g().stdin.get_or_init(|| V::File(Shared::new(File::Stdin))).clone(), (Mo::Json, JSONDecodeError) => err::class(n)?, (Mo::Sys, stdout) => V::File(Shared::new(File::Stdout)), (Mo::Sys, stderr) => V::File(Shared::new(File::Stderr)),
        (Mo::Os, path) => V::Mod(Mo::OsPath), (Mo::Os, environ) => V::Fn(Mo::Environ, environ), (Mo::Os, sep) => s("/"),
        (Mo::Re, S | DOTALL) => V::Int(16), (Mo::Re, N::M | MULTILINE) => V::Int(8), (Mo::Re, I | IGNORECASE) => V::Int(2),
        (Mo::Math, pi) => V::Float(core::f64::consts::PI), (Mo::Math, e) => V::Float(core::f64::consts::E), (Mo::Math, inf) => V::Float(f64::INFINITY), (Mo::Math, nan) => V::Float(f64::NAN), (Mo::Math, tau) => V::Float(core::f64::consts::TAU),
        _ => return None,
    })
}
impl Obj { pub fn field(&self, n: u32) -> Option<V> { let i = self.class.fields.borrow().iter().position(|f| *f == n)?; self.at(i) } }
fn attr(o: &V, n: u32) -> Py<V> {
    if n == N::__class__ as u32 { return crate::builtin::call(N::type_, vec![o.clone()], vec![]); }
    Ok(match o {
        V::Obj(x) => match x.field(n) { Some(v) => v, None => match x.class.find(n) { Some(V::Fun(_)) => V::Bound(Rc::new((o.clone(), n))), Some(v) => v.clone(), None => return Err(err::no_attr(o, n)) } },
        V::Class(k) => match k.find(n) { Some(v) => v.clone(), None if n == N::__name__ as u32 => s(g().name(k.name as usize)), None => return Err(err::no_attr(o, n)) },
        V::Mod(m) => member(*m, n).unwrap_or_else(|| over("a part of a module")),
        _ => {
            let k = known(n).ok_or_else(|| err::no_attr(o, n))?;
            match o {
                V::Fn(Mo::Builtin, t) if k == N::__name__ => s(g().name(*t as usize)), V::Fun(f) if k == N::__name__ => if f.code.name >= u32::MAX - 1 { s("<lambda>") } else { s(g().name(f.code.name as usize)) },
                V::Fn(Mo::Builtin, t @ (N::str | N::list | N::dict | N::set | N::int)) => { if *t != N::str && k == N::fromkeys { over("fromkeys") } V::Fn(Mo::Of, k) }
                V::Path(p) => files::attr(p, k)?.unwrap_or_else(|| V::Bound(Rc::new((o.clone(), n)))),
                V::Stat(t) => match k { N::st_size => V::Int(t.0), N::st_mtime => V::Float(t.1), _ => over("a file's detail") },
                V::Match(_) if k == N::string => over("a match's text"), V::Re(r) if k == N::pattern => s(&r.src),
                _ => { if err::lacks(o, n) { return Err(err::no_attr(o, n)) } V::Bound(Rc::new((o.clone(), n))) }
            }
        }
    })
}
/// Lazy: an iterator will do where the original makes a list.
pub fn method(o: &V, n: u32, a: Vec<V>, kw: Kw, lazy: bool) -> Py<V> {
    match o {
        V::Mod(m) => return call(&member(*m, n).unwrap_or_else(|| over("a part of a module")), a, kw),
        V::Obj(x) => return Ok(match x.field(n) { Some(f) => call(&f, a, kw)?, None => { let f = x.class.find(n).ok_or_else(|| err::no_attr(o, n))?.clone(); let mut a = a; if let V::Fun(_) = f { a.insert(0, o.clone()); } call(&f, a, kw)? } }),
        V::Class(_) => return call(&attr(o, n)?, a, kw), _ => {}
    }
    let sym = n; let n = known(n).ok_or_else(|| err::no_attr(o, sym))?; if n == N::__class__ { return call(&attr(o, sym)?, a, kw); }
    Ok(match o {
        V::Short(..) | V::Str(_) => text::method(o, n, &a, &kw, lazy)?,
        V::Path(p) => files::path(p, n, &a, &kw)?, V::File(l) => files::method(l, n, &a)?,
        V::Re(r) => crate::re::method(r, n, &a, &kw)?, V::Match(m) => m.method(n, &a, &kw)?,
        V::Fn(Mo::Builtin, N::dict) if n == N::fromkeys && !a.is_empty() => { let mut d = Dict::new(); let v = a.get(1).cloned().unwrap_or(V::None); each(&a[0], &mut |k| { d.put(k, v.clone())?; Ok(true) })?; V::Dict(Shared::new(d)) }
        V::Fn(Mo::Environ, _) if n == N::get => crate::builtin::of(Mo::Os, N::getenv, a, kw)?,
        V::Fn(..) => call(&attr(o, sym)?, a, kw)?,
        _ => crate::builtin::method(o, n, a, kw)?,
    })
}
