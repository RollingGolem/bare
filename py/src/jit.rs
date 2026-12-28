// Machine code for loops and functions that run often, made for the kinds of values that came by so far. Whole numbers,
// fractions and booleans that stay what they are live in the processor's registers; everything else stays in ours.
// When something else comes by after all, the code puts everything back and the interpreter goes on from that instruction.
use crate::prelude::*;
use crate::err::{Py, Raised};
use crate::{asm::*, code::*, g, over, val::*, vm};
use core::{cell::{Cell, RefCell}, mem::{offset_of, transmute, MaybeUninit}};
use vm::{Frame, Slot};

/// How often a loop or function runs before it's worth it.
pub const LOOPS: u8 = 60;
const CALLS: u32 = 40;
const TRIES: u32 = 8;

/// A value as two registers return it.
#[repr(C)] pub struct Two(MaybeUninit<u64>, MaybeUninit<u64>);
/// Gets the registers, and where it's called from.
type Native = extern "C" fn(*mut V, usize) -> Two;
#[derive(Default)]
pub struct State {
    native: Cell<Option<Native>>,
    calls: Cell<u32>,
    places: RefCell<Vec<&'static Place>>,
    met: RefCell<Vec<(usize, Target)>>,
}
#[derive(Clone, Copy)]
enum Target { Class(&'static Rc<Class>), Code(&'static Code) }
struct Place {
    pc: usize, func: bool, seen: Vec<Cell<u32>>,
    unit: Cell<Option<(&'static Unit, Native)>>, tries: Cell<u32>,
}
struct Unit { c: &'static Code, place: &'static Place, needs: Vec<(u16, u32)>, exits: Vec<Exit>, bails: Cell<u32> }
/// Where the interpreter goes on, and which registers it gets back from where. Owe: values that were only borrowed.
struct Exit { pc: usize, back: Vec<(u16, Loc, u8)>, owe: Vec<u16>, bail: bool }
impl State {
    #[inline(always)]
    #[expect(unsafe_code, reason = "native function ABI returns a tagged value in two registers")]
    pub fn invoke(&self, r: Frame<'_>, at: usize) -> Option<Py<V>> {
        let f = self.native.get()?;
        // The generated return path transfers one V in RAX:RDX, including padding.
        let v = unsafe { transmute::<Two, V>(f(r.raw(), at)) };
        Some(if matches!(v, V::Undef) { Err(Raised) } else { Ok(v) })
    }
    fn note(&self, pc: usize, target: impl FnOnce() -> Target) {
        let mut met = self.met.borrow_mut();
        if !met.iter().any(|y| y.0 == pc) { met.push((pc, target())); }
    }
    // Code lives for the script. Keep the class alive just as long as its compiled guards.
    pub fn meet(&self, pc: usize, k: &Rc<Class>) { self.note(pc, || Target::Class(Box::leak(Box::new(k.clone())))); }
    pub fn call(&self, pc: usize, c: &'static Code) { self.note(pc, || Target::Code(c)); }
    fn at(&self, pc: usize) -> Option<Target> { self.met.borrow().iter().find(|y| y.0 == pc).map(|y| y.1) }
    fn place(&self, pc: usize, func: bool, n: usize) -> &'static Place {
        let mut places = self.places.borrow_mut();
        if let Some(&p) = places.iter().find(|p| p.pc == pc && p.func == func) { return p; }
        let p = Box::leak(Box::new(Place { pc, func, seen: vec![Cell::new(0); n], unit: Cell::new(None), tries: Cell::new(0) }));
        places.push(p);
        p
    }
}
impl Place {
    fn observe(&self, regs: &[Slot]) {
        for (mask, v) in self.seen.iter().zip(regs) { mask.set(mask.get() | 1 << v.tag()); }
    }
}
#[cold]
pub fn called(c: &'static Code, r: Frame<'_>) {
    let n = c.jit.calls.get() + 1; c.jit.calls.set(n); if n < CALLS || c.gen || c.class || c.star.is_some() || c.kw.is_some() { return; }
    c.jit.calls.set(0);
    let p = c.jit.place(0, true, c.regs);
    if p.tries.get() >= TRIES { return; }
    p.tries.set(p.tries.get() + 1);
    p.observe(&r[..c.params.len()]);
    if let Some((_, f)) = make(c, p) { c.jit.native.set(Some(f)); }
}
/// At the start of a loop that ran often: goes on in machine code, and answers where that stopped.
#[cold]
#[expect(unsafe_code, reason = "generated loop ABI returns a checked continuation in RAX")]
pub fn loop_at(c: &'static Code, r: Frame<'_>, pc: usize) -> Py<usize> {
    let p = c.jit.place(pc, false, c.regs);
    for round in 0..2 {
        let regs = &*r;
        if let Some((u, f)) = p.unit.get() {
            if u.bails.get() < 2 && u.needs.iter().all(|(s, m)| m >> regs[*s as usize].tag() & 1 != 0) {
                // Loop exits always return an initialized instruction index in RAX.
                let next = unsafe { f(r.raw(), 0).0.assume_init() } as usize;
                return if next == usize::MAX { Err(Raised) } else { Ok(next) };
            }
        }
        if round > 0 || p.tries.get() >= TRIES { break; }
        p.tries.set(p.tries.get() + 1);
        p.observe(regs);
        p.unit.set(make(c, p));
    }
    c.ops[pc].t.set(0);
    Ok(pc + 1)
}
// Generated code can re-enter Rust only while its original Frame is live.
// A leaf generator has private storage. Other frames are checked against the VM stack.
#[inline(always)]
#[expect(unsafe_code, reason = "a compiled callback borrows its suspended generator frame")]
fn with_frame<T>(c: &'static Code, r: *mut V, f: impl FnOnce(Frame<'_>) -> T) -> T {
    let base = r.wrapping_sub(1);
    let stack = if c.gen && c.leaf {
        // The suspended generator owns the function and exactly c.regs slots.
        // The callback cannot return a reference to them.
        unsafe { core::slice::from_raw_parts(base.cast::<Slot>(), c.regs + 1) }
    } else { g().tail(base) };
    f(Frame::new(c, stack))
}
#[expect(unsafe_code, reason = "recover native registers spilled to the active machine stack")]
extern "C" fn stop(u: &Unit, id: usize, r: *mut V, spilled: *const u64) -> Two {
    with_frame(u.c, r, |r| {
        let e = &u.exits[id];
        for (s, l, tag) in &e.back {
            let v = match l {
                Loc::G(n) => g().saved[*n as usize].get(),
                Loc::X(n) => g().saved[16 + *n as usize].get(),
                // Loc::S names a spill allocated on the current native stack.
                Loc::S(k) => unsafe { *spilled.add(*k as usize) },
                Loc::F => continue,
            };
            r[*s as usize].set(match *tag { INT => V::Int(v as i64), FLOAT => V::Float(f64::from_bits(v)), _ => V::Bool(v & 1 != 0) });
        }
        for s in &e.owe { core::mem::forget(r[*s as usize].read()); }
        let pc = e.pc; let p = u.place;
        if e.bail {
            u.bails.set(u.bails.get().saturating_add(1));
            if u.bails.get() >= 2 && p.func { u.c.jit.native.set(None); u.c.jit.calls.set(CALLS / 2); }
        }
        if !p.func { return Two(MaybeUninit::new(pc as u64), MaybeUninit::new(0)); }
        if pc == 0 { p.observe(&r[..u.c.params.len()]); }
        let v = vm::exec(u.c, r, pc); if v.is_ok() { g().deep.set(g().deep.get() - 1); } Two::value(v)
    })
}
impl Two {
    #[expect(unsafe_code, reason = "pass padding through the generated two-register ABI without reading it")]
    fn value(v: Py<V>) -> Self {
        // Undef is never a Python return value. Padding remains uninitialized.
        unsafe { transmute::<V, Two>(v.unwrap_or(V::Undef)) }
    }
}
fn position(c: &Code, p: &Op, r: *mut V) {
    if !c.gen || !c.leaf { g().top.set(r.wrapping_add(c.regs)); }
    g().at.set(p as *const Op as usize);
}
extern "C" fn do_step(c: &'static Code, p: &Op, r: *mut V) -> usize {
    position(c, p, r);
    with_frame(c, r, |r| vm::step(c, p, r).is_err() as usize)
}
extern "C" fn do_next(c: &'static Code, p: &Op, r: *mut V) -> usize {
    position(c, p, r);
    with_frame(c, r, |r| {
        let result = if p.o == O::Next { vm::next(r, p) } else {
            let y = vm::next_all(r, p);
            if matches!(y, Ok(false)) { r[p.b as usize].clear(); }
            y
        };
        result.map_or(2, |more| more as usize)
    })
}
extern "C" fn do_truth(p: &V) -> usize { vm::truth(p) as usize }
extern "C" fn do_drop(p: &Slot) { p.clear(); }
extern "C" fn do_enter(c: &'static Code, r: *mut V, at: usize) -> Two { g().at.set(at); with_frame(c, r, |r| Two::value(vm::enter(c, r))) }
extern "C" fn do_letter(o: &V, i: i64, at: usize, top: *mut V) -> Two { g().at.set(at); if !top.is_null() { g().top.set(top); } Two::value(vm::item(o, &V::Int(i))) }
extern "C" fn too_many() -> ! { crate::over("too many references") }
extern "C" fn do_new(k: &Rc<Class>) -> usize { let o = Obj::new(k.clone()); let a = o.addr(); core::mem::forget(o.clone()); core::mem::forget(o); a }
extern "C" fn no_result(at: usize, top: *mut V) { g().at.set(at); g().top.set(top); over("a result of __init__") }
extern "C" fn too_deep(top: *mut V) { let g = g(); g.top.set(top); g.deep.set(g.deep.get() - 1); g.at.set(g.calls[g.deep.get()].get()); let _ = vm::too_deep(); }

// ---- memory for code ----
/// Each unit owns whole pages. No published instruction becomes writable again.
#[expect(unsafe_code, reason = "publishing machine code needs executable mappings and an ABI entry point")]
fn place(b: &[u8]) -> Option<Native> {
    const MOST: usize = 8 << 20;
    let size = b.len().next_multiple_of(4096);
    if size == 0 || size > MOST - g().code_bytes.get() { return None; }
    // mmap gives us fresh private bytes. Only publish after a successful RW -> RX transition.
    unsafe {
        let p = bare::rt::call(9, 0, size, 3, 0x22, usize::MAX, 0);
        if p <= 0 { return None; }
        let at = p as usize;
        core::slice::from_raw_parts_mut(at as *mut u8, b.len()).copy_from_slice(b);
        if bare::rt::call(10, at, size, 5, 0, 0, 0) != 0 {
            bare::rt::call(11, at, size, 0, 0, 0, 0);
            return None;
        }
        bare::rt::call(462, at, size, 0, 0, 0, 0); // mseal where available
        g().code_bytes.set(g().code_bytes.get() + size);
        Some(transmute::<usize, Native>(at))
    }
}

// ---- what an instruction reads and makes ----
fn io(c: &Code, p: &Op) -> Option<(Vec<u16>, Vec<u16>)> {
    let row = |b: u16, n: u16| -> Vec<u16> { (b..b + n).map(|r| r | LAST).collect() };
    Some(match p.o {
        O::Add | O::Sub | O::Mul | O::Div | O::Floor | O::Mod | O::Pow | O::And | O::Or | O::Xor | O::Shl | O::Shr | O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge | O::In | O::NotIn | O::Is | O::IsNot | O::Item => (vec![p.b, p.c], vec![p.a]),
        O::Grow | O::Best => (vec![p.a, p.b], vec![p.a]), O::Neg | O::Move | O::CellGet | O::Attr => (vec![p.b], vec![p.a]), O::Builtin => (row(p.b, p.c), vec![p.a]), O::Get | O::FreeGet | O::Unset => (vec![], vec![p.a]), O::Set | O::FreeSet | O::Return => (vec![p.b], vec![]),
        O::Accumulate | O::CellSet | O::SetAttr | O::Push | O::PushAll | O::Join | O::PutAll | O::Append | O::DelItem => (vec![p.a, p.b], vec![]), O::Share | O::Freeze => (vec![p.a], vec![p.a]), O::Check | O::IsFile | O::Unless | O::When => (vec![p.a], vec![]),
        O::SetItem | O::Put => (vec![p.a, p.b, p.c], vec![]), O::Slice => ([vec![p.b], row(p.c, 3)].concat(), vec![p.a]), O::SetSlice => ([vec![p.a, p.c], row(p.b, 3)].concat(), vec![]),
        O::List | O::Tuple | O::SetOf => (row(p.b, p.c), vec![p.a]), O::Dict => (row(p.b, p.c * 2), vec![p.a]), O::Fun => (row(p.b, p.x), vec![p.a]),
        O::Iter => (vec![p.b], vec![p.a, p.a + 1, p.a + 2]), O::Range => (row(p.b, p.c), vec![p.a, p.a + 1, p.a + 2]),
        O::Next => (vec![p.b, p.b + 1, p.b + 2], vec![p.a, p.b + 1, p.b + 2]), O::NextAll => (vec![p.b, p.b + 1, p.b + 2], [vec![p.b + 1, p.b + 2], (p.a..p.a + p.x).collect()].concat()),
        O::Unpack => (vec![p.b], (p.a..p.a + p.c).collect()), O::Spread => (vec![p.b], (p.a..p.a + p.c + p.x + 1).collect()),
        O::Call | O::CallNamed | O::Method | O::MethodNamed => (row(p.b, p.c + 1), vec![p.a]), O::CallAll => (row(p.b, 3), vec![p.a]),
        O::Format => { let f = &c.formats[p.c as usize]; let mut v = vec![]; for (i, x) in f[..f.len() - 1].iter().enumerate() { v.push((p.b + i as u16 * 2) | LAST); v.push(x.2); } (v, vec![p.a]) }
        O::Sum => (if p.c == 1 { vec![p.a, p.a + 1] } else { vec![p.a, p.a + 1, p.b] }, vec![p.a, p.a + 1]),
        O::Done | O::Raise | O::Jump | O::Loop | O::Yield => (vec![], vec![]), _ => return None,
    })
}
/// Whether the interpreter took note of it but it never ran.
fn cold(p: &Op) -> bool { p.t.get() == 0 && matches!(p.o, O::Add | O::Sub | O::Mul | O::Div | O::Floor | O::Mod | O::Pow | O::And | O::Or | O::Xor | O::Shl | O::Shr | O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge | O::Grow | O::Neg | O::Unless | O::When | O::Next | O::Call | O::Item | O::SetItem | O::Get | O::Attr | O::SetAttr | O::Method | O::Append | O::Push | O::Iter | O::Builtin | O::CellGet | O::FreeGet) || matches!(p.o, O::Yield | O::Raise) }

// ---- values ----
const TB: u32 = 1 << 2; const TI: u32 = 1 << 3; const TF: u32 = 1 << 4; const TFUN: u32 = 1 << 14; const TLIST: u32 = 1 << 9; const TTUPLE: u32 = 1 << 10; const TOBJ: u8 = 26; const TEXT: u32 = 1 << 5 | 1 << 8; const ALL: u32 = (1 << 28) - 1; const HEAPS: u32 = ALL & !255;
fn tag_of(m: u32) -> u8 { m.trailing_zeros() as u8 }
/// Where a value lives: in one of the processor's registers, on its stack, or in our own registers, with its tag.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Loc { G(u8), X(u8), S(u16), F }
/// How an instruction is done. Arith and Cmp: whether each side is a whole number.
#[derive(Clone, Copy)]
enum Way { Cold, None, Arith(bool, bool), Cmp(bool, bool), IsNone, Move, Get, Item(u8), SetItem(u8), Push(u8), Attr(usize, usize), SetAttr(usize, usize), Range, NextRange, NextList(u8), Call(&'static Code), /** Of a class's method, and making an object. */ Invoke(usize, &'static Code), New(&'static Rc<Class>, &'static Code), /** Into several registers: from a tuple, and from the next one in a list. */ Unpack, NextTuple, /** len() of a list or tuple */ Len(bool), Best(bool, bool), Abs(bool), Float(bool), Int(bool), Root(bool), Letter, SameText, /** A variable of an outer function: which, or 65535 for one of our own. */ Outer(u16), SetOuter(u16), Jump, Cond, Return, Sum(bool), Step }
struct J<'a> {
    c: &'static Code, lo: usize, hi: usize, func: bool, ops: &'a [Op], /** For each instruction the value in each register before it, 0 for none. */ st: Vec<Vec<u32>>, defs: Vec<Vec<u32>>, up: Vec<u32>, mask: Vec<u32>, force: Vec<bool>, borrowed: Vec<bool>,
    way: Vec<Way>, loc: Vec<Loc>, /** The registers of the caller that it uses. */ kept: Vec<u8>, spills: u16, a: Asm, label: Vec<usize>, jumps: Vec<(usize, usize)>, errors: Vec<usize>, exits: Vec<Exit>, /** The exits before an instruction. */ early: Vec<(usize, usize)>, stubs: Vec<Box<dyn FnOnce(&mut J)>>, outs: Vec<(usize, usize)>, unit: usize, frame: i32, target: Vec<bool>, /** Which of our registers others look into meanwhile, such as functions and handlers of exceptions. */ seen: Vec<bool>,
}
type St = Vec<u32>;

fn make(c: &'static Code, p: &'static Place) -> Option<(&'static Unit, Native)> {
    let lo = p.pc; let ops = &c.ops[..];
    let hi = if p.func { ops.len() } else { (lo..ops.len()).rev().find(|i| matches!(ops[*i].o, O::Jump | O::Unless | O::When) && ops[*i].to() == lo)? + 1 };
    // Going in and out for each value of a generator would cost more than it saves.
    if (hi - lo) * c.regs > 1 << 20 || ops[lo..hi].iter().any(|p| p.o == O::Yield) { return None; }
    let n = hi - lo;
    let mut j = J { c, lo, hi, func: p.func, ops, st: vec![vec![]; n], defs: vec![vec![]; n], up: vec![0], mask: vec![0], force: vec![false], borrowed: vec![], way: vec![Way::None; n], loc: vec![], kept: vec![], spills: 0, a: Asm::default(), label: vec![usize::MAX; n], jumps: vec![], errors: vec![], exits: vec![], early: vec![], stubs: vec![], outs: vec![], unit: 0, frame: 0, target: vec![false; n], seen: vec![] };
    j.seen = (0..c.regs).map(|i| c.def == 0 && c.shared.get(i) == Some(&true)).collect();
    if c.tries.iter().any(|t| t.0 < lo && hi <= t.1) { for pc in (0..lo).chain(hi..ops.len()) { match io(c, &ops[pc]) { Some((r, d)) => for x in r.into_iter().chain(d) { if x & CONST == 0 { j.seen[(x & !LAST) as usize] = true; } }, None => { let x = ops[pc].c; if ops[pc].o == O::Fits && x & CONST == 0 { j.seen[(x & !LAST) as usize] = true; } } } } }
    let first: St = (0..c.regs).map(|i| { if p.func && i >= c.params.len() && !c.unset.contains(&(i as u16)) { return 0; } let w = j.web(); let m = p.seen[i].get(); j.mask[w as usize] = if p.func && i >= c.params.len() { 1 } else if p.func && m.count_ones() > 1 { ALL } else if p.func && m & (TI | TF | TB) == 0 { ALL } else { m }; j.force[w as usize] = j.seen[i]; if j.force[w as usize] { j.mask[w as usize] = ALL; } w }).collect();
    j.flow(first.clone())?; j.kinds(); j.plan(); j.borrow(); j.give();
    let mut u = Box::new(Unit { c, place: p, needs: vec![], exits: vec![], bails: Cell::new(0) });
    j.unit = &*u as *const Unit as usize;
    j.write(&first);
    // What it was entered with has to be the same the next time.
    if !p.func { u.needs = (0..c.regs).filter(|i| first[*i] != 0 && j.used(*i, &first)).map(|i| (i as u16, j.mask[j.root(first[i])])).filter(|x| x.1 != ALL).collect(); }
    let f = place(&j.a.b)?; u.exits = core::mem::take(&mut j.exits);
    // Code that is still running may need it, so it stays.
    Some((Box::leak(u), f))
}
impl J<'_> {
    fn web(&mut self) -> u32 { let n = self.up.len() as u32; self.up.push(n); self.mask.push(0); self.force.push(false); n }
    fn root(&self, mut w: u32) -> usize { while self.up[w as usize] != w { w = self.up[w as usize]; } w as usize }
    fn join(&mut self, a: u32, b: u32) { let (a, b) = (self.root(a), self.root(b)); if a != b { self.up[b] = a as u32; let (m, f) = (self.mask[b], self.force[b]); self.mask[a] |= m; self.force[a] |= f; } }
    fn used(&self, i: usize, first: &St) -> bool { let w = self.root(first[i]); self.loc[w] != Loc::F || self.mask[w] != ALL }
    fn inside(&self, pc: usize) -> bool { pc >= self.lo && pc < self.hi }

    // ---- 1. which value is where ----
    /// After an instruction: what's gone, and what's new. Past: a loop that ended.
    fn after(&self, pc: usize, st: &St, past: bool) -> St {
        let p = &self.ops[pc]; let mut s = st.clone(); let Some((r, d)) = io(self.c, p) else { return s };
        for x in r { if x & CONST == 0 && x & LAST != 0 { s[(x & !LAST) as usize] = 0; } }
        if past { for i in 0..3 { s[p.b as usize + i] = 0; } if p.o == O::NextAll { for i in 0..p.x { s[(p.a + i) as usize] = 0; } } return s; }
        if p.o == O::Done { for i in 0..3 { s[p.a as usize + i] = 0; } }
        for (k, x) in d.iter().enumerate() { s[*x as usize] = self.defs[pc - self.lo][k]; }
        s
    }
    fn next(&self, pc: usize) -> Vec<(usize, bool)> { let p = &self.ops[pc]; if cold(p) { return vec![]; } match p.o { O::Jump => vec![(p.to(), false)], O::Unless | O::When => vec![(pc + 1, false), (p.to(), false)], O::Next | O::NextAll => vec![(pc + 1, false), (pc + p.c as usize, true)], O::Return => vec![], _ => vec![(pc + 1, false)] } }
    fn flow(&mut self, first: St) -> Option<()> {
        let lo = self.lo; let mut todo = vec![lo]; self.st[0] = first; let mut rounds = 0;
        while let Some(pc) = todo.pop() {
            rounds += 1; if rounds > 200000 { return None; }
            let p = &self.ops[pc]; let (_, d) = io(self.c, p)?;
            if self.defs[pc - lo].is_empty() && !d.is_empty() { let v: Vec<u32> = d.iter().map(|x| { let w = self.web(); if self.seen[*x as usize] { self.force[w as usize] = true; self.mask[w as usize] = ALL; } w }).collect(); self.defs[pc - lo] = v; }
            let st = self.st[pc - lo].clone();
            for (to, past) in self.next(pc) {
                if !self.inside(to) { continue; }
                if to != pc + 1 || past { self.target[to - lo] = true; }
                let s = self.after(pc, &st, past); let t = to - lo;
                if self.st[t].is_empty() { self.st[t] = s; todo.push(to); continue; }
                let mut again = false;
                for i in 0..s.len() { let (a, b) = (self.st[t][i], s[i]); if b == 0 || a == b { continue; } if a == 0 { self.st[t][i] = b; again = true; } else { self.join(a, b); } }
                if again { todo.push(to); }
            }
        }
        Some(())
    }
    // ---- 2. what kind each value is ----
    fn kind(&self, pc: usize, x: u16) -> u32 { if x & CONST != 0 { return 1 << self.c.k[(x & !CONST) as usize].tag(); } let w = self.st[pc - self.lo][(x & !LAST) as usize]; if w == 0 { ALL } else { self.mask[self.root(w)] } }
    /// Whether each side is a whole number, if both are numbers and always the same.
    fn sides(&self, pc: usize, a: u16, b: u16) -> Option<(bool, bool)> {
        let t = self.ops[pc].t.get(); let (m, n) = (self.kind(pc, a), self.kind(pc, b));
        let one = |m: u32, seen: Option<bool>| match m { TI => Some(true), TF => Some(false), _ => seen.filter(|i| m & if *i { TI } else { TF } != 0) };
        Some((one(m, match t { 1 | 3 => Some(true), 2 | 4 => Some(false), _ => None })?, one(n, match t { 1 | 4 => Some(true), 2 | 3 => Some(false), _ => None })?))
    }
    fn konst(&self, x: u16) -> Option<i64> { if x & CONST != 0 { if let V::Int(i) = self.c.k[(x & !CONST) as usize] { return Some(i); } } None }
    /// What an instruction's results are, and whether that's certain.
    fn makes(&self, pc: usize) -> Vec<(u32, bool)> {
        let p = &self.ops[pc]; let plain = |t: u8| if (2..5).contains(&t) { (1 << t, false) } else { (ALL, true) };
        // Those that the interpreter does don't look at the kinds first.
        let known = |a: u16, b: u16| matches!(self.kind(pc, a), TI | TF) && matches!(self.kind(pc, b), TI | TF);
        let nums = |a: u16, b: u16, o: O| match self.sides(pc, a, b) { None => (ALL, true), Some(s) => match o { O::Div => (TF, true), O::Add | O::Sub | O::Mul => (if s.0 && s.1 { TI } else { TF }, true), O::Floor | O::Mod => (if s.0 && s.1 { TI } else { TF }, s.0 && s.1 || known(a, b)), O::Pow => (if s.0 && s.1 { TI } else { TF }, self.konst(b) == Some(2) || !(s.0 && s.1) && known(a, b)), O::And | O::Or | O::Xor | O::Shl | O::Shr if s.0 && s.1 => (TI, true), _ => (ALL, true) } };
        match p.o {
            O::Add | O::Sub | O::Mul | O::Div | O::Floor | O::Mod | O::Pow | O::And | O::Or | O::Xor | O::Shl | O::Shr => vec![nums(p.b, p.c, p.o)],
            O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge | O::In | O::NotIn | O::Is | O::IsNot => vec![(TB, true)],
            O::Grow => vec![nums(p.a, p.b, ar(binary_op(p.w.get())))], O::Move => vec![(self.kind(pc, p.b), true)], O::Neg => vec![match self.kind(pc, p.b) { m @ (TI | TF) => (m, p.x == 0), _ => plain(p.t.get()) }],
            O::Get | O::Attr | O::Call | O::Method | O::Builtin | O::CellGet | O::FreeGet => vec![plain(p.t.get())],
            O::Item => vec![match p.t.get() { 2 => plain(3), 3 => plain(4), 4 => plain(2), _ => plain(p.u.get()) }],
            O::List => vec![(TLIST, true)], O::Tuple | O::Freeze => vec![(TTUPLE, true)], O::Dict => vec![(1 << 11, true)], O::SetOf => vec![(1 << 12, true)], O::Fun => vec![(TFUN, true)], O::Format => vec![(TEXT, true)], O::Unset => vec![(1, true)],
            O::Range => vec![(TI, true); 3], O::Iter => if p.t.get() == INT_TAG { vec![(TI, false); 3] } else if matches!(p.t.get(), 9 | 10) { vec![(1 << p.t.get(), false), (TI, false), (1, true)] } else { vec![(ALL & !TI, true), (TI | 1, true), (1, true)] },
            O::Next => { let i = match p.t.get() { 1 => vec![(TI, true), (TI, true)], _ => vec![(self.kind(pc, p.b + 1), true), (self.kind(pc, p.b + 2), true)] }; [vec![match p.t.get() { 1 => (TI, true), 3 => plain(3), 4 => plain(4), 5 => plain(2), _ => plain(p.u.get()) }], i].concat() }
            O::NextAll => [vec![(self.kind(pc, p.b + 1), true), (self.kind(pc, p.b + 2), true)], (0..p.x as usize).map(|i| plain(vm::seen(p, i))).collect()].concat(),
            O::Unpack => (0..p.c as usize).map(|i| plain(vm::seen(p, i))).collect(),
            O::Sum => { let (a, b) = (self.kind(pc, p.a), if p.c == 1 { 1 << 1 } else { self.kind(pc, p.b) }); if a == TI && b & !TI == 0 { vec![(TI, true), (2, true)] } else { vec![(ALL, true), (TF | 2, true)] } }
            _ => vec![(ALL, true); self.defs[pc - self.lo].len()],
        }
    }
    fn live(&self) -> Vec<usize> { (self.lo..self.hi).filter(|pc| !self.st[pc - self.lo].is_empty()).collect() }
    fn kinds(&mut self) {
        let v = self.live();
        loop {
            let mut more = false;
            for &pc in &v {
                if cold(&self.ops[pc]) { continue; }
                if let Some((r, _)) = io(self.c, &self.ops[pc]) { if r.iter().any(|x| self.kind(pc, *x) == 0) && !matches!(self.ops[pc].o, O::Next | O::NextAll) { continue; } }
                for (k, (m, _)) in self.makes(pc).into_iter().enumerate() { let w = self.root(self.defs[pc - self.lo][k]); if self.mask[w] | m != self.mask[w] { self.mask[w] |= m; more = true; } }
            }
            if !more { break; }
        }
    }
    /// The class met at an instruction, and the code of its method with that many arguments.
    fn method(&self, pc: usize, n: u32, args: u16) -> Option<(&'static Rc<Class>, &'static Code)> { let Target::Class(c) = self.c.jit.at(pc)? else { return None }; let Some(V::Fun(f)) = c.find(n) else { return None }; if f.free.is_empty() && f.code.simple(args as usize + 1) { Some((c, f.code)) } else { None } }
    fn bare(&self, w: u32) -> bool { let r = self.root(w); !self.force[r] && matches!(self.mask[r], TI | TF | TB) }
    // ---- 3. how to do each instruction ----
    fn plan(&mut self) {
        for pc in self.live() {
            let p = &self.ops[pc]; let int = |x: u16| self.kind(pc, x) & TI != 0; let list = |x: u16| x & CONST == 0 && self.kind(pc, x) & TLIST != 0;
            let arith = |o: O, a: u16, b: u16| match self.sides(pc, a, b) { None => Way::Step, Some((i, k)) => match o {
                O::Add | O::Sub | O::Mul | O::Div => Way::Arith(i, k), O::Floor | O::Mod | O::And | O::Or | O::Xor if i && k => Way::Arith(i, k), O::Shl | O::Shr if i && k => Way::Arith(i, k),
                O::Pow if self.konst(b) == Some(2) => Way::Arith(i, k), _ => Way::Step } };
            let w = if cold(p) { Way::Cold } else { match p.o {
                O::Loop => Way::None, O::Jump => Way::Jump, O::Unless | O::When => Way::Cond, O::Return => if self.func { Way::Return } else { Way::Cold },
                O::Add | O::Sub | O::Mul | O::Div | O::Floor | O::Mod | O::Pow | O::And | O::Or | O::Xor | O::Shl | O::Shr => arith(p.o, p.b, p.c), O::Grow => arith(ar(binary_op(p.w.get())), p.a, p.b),
                O::Eq | O::Ne | O::Lt | O::Le | O::Gt | O::Ge => self.sides(pc, p.b, p.c).map_or(Way::Step, |s| Way::Cmp(s.0, s.1)).or_text(p.t.get() == 6 && matches!(p.o, O::Eq | O::Ne) && self.kind(pc, p.b) & 32 != 0 && self.kind(pc, p.c) & 32 != 0),
                O::Is | O::IsNot if p.c & CONST != 0 && matches!(self.c.k[(p.c & !CONST) as usize], V::None) && p.b & CONST == 0 => Way::IsNone,
                O::Neg if p.x > 0 => Way::Step, O::Neg => match self.kind(pc, p.b) { TI | TF => Way::Arith(self.kind(pc, p.b) == TI, true), _ => Way::Step },
                O::Move => Way::Move, O::Get => Way::Get, O::Check if p.a & CONST == 0 => Way::Move, O::Unset => Way::Move,
                O::Item if p.t.get() == 8 && int(p.c) && self.kind(pc, p.b) & TEXT != 0 => Way::Letter, O::Item if int(p.c) && list(p.b) && (1..5).contains(&p.t.get()) => Way::Item(p.t.get() - 1), O::Item if int(p.c) && p.b & CONST == 0 && p.t.get() == 6 => Way::Item(9),
                O::SetItem if int(p.b) && list(p.a) && (2..5).contains(&p.t.get()) && self.kind(pc, p.c) & [0, TI, TF, TB][p.t.get() as usize - 1] != 0 => Way::SetItem(p.t.get() - 1),
                O::Push | O::Append if list(p.a) && (2..5).contains(&p.t.get()) && self.kind(pc, p.b) & 1 << p.t.get() != 0 => Way::Push(match p.t.get() { 2 => BOOL, 3 => INT, _ => FLOAT }),
                O::Push | O::Append if list(p.a) && p.t.get() >= HEAP && p.b & (LAST | CONST) == LAST && !self.bare(self.st[pc - self.lo][(p.b & !LAST) as usize]) => Way::Push(ANY),
                O::Attr | O::SetAttr if p.w.get() == 0 && (p.o == O::SetAttr || p.b & CONST == 0) => match self.c.jit.at(pc) { Some(Target::Class(class)) => { let k = class.addr(); let f = class.fields.borrow().iter().position(|f| *f == p.x as u32); match f.filter(|i| *i < 100) { Some(i) if p.o == O::Attr => Way::Attr(k, i), Some(i) => Way::SetAttr(k, i), None => Way::Step } } _ => Way::Step },
                O::Range if p.c < 3 && (0..p.c).all(|i| self.kind(pc, p.b + i) & TI != 0) => Way::Range,
                O::Next if p.t.get() == 1 && [0, 1, 2].iter().all(|i| self.kind(pc, p.b + i) == TI) => Way::NextRange, O::Next if (2..6).contains(&p.t.get()) && self.kind(pc, p.b + 1) & TI != 0 => Way::NextList(p.t.get() - 2),
                O::Call if p.w.get() == 1 => self.method(pc, N::__init__ as u32, p.c).map_or(Way::Step, |x| Way::New(x.0, x.1)), O::Method if p.u.get() == TOBJ => self.method(pc, p.x as u32, p.c).map_or(Way::Step, |x| Way::Invoke(x.0.addr(), x.1)),
                O::FreeGet => Way::Outer(p.b), O::CellGet => Way::Outer(65535), O::FreeSet => Way::SetOuter(p.a), O::CellSet => Way::SetOuter(65535),
                O::Method if p.u.get() == 6 && p.x as u32 == N::sqrt as u32 && p.c == 1 && matches!(self.kind(pc, p.b + 1), TI | TF) => Way::Root(self.kind(pc, p.b + 1) == TI),
                O::Builtin => { let k = |i: u16| match self.kind(pc, p.b + i) { TI => Some(true), TF => Some(false), _ => None }; match (known(p.x as u32).unwrap(), p.c) { (N::len, 1) if p.u.get() == 9 || p.u.get() == 10 => Way::Len(p.u.get() == 9), (N::min | N::max, 2) => match (k(0), k(1)) { (Some(a), Some(b)) if a == b => Way::Best(a, p.x == N::min as u16), _ => Way::Step }, (N::abs, 1) => k(0).map_or(Way::Step, Way::Abs), (N::float, 1) => k(0).map_or(Way::Step, Way::Float), (N::int, 1) => k(0).map_or(Way::Step, Way::Int), _ => Way::Step } }
                O::Unpack if p.t.get() == 1 && p.b & CONST == 0 => Way::Unpack, O::NextAll if p.t.get() == 1 && self.kind(pc, p.b + 1) == TI => Way::NextTuple,
                O::Call if p.t.get() != 0 => match self.c.jit.at(pc) { Some(Target::Code(k)) if k.simple(p.c as usize) => Way::Call(k), _ => Way::Step },
                O::Sum if p.c == 1 && self.kind(pc, p.a) == TI => Way::None, O::Sum if p.c == 0 && self.kind(pc, p.a) == TI && self.kind(pc, p.b) == TI => Way::Sum(true), O::Sum if p.c == 0 && self.kind(pc, p.b) == TF => Way::Sum(false),
                _ => Way::Step,
            } };
            self.way[pc - self.lo] = w;
        }
    }
    /// A list taken out of another only to be looked into need not be counted, if nothing can let go of it before that.
    fn borrow(&mut self) {
        self.borrowed = vec![false; self.up.len()];
        for pc in self.live() {
            let p = &self.ops[pc]; if !matches!(self.way[pc - self.lo], Way::Item(ANY | 9) | Way::Get | Way::Attr(..)) || (p.a as usize) < self.c.vars { continue; }
            // What it comes out of has to stay: a temporary would be gone.
            if p.o != O::Get && p.b & LAST != 0 && !self.borrowed[self.root(self.st[pc - self.lo][(p.b & !LAST) as usize])] { continue; }
            let w = self.root(self.defs[pc - self.lo][0]); if self.bare(w as u32) { continue; }
            let mut q = pc + 1;
            while q < self.hi && !self.target[q - self.lo] && !self.st[q - self.lo].is_empty() {
                let o = &self.ops[q]; let Some((r, _)) = io(self.c, o) else { break };
                let way = self.way[q - self.lo];
                if r.contains(&(p.a | LAST)) { self.borrowed[w] = matches!((way, o.o), (Way::Item(_), _) | (Way::Attr(..), _)) && o.b == p.a | LAST && o.c != p.a | LAST || matches!(way, Way::SetItem(_)) && o.a == p.a | LAST || p.o == O::Get && o.b | LAST == p.a | LAST && matches!(way, Way::Call(k) if k.free.is_empty()); break; }
                let calm = match way { Way::Arith(..) | Way::Cmp(..) => o.o != O::Grow, Way::Move => o.o == O::Move && self.bare(self.defs[q - self.lo][0]), Way::Item(_) | Way::Get | Way::Attr(..) => true, _ => false };
                if !calm || (io(self.c, o).unwrap().1.iter().any(|d| (*d as usize) < self.c.vars && self.st[q - self.lo][*d as usize] != 0 && !self.bare(self.st[q - self.lo][*d as usize]))) { break; }
                q += 1;
            }
        }
    }
    // ---- 4. the processor's registers ----
    fn calls(&self, pc: usize) -> bool { match self.way[pc - self.lo] { Way::Step | Way::Call(_) | Way::Invoke(..) | Way::New(..) | Way::Letter => true, Way::Cond => { let x = self.ops[pc].a; x & CONST == 0 && !self.bare(self.st[pc - self.lo][(x & !LAST) as usize]) && self.ops[pc].t.get() != 1 } _ => false } }
    fn give(&mut self) {
        let n = self.up.len(); let mut span = vec![(usize::MAX, 0usize); n]; let mut across = vec![false; n]; let mut weight = vec![0u64; n]; let v = self.live();
        let loops: Vec<(usize, usize)> = v.iter().filter(|pc| matches!(self.ops[**pc].o, O::Jump | O::Unless | O::When) && self.ops[**pc].to() <= **pc).map(|pc| (self.ops[*pc].to(), *pc)).collect();
        for &pc in &v {
            let i = pc - self.lo; let calls = self.calls(pc); let s = &self.st[i]; let out = self.after(pc, s, false);
            for (k, w) in s.iter().enumerate() { if *w == 0 { continue; } let r = self.root(*w); let x = &mut span[r]; x.0 = x.0.min(pc * 2); x.1 = x.1.max(pc * 2); if calls && out[k] != 0 && self.root(out[k]) == r { across[r] = true; } }
            let deep = loops.iter().filter(|l| l.0 <= pc && pc <= l.1).count().min(6) as u32; let heavy = 8u64.pow(deep);
            if matches!(self.way[i], Way::Cold) { continue; }
            for d in &self.defs[i] { let r = self.root(*d); let x = &mut span[r]; x.0 = x.0.min(pc * 2 + 1); x.1 = x.1.max(pc * 2 + 1); weight[r] += heavy; }
            if let Some((r, _)) = io(self.c, &self.ops[pc]) { for x in r { if x & CONST == 0 { let w = self.st[i][(x & !LAST) as usize]; if w != 0 { let r = self.root(w); weight[r] += heavy; } } } }
        }
        self.loc = vec![Loc::F; n]; let mut taken: Vec<(Loc, usize, usize)> = vec![];
        let mut order: Vec<usize> = (1..n).filter(|w| self.up[*w] == *w as u32 && span[*w].0 != usize::MAX && self.bare(*w as u32)).collect(); order.sort_by_key(|w| core::cmp::Reverse(weight[*w]));
        for w in order {
            let (a, b) = span[w]; let free = |l: Loc| !taken.iter().any(|t| t.0 == l && t.1 <= b && a <= t.2);
            let l = if self.mask[w] == TF { if across[w] { None } else { (2..16).map(Loc::X).find(|l| free(*l)) } } else { let all = if across[w] { &KEPT[..] } else { &ANYREG[..] }; all.iter().map(|r| Loc::G(*r)).find(|l| free(*l)) };
            let l = l.unwrap_or_else(|| { let k = (0..).find(|k| free(Loc::S(*k))).unwrap(); self.spills = self.spills.max(k + 1); Loc::S(k) });
            taken.push((l, a, b)); self.loc[w] = l;
        }
    }
}
const INT_TAG: u8 = 3;
/// Registers that calls leave alone, and all we give out.
const KEPT: [u8; 5] = [RBX, 12, 13, 14, 15];
const ANYREG: [u8; 10] = [RSI, RDI, 8, 9, 10, RBX, 12, 13, 14, 15];
const SAVES: i32 = 28;

// ---- 5. the code ----
impl J<'_> {
    fn stat(&self, pc: usize) -> &St { &self.st[pc - self.lo] }
    fn val(&self, pc: usize, x: u16) -> usize { self.root(self.stat(pc)[(x & !LAST) as usize]) }
    fn slot(x: u16) -> i32 { (x & !LAST) as i32 * 16 }
    /// The exit to the interpreter before pc, with st. Also: registers whose values are in place already.
    fn exit(&mut self, pc: usize, st: &St, but: &[u16], bail: bool) -> usize {
        let (mut back, mut owe) = (vec![], vec![]);
        for (s, w) in st.iter().enumerate() { if *w == 0 || but.contains(&(s as u16)) { continue; } let r = self.root(*w); if self.bare(r as u32) { back.push((s as u16, self.loc[r], match self.mask[r] { TI => INT, TF => FLOAT, _ => BOOL })); } else if self.borrowed[r] { owe.push(s as u16); } }
        self.exits.push(Exit { pc, back, owe, bail }); self.exits.len() - 1
    }
    fn leave(&mut self, j: usize, id: usize) { self.outs.push((j, id)); }
    /// Gives up on this instruction before it did anything.
    fn bail(&mut self, pc: usize, c: u8) { let j = self.a.jcc(c); let id = self.before(pc); self.leave(j, id); }
    fn before(&mut self, pc: usize) -> usize { if let Some(e) = self.early.iter().find(|e| e.0 == pc) { return e.1; } let st = self.stat(pc).clone(); let id = self.exit(pc, &st, &[], true); self.early.push((pc, id)); id }
    fn guard(&mut self, pc: usize, x: u16, m: u32) { if self.mask[self.val(pc, x)] & !m != 0 { self.a.cmp8(RBP, Self::slot(x), tag_of(m)); self.bail(pc, NE); } }
    /// A whole number or boolean in some register.
    fn int(&mut self, pc: usize, x: u16, to: u8, m: u32) -> u8 {
        if x & CONST != 0 { let v = match self.c.k[(x & !CONST) as usize] { V::Int(i) => i, V::Bool(b) => b as i64, _ => 0 }; self.a.imm(to, v); return to; }
        match self.loc[self.val(pc, x)] { Loc::G(r) => r, Loc::S(k) => { self.a.rm(LOAD, to, RSP, k as i32 * 8); to } _ => { self.guard(pc, x, m); if m == TB { self.a.rm(ZERO8, to, RBP, Self::slot(x) + 1); } else { self.a.rm(LOAD, to, RBP, Self::slot(x) + 8); } to } }
    }
    fn float(&mut self, pc: usize, x: u16, whole: bool, to: u8) -> u8 {
        if whole { if x & CONST != 0 { return self.konstf(self.konst(x).unwrap() as f64, to); } let r = self.int(pc, x, RAX, TI); self.a.rr(FXOR, to, to); self.a.rr(FROM, to, r); return to; }
        if x & CONST != 0 { let V::Float(f) = self.c.k[(x & !CONST) as usize] else { return to }; return self.konstf(f, to); }
        match self.loc[self.val(pc, x)] { Loc::X(r) => r, Loc::S(k) => { self.a.rm(FLOAD, to, RSP, k as i32 * 8); to } _ => { self.guard(pc, x, TF); self.a.rm(FLOAD, to, RBP, Self::slot(x) + 8); to } }
    }
    fn konstf(&mut self, f: f64, to: u8) -> u8 { if f.to_bits() == 0 { self.a.rr(FXOR, to, to); } else { self.a.imm(RAX, f.to_bits() as i64); self.a.rr(TO_F, to, RAX); } to }

    // ---- counts ----
    /// The registers that a call in the middle of an instruction would lose.
    fn saved(&self, pc: usize) -> Vec<Loc> { let mut v = vec![]; for past in [false, true] { for w in self.stat(pc).iter().chain(self.after(pc, self.stat(pc), past && matches!(self.ops[pc].o, O::Next | O::NextAll)).iter()) { if *w != 0 { let l = self.loc[self.root(*w)]; if match l { Loc::G(r) => !KEPT.contains(&r), Loc::X(_) => true, _ => false } && !v.contains(&l) { v.push(l); } } } } v }
    fn save(&mut self, v: &[Loc], out: bool) { let base = self.spills as i32 * 8; for (i, l) in v.iter().chain(&[Loc::G(RAX), Loc::G(RDX), Loc::X(0)]).enumerate() { let d = base + i as i32 * 8; match l { Loc::G(r) => self.a.rm(if out { STORE } else { LOAD }, *r, RSP, d), Loc::X(r) => self.a.rm(if out { FSTORE } else { FLOAD }, *r, RSP, d), _ => {} } } }
    /// Lets go of what's in one of our registers, if there may be something. Loses rcx.
    fn drop(&mut self, pc: usize, s: u16, m: u32) {
        if m & HEAPS == 0 { return; } let d = Self::slot(s);
        self.a.cmp8(RBP, d, HEAP); let skip = self.a.jcc(BELOW);
        self.a.rm(LOAD, RCX, RBP, d + 8); self.a.mem32(7, RCX, 0, 1); let last = self.a.jcc(E); self.a.mem32(5, RCX, 0, 1); self.a.mov8(RBP, d, 0); self.a.here(skip); let back = self.a.at();
        let v = self.saved(pc);
        self.stubs.push(Box::new(move |j| { j.a.here(last); j.save(&v, true); j.a.rm(LEA, RDI, RBP, d); j.a.go(do_drop as *const ()); j.save(&v, false); let k = j.a.jmp(); j.a.aim(k, back); }));
    }
    /// Makes room in register s for a new value.
    fn old(&mut self, pc: usize, s: u16) {
        let w = self.stat(pc)[s as usize]; if w == 0 { return; } let r = self.root(w); if self.bare(r as u32) { return; }
        // What an operand left is gone already.
        if io(self.c, &self.ops[pc]).is_some_and(|x| x.0.contains(&(s | LAST))) { return; }
        self.drop(pc, s, self.mask[r]);
    }
    fn finish(&mut self, pc: usize, x: u16) { if x & (CONST | LAST) != LAST { return; } let r = self.val(pc, x); if self.bare(r as u32) || self.borrowed[r] { if self.borrowed[r] { self.a.mov8(RBP, Self::slot(x), 0); } return; } self.drop(pc, x & !LAST, self.mask[r]); }
    // ---- results ----
    fn made(&self, pc: usize, k: usize) -> usize { self.root(self.defs[pc - self.lo][k]) }
    fn put_int(&mut self, pc: usize, k: usize, s: u16, r: u8) { let w = self.made(pc, k); self.old(pc, s); match self.loc[w] { Loc::G(d) => self.a.mov(d, r), Loc::S(n) => self.a.rm(STORE, r, RSP, n as i32 * 8), _ => { self.a.mov64(RBP, Self::slot(s), 3); self.a.rm(STORE, r, RBP, Self::slot(s) + 8); } } }
    fn put_bool(&mut self, pc: usize, k: usize, s: u16, r: u8) { let w = self.made(pc, k); self.old(pc, s); match self.loc[w] { Loc::G(d) => self.a.mov(d, r), Loc::S(n) => self.a.rm(STORE, r, RSP, n as i32 * 8), _ => { self.a.mov(RCX, r); self.a.shift(4, RCX, Some(8)); self.a.ri(1, RCX, 2); self.a.rm(STORE, RCX, RBP, Self::slot(s)); } } }
    fn put_float(&mut self, pc: usize, k: usize, s: u16, r: u8) { let w = self.made(pc, k); self.old(pc, s); match self.loc[w] { Loc::X(d) => self.a.fmov(d, r), Loc::S(n) => self.a.rm(FSTORE, r, RSP, n as i32 * 8), _ => { self.a.mov64(RBP, Self::slot(s), 4); self.a.rm(FSTORE, r, RBP, Self::slot(s) + 8); } } }
    /// From memory, where a value of a known kind is, or any (m is ALL): that one is counted, unless it's borrowed.
    fn put_from(&mut self, pc: usize, k: usize, s: u16, base: u8, d: i32, m: u32) {
        match m {
            TI => { self.a.rm(LOAD, RAX, base, d + 8); self.put_int(pc, k, s, RAX); } TF => { self.a.rm(FLOAD, 0, base, d + 8); self.put_float(pc, k, s, 0); } TB => { self.a.rm(ZERO8, RAX, base, d + 1); self.put_bool(pc, k, s, RAX); }
            _ => {
                self.a.rm(LOAD, RAX, base, d); self.a.rm(LOAD, RDX, base, d + 8);
                if !self.borrowed[self.made(pc, k)] { self.keep(); }
                self.put_two(pc, s);
            }
        }
    }
    fn put_two(&mut self, pc: usize, s: u16) { self.old(pc, s); self.a.rm(STORE, RAX, RBP, Self::slot(s)); self.a.rm(STORE, RDX, RBP, Self::slot(s) + 8); }
    /// A value of ours into the place it has in our registers, with its tag.
    fn home(&mut self, w: usize, s: u16) {
        let d = Self::slot(s); let t = tag_of(self.mask[w]) as i32;
        match self.loc[w] {
            Loc::F => {}
            l => { if self.mask[w] == TB { match l { Loc::G(r) => self.a.mov(RAX, r), Loc::S(k) => self.a.rm(LOAD, RAX, RSP, k as i32 * 8), _ => {} } self.a.shift(4, RAX, Some(8)); self.a.ri(1, RAX, 2); self.a.rm(STORE, RAX, RBP, d); return; }
                self.a.mov64(RBP, d, t); match l { Loc::G(r) => self.a.rm(STORE, r, RBP, d + 8), Loc::X(r) => self.a.rm(FSTORE, r, RBP, d + 8), Loc::S(k) => { self.a.rm(LOAD, RAX, RSP, k as i32 * 8); self.a.rm(STORE, RAX, RBP, d + 8); } Loc::F => {} } }
        }
    }
    fn homes(&mut self, pc: usize) { if let Some((r, _)) = io(self.c, &self.ops[pc]) { for x in r { if x & CONST == 0 && self.stat(pc)[(x & !LAST) as usize] != 0 { let w = self.val(pc, x); self.home(w, x & !LAST); } } } }
    /// Takes results that an instruction left in our registers.
    fn fetch(&mut self, pc: usize) {
        let Some((_, d)) = io(self.c, &self.ops[pc]) else { return }; let m = self.makes(pc); let mut out = None;
        for (k, s) in d.iter().enumerate() {
            if !m[k].1 { self.a.cmp8(RBP, Self::slot(*s), tag_of(m[k].0)); let j = self.a.jcc(NE); let id = *out.get_or_insert_with(|| { let st = self.after(pc, self.stat(pc), false); self.exit(pc + 1, &st, &d, true) }); self.leave(j, id); }
        }
        for (k, s) in d.iter().enumerate() { let w = self.made(pc, k); match (self.loc[w], self.mask[w]) { (Loc::F, _) => {} (l, TB) => { self.a.rm(ZERO8, RAX, RBP, Self::slot(*s) + 1); match l { Loc::G(r) => self.a.mov(r, RAX), Loc::S(n) => self.a.rm(STORE, RAX, RSP, n as i32 * 8), _ => {} } } (Loc::G(r), _) => self.a.rm(LOAD, r, RBP, Self::slot(*s) + 8), (Loc::X(r), _) => self.a.rm(FLOAD, r, RBP, Self::slot(*s) + 8), (Loc::S(n), _) => { self.a.rm(LOAD, RAX, RBP, Self::slot(*s) + 8); self.a.rm(STORE, RAX, RSP, n as i32 * 8); } } }
    }
    fn args(&mut self, pc: usize) { self.a.imm(RDI, self.c as *const Code as i64); let at = self.place(pc); self.a.imm(RSI, at); self.a.mov(RDX, RBP); }
    fn place(&self, pc: usize) -> i64 { &self.c.ops[pc] as *const Op as i64 }
    /// To another instruction, inside or out.
    fn to(&mut self, pc: usize, j: usize, to: usize, past: bool) { if self.inside(to) { self.jumps.push((j, to)); } else { let st = self.after(pc, self.stat(pc), past); let id = self.exit(to, &st, &[], false); self.leave(j, id); } }
    fn branch(&mut self, pc: usize, c: u8, to: usize) { let j = self.a.jcc(c); self.to(pc, j, to, false); }

    fn write(&mut self, first: &St) {
        self.frame = (self.spills as i32 + SAVES) * 8; self.kept = KEPT.iter().copied().filter(|r| self.loc.contains(&Loc::G(*r))).collect(); if (self.frame as usize + 16 + self.kept.len() * 8) % 16 != 0 { self.frame += 8; }
        self.a.push(RBP); for r in self.kept.clone() { self.a.push(r); } self.a.ri(5, RSP, self.frame); self.a.mov(RBP, RDI);
        if self.func {
            for s in &self.c.unset { self.a.mov8(RBP, *s as i32 * 16, 0); }
            self.a.imm(RAX, g().deep.as_ptr() as i64); self.a.rm(LOAD32, RCX, RAX, 0); self.a.rx(STORE, RSI, RAX, RCX, 3); let n = self.a.b.len(); self.a.b[n - 1] = calls_from_deep(); self.a.mem32(0, RAX, 0, 1); self.a.b.extend([0x81, 0x38]); self.a.b.extend((vm::DEEP as u32).to_le_bytes()); let j = self.a.jcc(ABOVE);
            self.stubs.push(Box::new(move |t| { t.a.here(j); t.a.rm(LEA, RDI, RBP, t.c.regs as i32 * 16); t.a.go(too_deep as *const ()); t.errors.push(t.a.jmp()); }));
            // Nothing is in the processor's registers yet.
            let empty = vec![0; first.len()]; let id = self.exit(0, &empty, &[], true);
            for (s, w) in first.iter().enumerate().take(self.c.params.len()) { if *w != 0 && self.mask[self.root(*w)] != ALL { let m = self.mask[self.root(*w)]; if m.count_ones() == 1 { self.a.cmp8(RBP, s as i32 * 16, tag_of(m)); let j = self.a.jcc(NE); self.leave(j, id); } } }
        }
        for (s, w) in first.iter().enumerate() { if *w == 0 { continue; } let r = self.root(*w); let d = s as i32 * 16; match (self.loc[r], self.mask[r]) { (Loc::F, _) => {} (Loc::G(x), TB) => self.a.rm(ZERO8, x, RBP, d + 1), (Loc::G(x), _) => self.a.rm(LOAD, x, RBP, d + 8), (Loc::X(x), _) => self.a.rm(FLOAD, x, RBP, d + 8), (Loc::S(k), m) => { if m == TB { self.a.rm(ZERO8, RAX, RBP, d + 1); } else { self.a.rm(LOAD, RAX, RBP, d + 8); } self.a.rm(STORE, RAX, RSP, k as i32 * 8); } } }
        let mut skip = false; let mut before: Option<usize> = None;
        for pc in self.live() {
            // The one before may go on somewhere that isn't next.
            if let Some(b) = before { if b + 1 != pc && self.next(b).iter().any(|n| n.0 == b + 1) { let j = self.a.jmp(); self.to(b, j, b + 1, false); } }
            before = Some(pc);
            self.label[pc - self.lo] = self.a.at(); if skip { skip = false; continue; } skip = self.one(pc);
        }
        if let Some(b) = before { if self.next(b).iter().any(|n| n.0 == b + 1) { let j = self.a.jmp(); self.to(b, j, b + 1, false); } }
        while let Some(s) = self.stubs.pop() { s(self); }
        // Helpers and nested functions return normally on exceptions. Only
        // the interpreter restores the guard's depth and clears its registers.
        if !self.errors.is_empty() {
            for j in core::mem::take(&mut self.errors) { self.a.here(j); }
            self.a.imm(RAX, if self.func { 0 } else { -1 });
            self.end();
        }
        // Each exit says its number; then they all do the same.
        let outs = core::mem::take(&mut self.outs); let mut ends = vec![];
        for id in 0..self.exits.len() { let mut any = false; for (j, i) in &outs { if *i == id { self.a.here(*j); any = true; } } if any { self.a.imm(RAX, id as i64); ends.push(self.a.jmp()); } }
        for j in ends { self.a.here(j); }
        self.a.imm(RCX, g().saved.as_ptr() as i64); for r in ANYREG { self.a.rm(STORE, r, RCX, r as i32 * 8); } for r in 2..16u8 { self.a.rm(FSTORE, r, RCX, 128 + r as i32 * 8); }
        self.a.imm(RDI, self.unit as i64); self.a.mov(RSI, RAX); self.a.mov(RDX, RBP); self.a.mov(RCX, RSP); self.a.go(stop as *const ()); self.end();
        for (j, to) in core::mem::take(&mut self.jumps) { let l = self.label[to - self.lo]; self.a.aim(j, l); }
    }
    fn end(&mut self) { self.a.ri(0, RSP, self.frame); for r in self.kept.clone().into_iter().rev() { self.a.pop(r); } self.a.pop(RBP); self.a.ret(); }

    /// One instruction. True if it did the next one as well.
    fn one(&mut self, pc: usize) -> bool {
        let p = &self.ops[pc]; let way = self.way[pc - self.lo];
        match way {
            Way::None => if p.o == O::Sum { let r = self.int(pc, p.a, RAX, TI); self.put_int(pc, 0, p.a, r); },
            Way::Cold => { let st = self.stat(pc).clone(); let id = self.exit(pc, &st, &[], !matches!(p.o, O::Yield | O::Return)); let j = self.a.jmp(); self.leave(j, id); }
            Way::Jump => { if p.to() != pc + 1 { let j = self.a.jmp(); self.to(pc, j, p.to(), false); } }
            Way::Arith(i, k) => {
                let (o, a, b, d) = match p.o { O::Grow => (ar(binary_op(p.w.get())), p.a, p.b, p.a), O::Neg => (O::Neg, p.b, p.b, p.a), _ => (p.o, p.b, p.c, p.a) };
                if i && k { self.whole(pc, o, a, b, d); } else if o == O::Neg { let x = self.float(pc, a, false, 0); self.a.fmov(0, x); self.a.imm(RAX, i64::MIN); self.a.rr(TO_F, 1, RAX); self.a.rr(FXOR, 0, 1); self.put_float(pc, 0, d, 0); } else { self.fraction(pc, o, a, b, d, i, k); }
            }
            Way::Cmp(..) | Way::IsNone | Way::SameText => return self.compare(pc, way),
            Way::Move => match p.o {
                O::Check => { let r = self.val(pc, p.a); if self.mask[r] & 1 != 0 && !self.bare(r as u32) { self.a.cmp8(RBP, Self::slot(p.a), 0); self.bail(pc, E); } }
                O::Unset => { self.old(pc, p.a); self.a.mov8(RBP, Self::slot(p.a), 0); }
                _ => self.shift(pc, p.b, p.a),
            },
            Way::Get => { let at = g().globals()[p.b as usize].raw() as i64; let (m, sure) = self.makes(pc)[0]; self.a.imm(RCX, at); if sure { self.a.cmp8(RCX, 0, 0); self.bail(pc, E); } else { self.a.cmp8(RCX, 0, tag_of(m)); self.bail(pc, NE); } self.a.mov(R11, RCX); self.put_from(pc, 0, p.a, R11, 0, m); }
            Way::Item(k) => {
                let (m, sure) = self.makes(pc)[0]; self.find(pc, p.b, p.c, k);
                match k { INT => { self.a.rx(LOAD, RAX, RCX, RAX, 3); self.finish(pc, p.b); self.put_int(pc, 0, p.a, RAX); } FLOAT => { self.a.rx(FLOAD, 0, RCX, RAX, 3); self.finish(pc, p.b); self.put_float(pc, 0, p.a, 0); } BOOL => { self.a.rx(ZERO8, RAX, RCX, RAX, 0); self.finish(pc, p.b); self.put_bool(pc, 0, p.a, RAX); }
                    _ => { self.a.shift(4, RAX, Some(4)); self.a.rr(ADD, RCX, RAX); if !sure { self.a.cmp8(RCX, 0, tag_of(m)); self.bail(pc, NE); } self.load(RCX, m); self.count(pc, m); self.finish(pc, p.b); self.stow(pc, p.a, m); } }
            }
            Way::SetItem(k) => {
                let (v, f) = if k == FLOAT { (0, self.float(pc, p.c, false, 1)) } else { (self.int(pc, p.c, RDX, if k == INT { TI } else { TB }), 0) };
                self.a.mov(R11, v); self.find(pc, p.a, p.b, k);
                match k { FLOAT => self.a.rx(FSTORE, f, RCX, RAX, 3), INT => self.a.rx(STORE, R11, RCX, RAX, 3), _ => self.a.rx(STORE8, R11, RCX, RAX, 0) } self.finish(pc, p.a);
            }
            Way::Push(k) => {
                self.guard(pc, p.a, TLIST);
                let (v, f) = match k { FLOAT => (0, self.float(pc, p.b, false, 1)), ANY => (0, 0), _ => (self.int(pc, p.b, RDX, if k == INT { TI } else { TB }), 0) }; self.a.mov(R11, v);
                self.a.rm(LOAD, RCX, RBP, Self::slot(p.a) + 8); self.a.cmp8(RCX, Shared::offset(), k); let a = self.a.jcc(NE); self.a.rm(LOAD32, RAX, RCX, Shared::offset() + List::LEN); self.a.rm(CMP32, RAX, RCX, Shared::offset() + List::END); let b = self.a.jcc(AE);
                self.a.rm(LOAD, RDX, RCX, Shared::offset() + List::PTR); self.a.mem32(0, RCX, Shared::offset() + List::LEN, 1);
                match k { FLOAT => self.a.rx(FSTORE, f, RDX, RAX, 3), INT => self.a.rx(STORE, R11, RDX, RAX, 3), BOOL => self.a.rx(STORE8, R11, RDX, RAX, 0), _ => { self.a.shift(4, RAX, Some(4)); self.a.rr(ADD, RDX, RAX); self.a.rm(LOAD, RAX, RBP, Self::slot(p.b)); self.a.rm(STORE, RAX, RDX, 0); self.a.rm(LOAD, RAX, RBP, Self::slot(p.b) + 8); self.a.rm(STORE, RAX, RDX, 8); self.a.mov8(RBP, Self::slot(p.b), 0); } }
                self.finish(pc, p.a); self.slowly(pc, vec![a, b]);
            }
            Way::Attr(k, i) => { let (m, sure) = self.makes(pc)[0]; let d = self.object(pc, p.b, k, i); if !sure { self.a.cmp8(RCX, d, tag_of(m)); self.bail(pc, NE); } else { self.a.cmp8(RCX, d, 0); self.bail(pc, E); } self.a.ri(0, RCX, d); self.load(RCX, m); self.count(pc, m); self.finish(pc, p.b); self.stow(pc, p.a, m); }
            Way::SetAttr(k, i) => {
                let d = self.object(pc, p.a, k, i);
                self.a.cmp8(RCX, d, HEAP); let j = self.a.jcc(AE);
                if p.b & CONST != 0 { let v = &self.c.k[(p.b & !CONST) as usize] as *const V as i64; self.a.imm(RDX, v); self.a.rm(LOAD, RAX, RDX, 0); self.a.rm(LOAD, RDX, RDX, 8); self.count(pc, ALL); self.a.rm(STORE, RAX, RCX, d); self.a.rm(STORE, RDX, RCX, d + 8); }
                else { let w = self.val(pc, p.b); if self.bare(w as u32) && self.mask[w] != TB { self.a.mov64(RCX, d, tag_of(self.mask[w]) as i32); if self.mask[w] == TF { let f = self.float(pc, p.b, false, 0); self.a.rm(FSTORE, f, RCX, d + 8); } else { let r = self.int(pc, p.b, RAX, TI); self.a.rm(STORE, r, RCX, d + 8); } } else { self.home(w, p.b & !LAST); self.a.rm(LOAD, RAX, RBP, Self::slot(p.b)); self.a.rm(LOAD, RDX, RBP, Self::slot(p.b) + 8); if p.b & LAST == 0 { self.count(pc, ALL); } else { self.a.mov8(RBP, Self::slot(p.b), 0); } self.a.rm(STORE, RAX, RCX, d); self.a.rm(STORE, RDX, RCX, d + 8); } }
                self.finish(pc, p.a); self.slowly(pc, vec![j]);
            }
            Way::Range => {
                let (a, b) = if p.c == 1 { (None, p.b) } else { (Some(p.b), p.b + 1) };
                let b = self.int(pc, b | LAST, RDX, TI); self.a.mov(R11, b); if let Some(a) = a { let a = self.int(pc, a | LAST, RDX, TI); self.a.mov(RDX, a); self.a.rr(SUB, R11, RDX); self.bail(pc, OF); } else { self.a.imm(RDX, 0); }
                self.a.imm(RAX, 0); self.a.rr(CMP, R11, RAX); let j = self.a.jcc(G); self.a.mov(R11, RAX); self.a.here(j);
                self.put_int(pc, 1, p.a + 1, RDX); self.put_int(pc, 2, p.a + 2, R11); self.a.imm(RAX, 1); self.put_int(pc, 0, p.a, RAX);
            }
            Way::NextRange => {
                let l = self.int(pc, p.b + 2, RAX, TI); self.a.rr(TEST, l, l); let j = self.a.jcc(E); self.to(pc, j, pc + p.c as usize, true);
                self.a.mov(RAX, l); self.a.ri(5, RAX, 1); self.put_int(pc, 2, p.b + 2, RAX);
                let c = self.int(pc, p.b + 1, RAX, TI); self.a.mov(RDX, c); let s = self.int(pc, p.b, RAX, TI); self.a.mov(R11, s); self.a.rr(ADD, R11, RDX); self.put_int(pc, 1, p.b + 1, R11); self.put_int(pc, 0, p.a, RDX);
            }
            Way::NextList(k) => {
                let (m, sure) = self.makes(pc)[0]; self.guard(pc, p.b, TLIST); let i = self.int(pc, p.b + 1, RAX, TI); self.a.mov(R11, i);
                self.a.rm(LOAD, RCX, RBP, Self::slot(p.b) + 8); self.a.rm(LOAD32, RDX, RCX, Shared::offset() + List::LEN); self.a.rr(CMP, R11, RDX); let end = self.a.jcc(AE);
                if k != 4 { self.a.cmp8(RCX, Shared::offset(), k); self.bail(pc, NE); } self.a.rm(LOAD, RCX, RCX, Shared::offset() + List::PTR);
                match k { INT => self.a.rx(LOAD, RAX, RCX, R11, 3), FLOAT => self.a.rx(FLOAD, 0, RCX, R11, 3), BOOL => self.a.rx(ZERO8, RAX, RCX, R11, 0), _ => { self.a.mov(RAX, R11); self.a.shift(4, RAX, Some(4)); self.a.rr(ADD, RCX, RAX); if !sure { self.a.cmp8(RCX, 0, tag_of(m)); self.bail(pc, NE); } self.load(RCX, m); self.count(pc, m); } }
                self.a.ri(0, R11, 1); self.put_int(pc, 1, p.b + 1, R11); self.stow(pc, p.a, m);
                // At the end the list is let go of.
                let to = pc + p.c as usize; let go = self.a.jmp(); self.a.here(end); let w = self.val(pc, p.b); self.drop(pc, p.b, self.mask[w]); let j = self.a.jmp(); self.to(pc, j, to, true); self.a.here(go);
            }
            Way::Cond => {
                let on = p.o == O::When; let to = p.to();
                if p.a & CONST != 0 { if vm::truth(&self.c.k[(p.a & !CONST) as usize]) == on { let j = self.a.jmp(); self.to(pc, j, to, false); } return false; }
                let w = self.val(pc, p.a);
                match self.mask[w] {
                    TF if self.bare(w as u32) => { let f = self.float(pc, p.a, false, 0); self.a.rr(FXOR, 1, 1); self.a.rr(FCMP, f, 1); if on { self.branch(pc, NE, to); self.branch(pc, PAR, to); } else { let j = self.a.jcc(PAR); self.branch(pc, E, to); self.a.here(j); } }
                    m if self.bare(w as u32) || p.t.get() == 1 && m & TB != 0 => { let r = self.int(pc, p.a, RAX, if self.bare(w as u32) { m } else { TB }); self.a.rr(TEST, r, r); self.branch(pc, if on { NE } else { E }, to); }
                    _ => { self.a.rm(LEA, RDI, RBP, Self::slot(p.a)); self.a.go(do_truth as *const ()); if p.a & LAST != 0 { self.finish(pc, p.a); } self.a.rr(TEST, RAX, RAX); self.branch(pc, if on { NE } else { E }, to); }
                }
            }
            Way::Return => {
                let mut own = u16::MAX;
                if p.b & CONST != 0 { let v = &self.c.k[(p.b & !CONST) as usize]; self.a.imm(RDX, v as *const V as i64); self.a.rm(LOAD, RAX, RDX, 0); self.a.rm(LOAD, RDX, RDX, 8); if v.tag() >= HEAP { self.retain(); } }
                else { let w = self.val(pc, p.b); own = p.b & !LAST; match self.mask[w] { _ if !self.bare(w as u32) => { self.a.rm(LOAD, RAX, RBP, Self::slot(p.b)); self.a.rm(LOAD, RDX, RBP, Self::slot(p.b) + 8); self.a.mov8(RBP, Self::slot(p.b), 0); } TF => { let f = self.float(pc, p.b, false, 0); self.a.rr(FROM_F, f, RDX); self.a.imm(RAX, 4); } TI => { let r = self.int(pc, p.b, RDX, TI); self.a.mov(RDX, r); self.a.imm(RAX, 3); } _ => { let r = self.int(pc, p.b, RAX, TB); self.a.mov(RAX, r); self.a.shift(4, RAX, Some(8)); self.a.ri(1, RAX, 2); } } }
                let st = self.stat(pc).clone(); for (s, w) in st.iter().enumerate() { if *w != 0 && s as u16 != own { let r = self.root(*w); if !self.bare(r as u32) { self.drop(pc, s as u16, self.mask[r]); } } }
                { self.a.imm(RCX, g().deep.as_ptr() as i64); self.a.mem32(5, RCX, 0, 1); self.end(); }
            }
            Way::Call(k) => {
                let f = Self::slot(p.b); self.guard(pc, p.b | LAST, TFUN); self.a.rm(LOAD, RAX, RBP, f + 8); self.a.rm(LOAD, RAX, RAX, (BODY + offset_of!(Fun, code)) as i32); self.a.imm(RCX, k as *const Code as i64); self.a.rr(CMP, RAX, RCX); self.bail(pc, NE);
                self.homes(pc); if self.borrowed[self.val(pc, p.b)] { self.a.mov8(RBP, f, 0); } self.enter(pc, k, p.b + 1); if !self.borrowed[self.val(pc, p.b)] { self.drop(pc, p.b, TFUN); } self.result(pc);
            }
            Way::Invoke(k, c) => { self.guard(pc, p.b | LAST, 1 << TOBJ); self.a.rm(LOAD, RCX, RBP, Self::slot(p.b) + 8); self.a.imm(RAX, k as i64); self.a.rm(CMP, RAX, RCX, (BODY + offset_of!(Body, class)) as i32); self.bail(pc, NE); self.homes(pc); self.enter(pc, c, p.b); self.result(pc); }
            Way::New(k, c) => {
                let (at, top) = (self.place(pc), self.c.regs as i32 * 16);
                let f = Self::slot(p.b); self.guard(pc, p.b | LAST, 1 << 25); self.a.imm(RAX, k.addr() as i64); self.a.rm(CMP, RAX, RBP, f + 8); self.bail(pc, NE);
                // The arguments make room for the object.
                for i in (1..=p.c).rev() { let s = p.b + i; let w = self.val(pc, s); if self.bare(w as u32) { self.home(w, s + 1); } else { for d in [0, 8] { self.a.rm(LOAD, RAX, RBP, Self::slot(s) + d); self.a.rm(STORE, RAX, RBP, Self::slot(s) + 16 + d); } } }
                self.drop(pc, p.b, 1 << 25); self.a.imm(RDI, k as *const Rc<Class> as i64); self.a.go(do_new as *const ()); for d in [0, 16] { self.a.mov64(RBP, f + d, TOBJ as i32); self.a.rm(STORE, RAX, RBP, f + d + 8); }
                self.enter(pc, c, p.b + 1); self.a.b.extend([0x3C, 1]); let j = self.a.jcc(NE); self.stubs.push(Box::new(move |t| { t.a.here(j); t.a.imm(RDI, at); t.a.rm(LEA, RSI, RBP, top); t.a.go(no_result as *const ()); }));
                self.a.rm(LOAD, RAX, RBP, f); self.a.rm(LOAD, RDX, RBP, f + 8); self.a.mov8(RBP, f, 0); self.put_two(pc, p.a);
            }
            Way::Len(list) => { let x = p.b | LAST; self.guard(pc, x, if list { TLIST } else { TTUPLE }); self.a.rm(LOAD, RCX, RBP, Self::slot(x) + 8); self.a.rm(LOAD32, RAX, RCX, if list { Shared::offset() + List::LEN } else { 4 }); self.finish(pc, x); self.put_int(pc, 0, p.a, RAX); }
            Way::Best(true, least) => { let a = self.int(pc, p.b, RAX, TI); self.a.mov(RAX, a); let b = self.int(pc, p.b + 1, RCX, TI); self.a.rr(CMP, b, RAX); let j = self.a.jcc(if least { GE } else { LE }); self.a.mov(RAX, b); self.a.here(j); self.put_int(pc, 0, p.a, RAX); }
            Way::Best(false, least) => { let a = self.float(pc, p.b, false, 0); self.a.fmov(0, a); let b = self.float(pc, p.b + 1, false, 1); if least { self.a.rr(FCMP, 0, b); } else { self.a.rr(FCMP, b, 0); } let j = self.a.jcc(BE); self.a.fmov(0, b); self.a.here(j); self.put_float(pc, 0, p.a, 0); }
            Way::Abs(true) => { let a = self.int(pc, p.b, RAX, TI); self.a.mov(RAX, a); self.a.rr(TEST, RAX, RAX); let j = self.a.jcc(GE); self.a.neg(RAX); self.bail(pc, OF); self.a.here(j); self.put_int(pc, 0, p.a, RAX); }
            Way::Abs(false) => { let a = self.float(pc, p.b, false, 0); self.a.rr(FROM_F, a, RAX); self.a.shift(4, RAX, Some(1)); self.a.shift(5, RAX, Some(1)); self.a.rr(TO_F, 0, RAX); self.put_float(pc, 0, p.a, 0); }
            Way::Float(i) => { let a = self.float(pc, p.b, i, 0); self.put_float(pc, 0, p.a, a); }
            Way::Int(true) => { let a = self.int(pc, p.b, RAX, TI); self.put_int(pc, 0, p.a, a); }
            // Too big or not a number: the lowest there is, whose opposite is too much.
            Way::Int(false) => { let a = self.float(pc, p.b, false, 0); self.a.rr(TRUNC, RAX, a); self.a.mov(RDX, RAX); self.a.neg(RDX); self.bail(pc, OF); self.put_int(pc, 0, p.a, RAX); }
            Way::Root(i) => { self.a.cmp8(RBP, Self::slot(p.b), 6); self.bail(pc, NE); self.a.cmp8(RBP, Self::slot(p.b) + 1, Mo::Math as u8); self.bail(pc, NE); let a = self.float(pc, p.b + 1, i, 0); self.a.fmov(0, a); self.a.rr(FXOR, 1, 1); self.a.rr(FCMP, 0, 1); self.bail(pc, BELOW); self.a.rr(SQRT, 0, 0); self.put_float(pc, 0, p.a, 0); }
            Way::Letter => { let i = self.int(pc, p.c, RSI, TI); self.a.mov(RSI, i); if p.b & CONST != 0 { self.a.imm(RDI, &self.c.k[(p.b & !CONST) as usize] as *const V as i64); } else { self.a.rm(LEA, RDI, RBP, Self::slot(p.b)); } let at = self.place(pc); self.a.imm(RDX, at); if self.c.gen && self.c.leaf { self.a.imm(RCX, 0); } else { self.a.rm(LEA, RCX, RBP, self.c.regs as i32 * 16); } self.a.go(do_letter as *const ()); self.check_error(0); self.finish(pc, p.b); self.put_two(pc, p.a); }
            Way::Outer(i) => { let (m, sure) = self.makes(pc)[0]; self.outer(i, p.b); if sure { self.a.cmp8(RCX, 0, 0); self.bail(pc, E); } else { self.a.cmp8(RCX, 0, tag_of(m)); self.bail(pc, NE); } self.a.mov(R11, RCX); self.put_from(pc, 0, p.a, R11, 0, m); }
            Way::SetOuter(i) => {
                self.outer(i, p.a); self.a.cmp8(RCX, 0, HEAP); let j = self.a.jcc(AE); self.a.mov(R11, RCX);
                if p.b & CONST != 0 { let v = &self.c.k[(p.b & !CONST) as usize] as *const V as i64; self.a.imm(RDX, v); self.a.rm(LOAD, RAX, RDX, 0); self.a.rm(LOAD, RDX, RDX, 8); self.keep(); } else { let w = self.val(pc, p.b); self.home(w, p.b & !LAST); self.a.rm(LOAD, RAX, RBP, Self::slot(p.b)); self.a.rm(LOAD, RDX, RBP, Self::slot(p.b) + 8); if p.b & LAST == 0 { self.keep(); } else { self.a.mov8(RBP, Self::slot(p.b), 0); } }
                self.a.rm(STORE, RAX, R11, 0); self.a.rm(STORE, RDX, R11, 8); self.slowly(pc, vec![j]);
            }
            Way::Unpack => { self.guard(pc, p.b, TTUPLE); self.a.rm(LOAD, R11, RBP, Self::slot(p.b) + 8); self.spread(pc, 0, p.a, p.c); self.finish(pc, p.b); }
            Way::NextTuple => {
                self.guard(pc, p.b, TLIST); let i = self.int(pc, p.b + 1, RAX, TI); self.a.mov(RAX, i); self.a.rm(LOAD, RCX, RBP, Self::slot(p.b) + 8); self.a.rm(LOAD32, RDX, RCX, Shared::offset() + List::LEN); self.a.rr(CMP, RAX, RDX); let end = self.a.jcc(AE);
                self.a.cmp8(RCX, Shared::offset(), ANY); self.bail(pc, NE); self.a.rm(LOAD, RCX, RCX, Shared::offset() + List::PTR); self.a.shift(4, RAX, Some(4)); self.a.rr(ADD, RCX, RAX); self.a.cmp8(RCX, 0, 10); self.bail(pc, NE); self.a.rm(LOAD, R11, RCX, 8);
                self.spread(pc, 2, p.a, p.x); let i = self.int(pc, p.b + 1, RAX, TI); self.a.mov(RAX, i); self.a.ri(0, RAX, 1); self.put_int(pc, 0, p.b + 1, RAX);
                let to = pc + p.c as usize; let go = self.a.jmp(); self.a.here(end); let w = self.val(pc, p.b); self.drop(pc, p.b, self.mask[w]); let j = self.a.jmp(); self.to(pc, j, to, true); self.a.here(go);
            }
            Way::Sum(true) => { let a = self.int(pc, p.a, RAX, TI); self.a.mov(RAX, a); let b = self.int(pc, p.b, RDX, TI); self.a.rr(ADD, RAX, b); self.bail(pc, OF); self.put_int(pc, 0, p.a, RAX); }
            Way::Sum(false) => {
                // Once it's a fraction: Neumaier's sum.
                let (s, c) = (Self::slot(p.a), Self::slot(p.a + 1)); self.a.cmp8(RBP, s, 4); let a = self.a.jcc(NE); self.a.cmp8(RBP, c, 4); let b = self.a.jcc(NE); let v = self.float(pc, p.b, false, 1); self.a.fmov(1, v);
                self.a.rm(FLOAD, 0, RBP, s + 8); self.a.rm(FSTORE, 0, RSP, self.spills as i32 * 8 + 200); self.a.rr(FADD, 0, 1); self.a.rm(FSTORE, 0, RBP, s + 8);
                // |s| and |x| as whole numbers compare like fractions.
                self.a.rm(LOAD, RAX, RSP, self.spills as i32 * 8 + 200); self.a.rr(FROM_F, 1, RDX); self.a.rr(ADD, RAX, RAX); self.a.rr(ADD, RDX, RDX); self.a.rr(CMP, RAX, RDX); let less = self.a.jcc(BELOW);
                self.a.rm(FLOAD, 0, RSP, self.spills as i32 * 8 + 200); self.a.rm(FSUB, 0, RBP, s + 8); self.a.rr(FADD, 0, 1); let j = self.a.jmp(); self.a.here(less); self.a.fmov(0, 1); self.a.rm(FSUB, 0, RBP, s + 8); self.a.rm(FADD, 0, RSP, self.spills as i32 * 8 + 200); self.a.here(j);
                self.a.rm(FADD, 0, RBP, c + 8); self.a.rm(FSTORE, 0, RBP, c + 8); self.slowly(pc, vec![a, b]);
            }
            Way::Step => {
                self.homes(pc); self.args(pc);
                if matches!(p.o, O::Next | O::NextAll) { self.a.go(do_next as *const ()); self.check_error(2); self.a.rr(TEST, RAX, RAX); let j = self.a.jcc(E); self.to(pc, j, pc + p.c as usize, true); } else { self.a.go(do_step as *const ()); self.check_error(1); }
                self.fetch(pc);
            }
        }
        false
    }
    /// rcx: where the value of a shared variable is.
    fn outer(&mut self, i: u16, own: u16) { if i == 65535 { self.a.rm(LOAD, RCX, RBP, Self::slot(own) + 8); } else { self.a.rm(LOAD, RCX, RBP, -8); self.a.rm(LOAD, RCX, RCX, (BODY + offset_of!(Fun, outer)) as i32); self.a.rm(LOAD, RCX, RCX, i as i32 * 16 + 8); } self.a.ri(0, RCX, BODY as i32); }
    /// Counts the value in rax and rdx once more.
    fn keep(&mut self) { self.a.b.extend([0x3C, HEAP]); let j = self.a.jcc(BELOW); self.retain(); self.a.here(j); }
    fn retain(&mut self) {
        self.a.mem32(0, RDX, 0, 1);
        let overflow = self.a.jcc(BELOW);
        self.stubs.push(Box::new(move |j| { j.a.here(overflow); j.a.go(too_many as *const ()); }));
    }
    /// The n values of the tuple at r11 into the registers from a on, which are the results from k on.
    fn spread(&mut self, pc: usize, k: usize, a: u16, n: u16) {
        self.a.mem32(7, R11, 4, n as i8); self.bail(pc, NE); let m = self.makes(pc);
        for i in 0..n as usize { if !m[k + i].1 { self.a.cmp8(R11, 8 + i as i32 * 16, tag_of(m[k + i].0)); self.bail(pc, NE); } }
        for i in 0..n as usize { self.put_from(pc, k + i, a + i as u16, R11, 8 + i as i32 * 16, m[k + i].0); }
    }
    fn check_error(&mut self, code: u8) {
        self.a.b.extend([0x3C, code]); // cmp al, code
        self.errors.push(self.a.jcc(E));
    }
    /// Runs a function whose arguments are in our registers from r on.
    fn enter(&mut self, pc: usize, c: &'static Code, r: u16) {
        let at = self.place(pc); self.a.rm(LEA, RDI, RBP, Self::slot(r)); self.a.imm(RSI, at); self.a.imm(RCX, c.jit.native.as_ptr() as i64); self.a.rm(LOAD, RAX, RCX, 0); self.a.rr(TEST, RAX, RAX); let slow = self.a.jcc(E); self.a.call(RAX); let back = self.a.at(); self.check_error(0);
        self.stubs.push(Box::new(move |j| { j.a.here(slow); j.a.mov(RDX, RSI); j.a.mov(RSI, RDI); j.a.imm(RDI, c as *const Code as i64); j.a.go(do_enter as *const ()); let b = j.a.jmp(); j.a.aim(b, back); }));
    }
    /// What a function answered, in rax and rdx.
    fn result(&mut self, pc: usize) {
        let p = &self.ops[pc]; let (m, sure) = self.makes(pc)[0]; if sure { return self.put_two(pc, p.a); }
        self.a.b.extend([0x3C, tag_of(m)]); let j = self.a.jcc(NE); let d = p.a; let st = self.after(pc, self.stat(pc), false); let id = self.exit(pc + 1, &st, &[d], true);
        // The wrong kind of result is there already: the interpreter goes on behind it.
        self.stubs.push(Box::new(move |t| { t.a.here(j); t.put_two(pc, d); let j = t.a.jmp(); t.leave(j, id); }));
        match m { TI => self.put_int(pc, 0, p.a, RDX), TF => { self.a.rr(TO_F, 0, RDX); self.put_float(pc, 0, p.a, 0); } _ => { self.a.shift(5, RAX, Some(8)); self.a.rr(ZERO8, RAX, RAX); self.put_bool(pc, 0, p.a, RAX); } }
    }
    /// What the quick way can't do: jumps j come here, and go back behind it.
    fn slowly(&mut self, pc: usize, js: Vec<usize>) { let back = self.a.at(); let v = self.saved(pc); self.stubs.push(Box::new(move |j| { for k in js { j.a.here(k); } j.homes(pc); j.save(&v, true); j.args(pc); j.a.go(do_step as *const ()); j.check_error(1); j.save(&v, false); let k = j.a.jmp(); j.a.aim(k, back); })); }
    /// A value at [r]: into rax or xmm0, or both words into rax and rdx.
    fn load(&mut self, r: u8, m: u32) { match m { TI => self.a.rm(LOAD, RAX, r, 8), TF => self.a.rm(FLOAD, 0, r, 8), TB => self.a.rm(ZERO8, RAX, r, 1), _ => { self.a.rm(LOAD, RAX, r, 0); self.a.rm(LOAD, RDX, r, 8); } } }
    fn count(&mut self, pc: usize, m: u32) { if matches!(m, TI | TF | TB) || self.ops[pc].o != O::SetAttr && self.borrowed[self.made(pc, 0)] { return; } self.keep(); }
    fn stow(&mut self, pc: usize, s: u16, m: u32) { match m { TI => self.put_int(pc, 0, s, RAX), TF => self.put_float(pc, 0, s, 0), TB => self.put_bool(pc, 0, s, RAX), _ => self.put_two(pc, s) } }
    /// rcx: the items of a list or tuple, rax: which one, checked.
    fn find(&mut self, pc: usize, o: u16, i: u16, k: u8) {
        self.guard(pc, o, if k == 9 { TTUPLE } else { TLIST }); let r = self.int(pc, i, RAX, TI); self.a.mov(RAX, r); self.a.rm(LOAD, RCX, RBP, Self::slot(o) + 8);
        if k == 9 { self.a.rm(LOAD32, RDX, RCX, 4); self.a.ri(0, RCX, 8); } else { self.a.cmp8(RCX, Shared::offset(), k); self.bail(pc, NE); self.a.rm(LOAD32, RDX, RCX, Shared::offset() + List::LEN); self.a.rm(LOAD, RCX, RCX, Shared::offset() + List::PTR); }
        self.a.rr(CMP, RAX, RDX); let j = self.a.jcc(AE); let back = self.a.at(); let id = self.before(pc);
        self.stubs.push(Box::new(move |t| { t.a.here(j); t.a.rr(ADD, RAX, RDX); t.a.rr(CMP, RAX, RDX); let b = t.a.jcc(BELOW); t.a.aim(b, back); let k = t.a.jmp(); t.leave(k, id); }));
    }
    /// rcx and the returned byte offset locate the object's field.
    fn object(&mut self, pc: usize, o: u16, k: usize, i: usize) -> i32 {
        self.guard(pc, o, 1 << TOBJ);
        self.a.rm(LOAD, RCX, RBP, Self::slot(o) + 8);
        self.a.imm(RAX, k as i64);
        self.a.rm(CMP, RAX, RCX, (BODY + offset_of!(Body, class)) as i32);
        self.bail(pc, NE);
        self.a.mem32(7, RCX, 4, i as i8);
        let inside = self.a.jcc(ABOVE);
        self.a.rm(LOAD, RCX, RCX, (BODY + offset_of!(Body, extra)) as i32);
        self.a.rr(TEST, RCX, RCX); self.bail(pc, E);
        self.a.mem32(7, RCX, offset_of!(Extra, len) as i32, i as i8); self.bail(pc, BE);
        self.a.rm(LOAD, RCX, RCX, offset_of!(Extra, p) as i32);
        self.a.ri(5, RCX, Obj::START as i32);
        self.a.here(inside);
        (Obj::START + i * 16) as i32
    }
    fn shift(&mut self, pc: usize, x: u16, to: u16) {
        if x & CONST != 0 { let v = &self.c.k[(x & !CONST) as usize]; match v { V::Int(i) => { self.a.imm(RAX, *i); self.put_int(pc, 0, to, RAX); } V::Float(f) => { self.konstf(*f, 0); self.put_float(pc, 0, to, 0); } V::Bool(b) => { self.a.imm(RAX, *b as i64); self.put_bool(pc, 0, to, RAX); } v => { self.a.imm(R11, v as *const V as i64); self.put_from(pc, 0, to, R11, 0, ALL); } } return; }
        let r = self.val(pc, x);
        if self.bare(r as u32) { match self.mask[r] { TF => { let f = self.float(pc, x, false, 0); self.put_float(pc, 0, to, f); } TI => { let i = self.int(pc, x, RAX, TI); self.put_int(pc, 0, to, i); } _ => { let i = self.int(pc, x, RAX, TB); self.put_bool(pc, 0, to, i); } } return; }
        // Not bare here, so not there either: a value's kinds go along with it.
        if x & !LAST == to { return; }
        self.a.rm(LOAD, RAX, RBP, Self::slot(x)); self.a.rm(LOAD, RDX, RBP, Self::slot(x) + 8); if x & LAST == 0 { self.keep(); } else { self.a.mov8(RBP, Self::slot(x), 0); } self.put_two(pc, to);
    }
    fn whole(&mut self, pc: usize, o: O, a: u16, b: u16, d: u16) {
        let x = self.int(pc, a, RAX, TI); self.a.mov(RAX, x);
        if o == O::Neg { self.a.neg(RAX); self.bail(pc, OF); return self.put_int(pc, 0, d, RAX); }
        if o == O::Pow { self.a.rr(IMUL, RAX, RAX); self.bail(pc, OF); return self.put_int(pc, 0, d, RAX); }
        let k = self.konst(b);
        if let (Some(k), true) = (k.filter(|k| *k as i32 as i64 == *k), matches!(o, O::Add | O::Sub | O::And | O::Or | O::Xor)) { self.a.ri(match o { O::Add => 0, O::Sub => 5, O::And => 4, O::Or => 1, _ => 6 }, RAX, k as i32); if matches!(o, O::Add | O::Sub) { self.bail(pc, OF); } return self.put_int(pc, 0, d, RAX); }
        if let (Some(k), O::Shr) = (k.filter(|k| (0..64).contains(k)), o) { self.a.shift(7, RAX, Some(k as u8)); return self.put_int(pc, 0, d, RAX); }
        if let (Some(k), O::Mod | O::Floor) = (k.filter(|k| *k > 0 && k.count_ones() == 1 && *k < 1 << 31), o) { if o == O::Mod { self.a.ri(4, RAX, k as i32 - 1); } else { self.a.shift(7, RAX, Some(k.trailing_zeros() as u8)); } return self.put_int(pc, 0, d, RAX); }
        let y = self.int(pc, b, RCX, TI);
        match o {
            O::Add => { self.a.rr(ADD, RAX, y); self.bail(pc, OF); } O::Sub => { self.a.rr(SUB, RAX, y); self.bail(pc, OF); } O::Mul => { self.a.rr(IMUL, RAX, y); self.bail(pc, OF); }
            O::And => self.a.rr(AND, RAX, y), O::Or => self.a.rr(OR, RAX, y), O::Xor => self.a.rr(XOR, RAX, y),
            O::Shl | O::Shr => { self.a.mov(RCX, y); self.a.ri(7, RCX, 62); self.bail(pc, ABOVE); if o == O::Shr { self.a.shift(7, RAX, None); } else { self.a.mov(RDX, RAX); self.a.shift(4, RAX, None); self.a.mov(R11, RAX); self.a.shift(7, R11, None); self.a.rr(CMP, R11, RDX); self.bail(pc, NE); } }
            O::Div => { for r in [RAX, y] { self.a.mov(RDX, r); self.a.imm(R11, 1 << 53); self.a.rr(ADD, RDX, R11); self.a.rr(ADD, R11, R11); self.a.rr(CMP, RDX, R11); self.bail(pc, ABOVE); } self.a.rr(TEST, y, y); self.bail(pc, E); self.a.rr(FXOR, 0, 0); self.a.rr(FROM, 0, RAX); self.a.rr(FXOR, 1, 1); self.a.rr(FROM, 1, y); self.a.rr(FDIV, 0, 1); return self.put_float(pc, 0, d, 0); }
            _ => {
                // Rounds down, where the processor rounds towards 0.
                self.a.mov(RCX, y); if !k.is_some_and(|k| k > 0) { self.a.mov(R11, RCX); self.a.ri(0, R11, 1); self.a.ri(7, R11, 1); self.bail(pc, BE); }
                self.a.idiv(RCX); self.a.rr(TEST, RDX, RDX); let z = self.a.jcc(E); self.a.mov(R11, RDX); self.a.rr(XOR, R11, RCX); let s = self.a.jcc(9); if o == O::Mod { self.a.rr(ADD, RDX, RCX); } else { self.a.ri(5, RAX, 1); } self.a.here(z); self.a.here(s); if o == O::Mod { self.a.mov(RAX, RDX); }
            }
        }
        self.put_int(pc, 0, d, RAX);
    }
    fn fraction(&mut self, pc: usize, o: O, a: u16, b: u16, d: u16, i: bool, k: bool) {
        let x = self.float(pc, a, i, 0); if o == O::Pow { self.a.fmov(0, x); self.a.rr(FMUL, 0, 0); return self.put_float(pc, 0, d, 0); }
        let y = self.float(pc, b, k, 1); let k = match o { O::Add => FADD, O::Sub => FSUB, O::Mul => FMUL, _ => FDIV };
        if o == O::Div { if b & CONST == 0 { let z = if x == 0 { self.a.rr(FROM_F, y, RAX); self.a.rr(ADD, RAX, RAX); true } else { self.a.rr(FXOR, 0, 0); self.a.rr(FCMP, y, 0); false }; if z { self.bail(pc, E); } else { let j = self.a.jcc(PAR); self.bail(pc, E); self.a.here(j); } } else if matches!(self.c.k[(b & !CONST) as usize], V::Float(f) if f == 0.0) || self.konst(b) == Some(0) { self.a.rr(XOR, RAX, RAX); self.bail(pc, E); } }
        // Right where it goes, if the other side isn't there.
        let w = self.made(pc, 0); if let Loc::X(r) = self.loc[w] { if r == x && r != y { self.old(pc, d); self.a.rr(k, r, y); return; } }
        self.a.fmov(0, x); self.a.rr(k, 0, y); self.put_float(pc, 0, d, 0);
    }
    fn compare(&mut self, pc: usize, way: Way) -> bool {
        let p = &self.ops[pc]; let n = pc + 1;
        // Together with the jump that asks for it.
        let jump = n < self.hi && !self.target[n - self.lo] && matches!(self.ops[n].o, O::Unless | O::When) && self.ops[n].a == p.a | LAST && !cold(&self.ops[n]);
        let on = jump && self.ops[n].o == O::When;
        let (c, nan) = match way {
            Way::IsNone => { let r = self.val(pc, p.b); if self.bare(r as u32) { self.a.imm(RAX, 1); self.a.rr(TEST, RAX, RAX); } else { self.a.cmp8(RBP, Self::slot(p.b), 1); if p.b & LAST != 0 { if self.mask[r] & HEAPS != 0 { self.a.set(E, RAX); self.finish(pc, p.b); self.a.ri(7, RAX, 1); } } } (if p.o == O::Is { E } else { NE }, false) }
            Way::SameText => {
                for x in [p.b, p.c] { if x & CONST == 0 { self.guard(pc, x, 32); } }
                for (x, a, b) in [(p.b, RAX, RDX), (p.c, R11, RCX)] { if x & CONST != 0 { let w = words(&self.c.k[(x & !CONST) as usize]).map(|v| v as i64); self.a.imm(a, w[0]); self.a.imm(b, w[1]); } else { self.a.rm(LOAD, a, RBP, Self::slot(x)); self.a.rm(LOAD, b, RBP, Self::slot(x) + 8); } }
                self.a.rr(XOR, RAX, R11); self.a.rr(XOR, RDX, RCX); self.a.rr(OR, RAX, RDX); (if p.o == O::Eq { E } else { NE }, false)
            }
            Way::Cmp(true, true) => { let x = self.int(pc, p.b, RAX, TI); match self.konst(p.c).filter(|k| *k as i32 as i64 == *k) { Some(0) if matches!(p.o, O::Eq | O::Ne) => self.a.rr(TEST, x, x), Some(k) => self.a.ri(7, x, k as i32), None => { let y = self.int(pc, p.c, RCX, TI); self.a.rr(CMP, x, y); } } (match p.o { O::Eq => E, O::Ne => NE, O::Lt => L, O::Le => LE, O::Gt => G, _ => GE }, false) }
            Way::Cmp(i, k) => {
                for (x, w) in [(p.b, i), (p.c, k)] { if w && x & CONST == 0 { let r = self.int(pc, x, RAX, TI); self.a.mov(RDX, r); self.a.imm(R11, 1 << 53); self.a.rr(ADD, RDX, R11); self.a.rr(ADD, R11, R11); self.a.rr(CMP, RDX, R11); self.bail(pc, ABOVE); } }
                // Above and at least are false for nan, so the other two change sides.
                let x = self.float(pc, p.b, i, 0); let y = self.float(pc, p.c, k, 1); let (x, y, c) = match p.o { O::Lt => (y, x, ABOVE), O::Le => (y, x, AE), O::Gt => (x, y, ABOVE), O::Ge => (x, y, AE), O::Eq => (x, y, E), _ => (x, y, NE) }; self.a.rr(FCMP, x, y); (c, matches!(p.o, O::Eq | O::Ne))
            }
            _ => return false,
        };
        if jump {
            let to = self.ops[n].to(); // Its state is the one after both.
            let c = if on { c } else { c ^ 1 };
            // Equal needs "not unordered" as well; its opposite is true then.
            if nan { if c == E { let j = self.a.jcc(PAR); self.branch(n, E, to); self.a.here(j); } else { self.branch(n, PAR, to); self.branch(n, NE, to); } } else { self.branch(n, c, to); }
            return true;
        }
        self.a.set(c, RAX); if nan { let (v, k) = if c == E { (AND, 11) } else { (OR, PAR) }; self.a.set(k, RDX); self.a.rr(v, RAX, RDX); }
        self.put_bool(pc, 0, p.a, RAX); false
    }
}
/// Where the callers are noted, from where their number is.
fn calls_from_deep() -> u8 { let d = g().calls.as_ptr() as i64 - g().deep.as_ptr() as i64; assert!((-128..128).contains(&d)); d as u8 }
impl Way { fn or_text(self, y: bool) -> Way { if matches!(self, Way::Step) && y { Way::SameText } else { self } } }
