// Values, and the names that ours knows.
use crate::prelude::*;
use crate::{big::{self, Big}, code::Code, err::{fail, kind}, iter::It, over};
use core::{cell::{Cell, UnsafeCell}, marker::PhantomData, ptr::{self, NonNull}};

/// Shared and changeable, with its count first. There is one thread, and no reference outlives a call into a script.
#[repr(C)]
struct In<T> { n: Cell<u32>, v: UnsafeCell<T> }
#[repr(transparent)]
pub struct Rc<T>(NonNull<In<T>>, PhantomData<T>);
impl<T> Rc<T> {
    pub fn new(v: T) -> Rc<T> { Rc(unsafe { NonNull::new_unchecked(Box::into_raw(Box::new(In { n: Cell::new(1), v: UnsafeCell::new(v) }))) }, PhantomData) }
    #[allow(clippy::mut_from_ref)] #[inline(always)] pub fn m(&self) -> &mut T { unsafe { &mut *self.0.as_ref().v.get() } }
    pub fn is(&self, o: &Rc<T>) -> bool { self.0 == o.0 }
    pub fn alone(&self) -> bool { unsafe { self.0.as_ref().n.get() == 1 } }
    pub fn addr(&self) -> usize { self.0.as_ptr() as usize }
}
/// Where the shared value is, from its count.
pub const BODY: usize = 8;
impl<T> core::ops::Deref for Rc<T> { type Target = T; #[inline(always)] fn deref(&self) -> &T { self.m() } }
impl<T> Clone for Rc<T> { #[inline(always)] fn clone(&self) -> Rc<T> { let n = unsafe { &self.0.as_ref().n }; n.set(n.get() + 1); Rc(self.0, PhantomData) } }
impl<T> Drop for Rc<T> { #[inline(always)] fn drop(&mut self) { let n = unsafe { &self.0.as_ref().n }; n.set(n.get() - 1); if n.get() == 0 { unsafe { drop(Box::from_raw(self.0.as_ptr())) } } } }

/// Text or bytes in one block: count, how many characters (MAX: nobody asked), length, room.
#[repr(C)]
struct Head { n: Cell<u32>, chars: Cell<u32>, len: u32, cap: u32 }
#[repr(transparent)]
pub struct Str(NonNull<Head>);
const HEAD: usize = 16;
fn room(cap: usize) -> core::alloc::Layout { unsafe { core::alloc::Layout::from_size_align_unchecked(HEAD + cap, 8) } }
impl Str {
    fn with(cap: usize) -> Str { if cap > u32::MAX as usize - 32 { over("a huge text") } unsafe { let p = alloc::alloc::alloc(room(cap)) as *mut Head; p.write(Head { n: Cell::new(1), chars: Cell::new(u32::MAX), len: 0, cap: cap as u32 }); Str(NonNull::new_unchecked(p)) } }
    pub fn new(b: &[u8]) -> Str { Str::cat(b, b"") }
    pub fn cat(a: &[u8], b: &[u8]) -> Str { let mut s = Str::with(a.len() + b.len()); unsafe { let p = s.data(); ptr::copy_nonoverlapping(a.as_ptr(), p, a.len()); ptr::copy_nonoverlapping(b.as_ptr(), p.add(a.len()), b.len()); s.0.as_mut().len = (a.len() + b.len()) as u32; } s }
    /// What a file of about n bytes has from here on.
    pub fn read(fd: i32, n: usize) -> Option<Str> {
        let mut s = Str::with(n + 16);
        loop { unsafe { let h = s.0.as_mut(); if h.len == h.cap { let mut more = [0]; if bare::sys::read(fd, more.as_mut_ptr(), 1) != 1 { return Some(s); } s.push(&more); continue; } let k = bare::sys::read(fd, s.data().add(h.len as usize), (h.cap - h.len) as usize); if k < 0 { return None; } if k == 0 { return Some(s); } s.0.as_mut().len += k as u32; } }
    }
    fn data(&self) -> *mut u8 { unsafe { (self.0.as_ptr() as *mut u8).add(HEAD) } }
    pub fn b(&self) -> &[u8] { unsafe { core::slice::from_raw_parts(self.data(), self.0.as_ref().len as usize) } }
    pub fn t(&self) -> Text<'_> { Text { b: self.b(), n: Some(unsafe { &self.0.as_ref().chars }) } }
    pub fn alone(&self) -> bool { unsafe { self.0.as_ref().n.get() == 1 } }
    /// Only if nobody else has it.
    pub fn push(&mut self, b: &[u8]) {
        unsafe {
            let (n, cap) = { let h = self.0.as_ref(); (h.len as usize, h.cap as usize) };
            if n + b.len() > cap { let to = ((n + b.len()) * 3 / 2).max(48); if to > u32::MAX as usize - 32 { over("a huge text") } let p = alloc::alloc::realloc(self.0.as_ptr() as *mut u8, room(cap), HEAD + to) as *mut Head; (*p).cap = to as u32; self.0 = NonNull::new_unchecked(p); }
            ptr::copy_nonoverlapping(b.as_ptr(), self.data().add(n), b.len()); let h = self.0.as_mut(); h.len = (n + b.len()) as u32; h.chars.set(u32::MAX);
        }
    }
}
impl Clone for Str { fn clone(&self) -> Str { let n = unsafe { &self.0.as_ref().n }; n.set(n.get() + 1); Str(self.0) } }
impl Drop for Str { fn drop(&mut self) { unsafe { let h = self.0.as_ref(); h.n.set(h.n.get() - 1); if h.n.get() == 0 { alloc::alloc::dealloc(self.0.as_ptr() as *mut u8, room(h.cap as usize)); } } } }
/// Values in one block that never change: count, how many, and they.
#[repr(transparent)]
pub struct Tup(NonNull<(Cell<u32>, u32)>);
impl Tup {
    fn lay(n: usize) -> core::alloc::Layout { unsafe { core::alloc::Layout::from_size_align_unchecked(8 + n * 16, 8) } }
    /// Moves n values here from p.
    pub unsafe fn from(p: *const V, n: usize) -> Tup { let q = alloc::alloc::alloc(Tup::lay(n)); *(q as *mut [u32; 2]) = [1, n as u32]; ptr::copy_nonoverlapping(p, q.add(8) as *mut V, n); Tup(NonNull::new_unchecked(q as *mut _)) }
}
impl core::ops::Deref for Tup { type Target = [V]; #[inline(always)] fn deref(&self) -> &[V] { unsafe { let q = self.0.as_ptr() as *const u8; core::slice::from_raw_parts(q.add(8) as *const V, *(q as *const u32).add(1) as usize) } } }
impl Clone for Tup { #[inline(always)] fn clone(&self) -> Tup { let n = unsafe { &self.0.as_ref().0 }; n.set(n.get() + 1); Tup(self.0) } }
impl Drop for Tup { #[inline(always)] fn drop(&mut self) { unsafe { let n = &self.0.as_ref().0; n.set(n.get() - 1); if n.get() == 0 { let n = self.len(); for i in 0..n { drop(ptr::read(&self[i])); } alloc::alloc::dealloc(self.0.as_ptr() as *mut u8, Tup::lay(n)); } } } }
/// A look at text, short or long.
#[derive(Clone, Copy)]
pub struct Text<'a> { pub b: &'a [u8], n: Option<&'a Cell<u32>> }
impl<'a> Text<'a> {
    pub fn len(&self) -> usize { match self.n { None => chars(self.b), Some(n) => { if n.get() == u32::MAX { n.set(chars(self.b) as u32); } n.get() as usize } } }
    /// Where a character starts.
    pub fn byte(&self, c: usize) -> usize { let n = self.len(); if n == self.b.len() { return c.min(n); } if c >= n { return self.b.len(); } let mut k = 0; for (i, x) in self.b.iter().enumerate() { if x & 0xC0 != 0x80 { if k == c { return i; } k += 1; } } self.b.len() }
    pub fn char(&self, b: usize) -> usize { if self.len() == self.b.len() { b } else { chars(&self.b[..b]) } }
    pub fn str(&self) -> &'a str { unsafe { core::str::from_utf8_unchecked(self.b) } }
}
impl<'a> From<&'a [u8]> for Text<'a> { fn from(b: &'a [u8]) -> Text<'a> { Text { b, n: None } } }
pub fn chars(b: &[u8]) -> usize { if b.is_ascii() { b.len() } else { b.iter().map(|x| (x & 0xC0 != 0x80) as usize).sum() } }

/// What the JIT counts on: the tag is the first byte, a Bool the second, numbers and pointers are at 8, Undef is 0,
/// and what comes before Str holds no memory.
#[repr(u8)]
pub enum V {
    Undef, None, Bool(bool), Int(i64), Float(f64), /** Up to 14 bytes, the rest of them 0. Text is long only if it has to be. */ Short(u8, [u8; 14]), Mod(Mo), Fn(Mo, N),
    Str(Str), List(Rc<List>), Tuple(Tup), Dict(Rc<Dict>), Set(Rc<Dict>), Range(Rc<(i64, i64, i64)>), Fun(Rc<Fun>), Iter(Rc<It>), View(Rc<(Rc<Dict>, N)>), Bytes(Str), Path(Str), File(Rc<File>),
    Bound(Rc<(V, u32)>), Re(Rc<crate::re::Re>), Match(Rc<crate::re::Match>), Stat(Rc<(i64, f64)>), /** A variable that inner functions share. */ Cell(Rc<V>), Class(Rc<Class>), Obj(Obj), /** A whole number that needs more than 64 bits. */ Big(Rc<Big>),
}
pub const HEAP: u8 = 8;
impl V {
    #[inline(always)] pub fn tag(&self) -> u8 { unsafe { *(self as *const V as *const u8) } }
    pub fn text(&self) -> Option<Text<'_>> { match self { V::Short(n, b) => Some(Text { b: &b[..*n as usize], n: None }), V::Str(s) => Some(s.t()), _ => None } }
    pub fn bytes(&self) -> Option<&[u8]> { self.text().map(|t| t.b) }
}
impl Clone for V {
    #[inline(always)]
    fn clone(&self) -> V { unsafe { if self.tag() >= HEAP { let n = *(self as *const V as *const *mut u32).add(1); *n += 1; } ptr::read(self) } }
}
pub struct Fun { pub code: &'static Code, pub defaults: Vec<V>, pub free: Vec<V> }
pub enum File { /** Text, where it's read next, and whether it's bytes (1) or else certainly text (2). */ In(Str, usize, u8), /** A big one, read bit by bit. */ Big(Box<crate::files::Big>), Out(Writer, bool), Shut, Stdin, Stdout, Stderr }
/// The new text of a file. When nobody writes to it any more, it's closed.
pub struct Writer(pub Rc<Vec<u8>>);
impl Drop for Writer { fn drop(&mut self) { crate::out::closed(); } }
/// Objects keep their fields in the order of a list that all of a class share.
pub struct Class { pub name: u32, pub own: Vec<(u32, V)>, pub base: Option<Rc<Class>>, pub fields: Vec<u32>, /** Whether it's a kind of exception. */ pub exc: bool }
/// In one block: count, how many fields are set, their class, where they are, room for as many as others of the class had. If
/// there come more, they move out.
#[repr(transparent)]
pub struct Obj(NonNull<Body>);
#[repr(C)]
pub struct Body { n: Cell<u32>, pub len: u32, pub class: Rc<Class>, pub p: *mut V, own: u32, pub cap: u32 }
impl Obj {
    fn lay(n: usize) -> core::alloc::Layout { unsafe { core::alloc::Layout::from_size_align_unchecked(32 + n * 16, 8) } }
    pub fn new(class: Rc<Class>) -> Obj { unsafe { let n = class.fields.len(); let q = alloc::alloc::alloc(Obj::lay(n)); (q as *mut Body).write(Body { n: Cell::new(1), len: 0, class, p: q.add(32) as *mut V, own: n as u32, cap: n as u32 }); Obj(NonNull::new_unchecked(q as *mut Body)) } }
    pub fn is(&self, o: &Obj) -> bool { self.0 == o.0 }
    pub fn addr(&self) -> usize { self.0.as_ptr() as usize }
    pub fn v(&self) -> &[V] { unsafe { core::slice::from_raw_parts(self.p, self.len as usize) } }
    pub fn set(&self, i: usize, v: V) {
        unsafe {
            let b = &mut *self.0.as_ptr(); if i < b.len as usize { *b.p.add(i) = v; return; }
            if i >= b.cap as usize { let to = (i + 1).max(4); let l = core::alloc::Layout::from_size_align_unchecked(to * 16, 8); let q = alloc::alloc::alloc(l) as *mut V; ptr::copy_nonoverlapping(b.p, q, b.len as usize); self.free(); b.p = q; b.cap = to as u32; }
            while (b.len as usize) < i { b.p.add(b.len as usize).write(V::Undef); b.len += 1; } b.p.add(i).write(v); b.len = i as u32 + 1;
        }
    }
    unsafe fn free(&self) { if self.p as usize != self.addr() + 32 { alloc::alloc::dealloc(self.p as *mut u8, core::alloc::Layout::from_size_align_unchecked(self.cap as usize * 16, 8)); } }
}
impl core::ops::Deref for Obj { type Target = Body; #[inline(always)] fn deref(&self) -> &Body { unsafe { self.0.as_ref() } } }
impl Clone for Obj { #[inline(always)] fn clone(&self) -> Obj { self.n.set(self.n.get() + 1); Obj(self.0) } }
impl Drop for Obj { fn drop(&mut self) { self.n.set(self.n.get() - 1); if self.n.get() == 0 { unsafe { for i in 0..self.len as usize { drop(ptr::read(self.p.add(i))); } self.free(); let n = self.own as usize; ptr::drop_in_place(&mut (*self.0.as_ptr()).class); alloc::alloc::dealloc(self.0.as_ptr() as *mut u8, Obj::lay(n)); } } } }
impl Class { pub fn find(&self, n: u32) -> Option<&V> { self.own.iter().find(|x| x.0 == n).map(|x| &x.1).or_else(|| self.base.as_ref().and_then(|b| b.find(n))) } }

// ---- lists ----
pub const ANY: u8 = 0; pub const INT: u8 = 1; pub const FLOAT: u8 = 2; pub const BOOL: u8 = 3; const EMPTY: u8 = 4;
/// All ints, all floats or all bools are kept as such, without tags. The JIT knows these places.
#[repr(C)]
pub struct List { pub kind: u8, pub len: u32, pub cap: u32, pub p: *mut u8 }
fn wide(kind: u8) -> usize { match kind { ANY => 16, BOOL => 1, _ => 8 } }
fn fit(v: &V) -> u8 { match v { V::Int(_) => INT, V::Float(_) => FLOAT, V::Bool(_) => BOOL, _ => ANY } }
impl List {
    pub fn new() -> List { List { kind: EMPTY, len: 0, cap: 0, p: ptr::null_mut() } }
    pub fn len(&self) -> usize { self.len as usize }
    fn lay(n: usize, k: u8) -> core::alloc::Layout { unsafe { core::alloc::Layout::from_size_align_unchecked(n * wide(k), 8) } }
    pub fn reserve(&mut self, to: usize) {
        if to <= self.cap as usize || self.kind == EMPTY { return; }
        if to > u32::MAX as usize { over("a huge list") }
        self.p = unsafe { if self.cap == 0 { alloc::alloc::alloc(List::lay(to, self.kind)) } else { alloc::alloc::realloc(self.p, List::lay(self.cap as usize, self.kind), to * wide(self.kind)) } }; self.cap = to as u32;
    }
    #[cold]
    pub fn grow(&mut self) { let n = self.len as usize; let least = 64 / wide(self.kind); self.reserve(if n == 0 { least.min(8) / 2 } else { n + (n / 4).max(n.min(least)) }); }
    #[inline(always)]
    pub fn at(&self, i: usize) -> V { unsafe { match self.kind { ANY => (*(self.p as *const V).add(i)).clone(), INT => V::Int(*(self.p as *const i64).add(i)), FLOAT => V::Float(*(self.p as *const f64).add(i)), _ => V::Bool(*self.p.add(i) != 0) } } }
    fn any(&mut self) { let n = self.len(); let mut o = List { kind: ANY, len: 0, cap: 0, p: ptr::null_mut() }; o.reserve(n.max(4)); for i in 0..n { unsafe { (o.p as *mut V).add(i).write(self.at(i)); } } o.len = n as u32; *self = o; }
    fn takes(&mut self, v: &V) { let k = fit(v); if self.kind != k && self.kind != ANY { if self.kind == EMPTY || self.len == 0 { let n = core::mem::replace(self, List::new()); drop(n); self.kind = k; } else { self.any(); } } }
    #[inline(always)]
    unsafe fn write(&mut self, i: usize, v: V) { match v { V::Int(x) if self.kind == INT => *(self.p as *mut i64).add(i) = x, V::Float(x) if self.kind == FLOAT => *(self.p as *mut f64).add(i) = x, V::Bool(x) if self.kind == BOOL => *self.p.add(i) = x as u8, v => (self.p as *mut V).add(i).write(v) } }
    pub fn set(&mut self, i: usize, v: V) { self.takes(&v); unsafe { if self.kind == ANY { drop((self.p as *mut V).add(i).read()); } self.write(i, v); } }
    pub fn push(&mut self, v: V) { self.takes(&v); if self.len == self.cap { self.grow(); } unsafe { self.write(self.len as usize, v); } self.len += 1; }
    pub fn pop(&mut self, i: usize) -> V { let v = self.at(i); unsafe { let w = wide(self.kind); if self.kind == ANY { drop((self.p as *mut V).add(i).read()); } let p = self.p.add(i * w); ptr::copy(p.add(w), p, (self.len as usize - i - 1) * w); } self.len -= 1; v }
    pub fn insert(&mut self, i: usize, v: V) { self.takes(&v); if self.len == self.cap { self.grow(); } unsafe { let w = wide(self.kind); let p = self.p.add(i * w); ptr::copy(p, p.add(w), (self.len as usize - i) * w); self.write(i, v); } self.len += 1; }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = V> + ExactSizeIterator + '_ { (0..self.len()).map(|i| self.at(i)) }
    pub fn clear(&mut self) { *self = List::new(); }
    /// From a to b.
    pub fn part(&self, a: usize, b: usize) -> List { let mut o = List::new(); if b <= a { return o; } o.kind = self.kind; o.reserve(b - a); unsafe { if self.kind == ANY { for i in a..b { (o.p as *mut V).add(i - a).write(self.at(i)); } } else { let w = wide(self.kind); ptr::copy_nonoverlapping(self.p.add(a * w), o.p, (b - a) * w); } } o.len = (b - a) as u32; o }
    pub fn add(&mut self, o: &List) { if self.len == 0 { let p = o.part(0, o.len()); *self = p; return; } self.reserve_for(o.len()); if self.kind == o.kind && self.kind != ANY { unsafe { let w = wide(self.kind); ptr::copy_nonoverlapping(o.p, self.p.add(self.len as usize * w), o.len() * w); } self.len += o.len; } else { for i in 0..o.len() { let v = o.at(i); self.push(v); } } }
    fn reserve_for(&mut self, n: usize) { let to = self.len() + n; if to > self.cap as usize { let g = to.max(self.len() + self.len() / 4); self.reserve(g); } }
    /// n times v, in a list that has room for it and one already.
    pub fn fill(&mut self, v: V, n: usize) { unsafe { match v { V::Int(x) => core::slice::from_raw_parts_mut(self.p as *mut i64, n).fill(x), V::Float(x) => core::slice::from_raw_parts_mut(self.p as *mut f64, n).fill(x), V::Bool(x) => core::slice::from_raw_parts_mut(self.p, n).fill(x as u8), v => for i in 1..n { (self.p as *mut V).add(i).write(v.clone()); } } } self.len = n as u32; }
    pub fn truncate(&mut self, n: usize) { while self.len() > n { let i = self.len() - 1; self.pop(i); } }
    pub fn ints(&mut self) -> Option<&mut [i64]> { if self.kind == INT { Some(unsafe { core::slice::from_raw_parts_mut(self.p as *mut i64, self.len()) }) } else { None } }
    pub fn floats(&self) -> Option<&[f64]> { if self.kind == FLOAT { Some(unsafe { core::slice::from_raw_parts(self.p as *const f64, self.len()) }) } else { None } }
    pub fn bools(&self) -> Option<&[u8]> { if self.kind == BOOL { Some(unsafe { core::slice::from_raw_parts(self.p, self.len()) }) } else { None } }
    pub fn values(&self) -> Option<&[V]> { if self.kind == ANY { Some(unsafe { core::slice::from_raw_parts(self.p as *const V, self.len()) }) } else { None } }
    pub fn all(&self) -> Vec<V> { self.iter().collect() }
    /// Gives back what it doesn't need.
    pub fn fit(&mut self) { if self.cap > self.len && self.len > 0 { let n = self.len as usize; self.p = unsafe { alloc::alloc::realloc(self.p, List::lay(self.cap as usize, self.kind), n * wide(self.kind)) }; self.cap = n as u32; } }
}
impl Drop for List { fn drop(&mut self) { unsafe { if self.kind == ANY { for i in 0..self.len as usize { drop((self.p as *mut V).add(i).read()); } } if self.cap > 0 { alloc::alloc::dealloc(self.p, List::lay(self.cap as usize, self.kind)); } } } }
impl From<Vec<V>> for List { fn from(v: Vec<V>) -> List { let mut l = List::new(); if let Some(x) = v.first() { l.kind = fit(x); l.reserve(v.len()); } for x in v { l.push(x); } l } }

// ---- dicts ----
/// In the order things were put in: keys, each with its value unless it's a set. The table holds places plus 1, and above
/// their bits some of the hash. Small ones have none.
pub struct Dict { e: Vec<V>, table: Vec<u32>, /** How many it holds. */ pub n: u32, /** 1 for sets, 2 for dicts */ w: u8, /** A Counter is 1, a defaultdict 2, with what makes its values. */ pub kind: u8, pub make: Option<Box<V>> }
const FEW: usize = 8;
impl Dict {
    pub fn new() -> Dict { Dict { e: vec![], table: vec![], n: 0, w: 2, kind: 0, make: None } }
    pub fn set() -> Dict { Dict { w: 1, ..Dict::new() } }
    pub fn len(&self) -> usize { self.n as usize }
    pub fn is_set(&self) -> bool { self.w == 1 }
    fn places(&self) -> usize { self.e.len() / self.w as usize }
    #[inline]
    fn at(&self, k: &V) -> Option<usize> {
        let w = self.w as usize;
        if self.table.is_empty() { if !plain_key(k) { hash(k, self.w, k); } return (0..self.places()).find(|i| is_key(&self.e[i * w], k)); }
        let h = hash(k, self.w, k); let m = self.table.len() - 1; let mut i = h as usize & m; let top = (h >> 32) as u32 & !(m as u32);
        loop { let x = self.table[i]; if x == 0 { return None; } if (x ^ top) & !(m as u32) == 0 { let j = (x & m as u32) as usize; if j > 0 && is_key(&self.e[(j - 1) * w], k) { return Some(j - 1); } } i = (i + 1) & m; }
    }
    pub fn get(&self, k: &V) -> Option<&V> { self.at(k).map(|i| &self.e[i * 2 + 1]) }
    pub fn has(&self, k: &V) -> bool { self.at(k).is_some() }
    pub fn slot(&mut self, k: &V) -> Option<&mut V> { self.at(k).map(|i| &mut self.e[i * 2 + 1]) }
    /// Never full: places fill at most two thirds, so that one more than all of them still fits their bits.
    fn index(&mut self, n: usize) {
        let n = (n * 3 / 2 + 2).next_power_of_two(); let m = n - 1; self.table.clear(); self.table.resize(n, 0); let w = self.w as usize;
        for j in 0..self.places() { let h = hash(&self.e[j * w], self.w, &self.e[j * w]); let mut i = h as usize & m; while self.table[i] != 0 { i = (i + 1) & m; } self.table[i] = (h >> 32) as u32 & !(m as u32) | (j as u32 + 1); }
    }
    fn add(&mut self, k: V) {
        let w = self.w as usize;
        if self.e.len() + w > self.e.capacity() { let n = self.places(); if self.n as usize * 4 < n * 3 { self.pack(); } else { self.e.reserve_exact(if n == 0 { 4 } else { (n / 2).max(4) } * w); } }
        let n = self.places() + 1;
        if n > FEW { if self.table.is_empty() || n * 3 > self.table.len() * 2 { self.e.push(k); if w == 2 { self.e.push(V::Undef); } self.index(n * 4 / 3); self.n += 1; return; }
            let h = hash(&k, self.w, &k); let m = self.table.len() - 1; let mut i = h as usize & m; while self.table[i] != 0 { i = (i + 1) & m; } self.table[i] = (h >> 32) as u32 & !(m as u32) | n as u32; }
        self.e.push(k); if w == 2 { self.e.push(V::Undef); } self.n += 1;
    }
    /// Without the holes that removing left.
    fn pack(&mut self) { let w = self.w as usize; let mut j = 0; for i in 0..self.places() { if !matches!(self.e[i * w], V::Undef) { if i != j { for x in 0..w { self.e.swap(i * w + x, j * w + x); } } j += 1; } } self.e.truncate(j * w); if !self.table.is_empty() { self.index(j + 1); } }
    pub fn put(&mut self, k: V, v: V) { match self.at(&k) { Some(i) => self.e[i * 2 + 1] = v, None => { if !plain_key(&k) { hash(&k, self.w, &k); } self.add(k); *self.e.last_mut().unwrap() = v; } } }
    /// Into a set.
    pub fn join(&mut self, k: V) { if !self.has(&k) { if !plain_key(&k) { hash(&k, self.w, &k); } self.add(k); } }
    pub fn take(&mut self, k: &V) -> Option<V> { let i = self.at(k)? * self.w as usize; self.n -= 1; self.e[i] = V::Undef; Some(if self.w == 2 { core::mem::replace(&mut self.e[i + 1], V::None) } else { V::None }) }
    /// The key and value at a place or after it, and the next place.
    pub fn next(&self, mut i: usize) -> Option<(usize, &V, &V)> { let w = self.w as usize; while i * w < self.e.len() { let k = &self.e[i * w]; i += 1; if !matches!(k, V::Undef) { return Some((i, k, &self.e[i * w - 1])); } } None }
    pub fn iter(&self) -> impl Iterator<Item = (&V, &V)> { let mut i = 0; core::iter::from_fn(move || { let (n, k, v) = self.next(i)?; i = n; Some((k, v)) }) }
    pub fn fit(&mut self) { self.e.shrink_to_fit(); }
    pub fn clear(&mut self) { self.e.clear(); self.table.clear(); self.n = 0; }
}
fn plain_key(k: &V) -> bool { matches!(k, V::Short(..) | V::Int(_) | V::Str(_)) }
#[inline(always)]
fn words(v: &V) -> [u64; 2] { unsafe { *(v as *const V as *const [u64; 2]) } }
#[inline(always)]
fn is_key(a: &V, b: &V) -> bool { match (a, b) { (V::Short(..), V::Short(..)) => words(a) == words(b), (V::Int(a), V::Int(b)) => a == b, (V::Str(a), V::Str(b)) => a.b() == b.b(), (V::Undef, _) | (V::Short(..), _) | (_, V::Short(..)) => false, _ => same(a, b) } }
#[inline(always)]
fn mix(h: u64, x: u64) -> u64 { let m = (h ^ x) as u128 * 0x9E37_79B9_7F4A_7C15_F39C_u128; (m >> 64) as u64 ^ m as u64 }
fn long(b: &[u8]) -> u64 { let mut h = b.len() as u64; let mut c = b.chunks_exact(8); for x in &mut c { h = mix(h, u64::from_le_bytes(x.try_into().unwrap())); } let mut l = [0; 8]; l[..c.remainder().len()].copy_from_slice(c.remainder()); mix(mix(h, u64::from_le_bytes(l)), 77) }
/// For a set (w is 1) or a dict, as a part of `all`.
pub fn hash(v: &V, w: u8, all: &V) -> u64 {
    match v {
        V::Short(..) => { let [a, b] = words(v); mix(mix(a, 0x5bd1e995), b) } V::Int(i) => mix(1, *i as u64), V::Str(s) => long(s.b()),
        V::None => 5, V::Bool(b) => mix(1, *b as u64),
        V::Float(f) => if f.abs() < 9e18 && *f as i64 as f64 == *f { mix(1, *f as i64 as u64) } else if f.abs() >= 9e18 && f.is_finite() { let i = Big::from_f(*f).v(); hash(&i, w, all) } else { mix(2, f.to_bits()) }, V::Big(b) => b.hash(), V::Class(k) => k.addr() as u64 >> 4,
        V::Path(s) => mix(3, long(s.b())), V::Bytes(s) => mix(4, long(s.b())), V::Tuple(t) => t.iter().fold(9, |h, v| mix(h, hash(v, w, all))),
        V::Fn(a, b) => mix(*a as u64 + 10, *b as u64), V::Obj(o) => o.0.as_ptr() as u64 >> 4, V::Fun(f) => f.0.as_ptr() as u64 >> 4, V::List(_) | V::Dict(_) | V::Set(_) => fail!(TypeError, "cannot use '{}' as a {} (unhashable type: '{}')", kind(all), if w == 1 { "set element" } else { "dict key" }, kind(v)), _ => over("such a key"),
    }
}
pub fn same(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Short(..), V::Short(..)) => words(a) == words(b), (V::Str(a), V::Str(b)) => a.0 == b.0 || a.b() == b.b(), (V::Path(a), V::Path(b)) => a.b() == b.b(), (V::Bytes(a), V::Bytes(b)) => a.b() == b.b(),
        (V::None, V::None) => true, (V::List(a), V::List(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same(&a, &b)), (V::Tuple(a), V::Tuple(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same(a, b)),
        (V::Dict(a), V::Dict(b)) => a.n == b.n && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w))),
        (V::Set(a), V::Set(b)) => a.n == b.n && a.iter().all(|(k, _)| b.has(k)),
        (V::Fn(a, x), V::Fn(b, y)) => a == b && x == y, (V::Range(x), V::Range(y)) => { let n = crate::vm::len(a); n == crate::vm::len(b) && (n == 0 || x.0 == y.0 && (n == 1 || x.2 == y.2)) } (V::View(_), V::View(_) | V::Set(_)) | (V::Set(_), V::View(_)) => over("comparing such things"),
        (V::Fun(a), V::Fun(b)) => a.is(b), (V::Class(a), V::Class(b)) => a.is(b), (V::Obj(a), V::Obj(b)) => a.is(b),
        (V::Match(_) | V::File(_) | V::Iter(_) | V::Re(_) | V::Bound(_), V::Match(_) | V::File(_) | V::Iter(_) | V::Re(_) | V::Bound(_)) => over("comparing such things"),
        _ => numbers(a, b) == Some(Some(core::cmp::Ordering::Equal)),
    }
}
#[derive(Clone, Copy)]
pub enum Num { I(i64), F(f64) }
impl Num { pub fn f(self) -> f64 { match self { Num::I(i) => i as f64, Num::F(f) => f } }
}
#[inline(always)]
pub fn num(v: &V) -> Option<Num> { Some(match v { V::Int(i) => Num::I(*i), V::Bool(b) => Num::I(*b as i64), V::Float(f) => Num::F(*f), _ => return None }) }
/// How two numbers compare, exactly; None inside for nan.
fn numbers(a: &V, b: &V) -> Option<Option<core::cmp::Ordering>> {
    Some(match (num(a), num(b)) {
        (Some(Num::I(a)), Some(Num::I(b))) => Some(a.cmp(&b)), (Some(Num::F(a)), Some(Num::F(b))) => a.partial_cmp(&b),
        (Some(Num::I(i)), Some(Num::F(f))) => if i.unsigned_abs() >> 53 > 0 { big::against(a, f) } else { (i as f64).partial_cmp(&f) }, (Some(Num::F(_)), Some(Num::I(_))) => return numbers(b, a).map(|o| o.map(|o| o.reverse())),
        (_, Some(Num::F(f))) if matches!(a, V::Big(_)) => big::against(a, f), (Some(Num::F(f)), _) if matches!(b, V::Big(_)) => big::against(b, f).map(|o| o.reverse()),
        _ => Some(Big::of(a)?.cmp(&Big::of(b)?)),
    })
}
/// Op: what to call it if they can't be compared.
pub fn cmp(a: &V, b: &V, op: &str) -> Option<core::cmp::Ordering> {
    if let (Some(a), Some(b)) = (a.bytes(), b.bytes()) { return Some(a.cmp(b)); }
    match (a, b) {
        (V::Bytes(a), V::Bytes(b)) => Some(a.b().cmp(b.b())), (V::Path(a), V::Path(b)) => Some(a.b().split(|c| *c == b'/').cmp(b.b().split(|c| *c == b'/'))),
        (V::List(a), V::List(b)) => { for (x, y) in a.iter().zip(b.iter()) { if !same(&x, &y) { return cmp(&x, &y, op); } } Some(a.len().cmp(&b.len())) }
        (V::Tuple(a), V::Tuple(b)) => { for (x, y) in a.iter().zip(b.iter()) { if !same(x, y) { return cmp(x, y, op); } } Some(a.len().cmp(&b.len())) }
        _ => numbers(a, b).unwrap_or_else(|| { if let (V::Set(_) | V::View(_), V::Set(_) | V::View(_)) = (a, b) { over("ordering such things") } fail!(TypeError, "'{op}' not supported between instances of '{}' and '{}'", kind(a), kind(b)) }),
    }
}
/// Up to 14 bytes, then 0.
#[inline(always)]
fn few(b: &[u8]) -> [u8; 14] {
    unsafe {
        let (p, n) = (b.as_ptr(), b.len()); let get = |i: usize, k: usize| -> u128 { match k { 8 => ptr::read_unaligned(p.add(i) as *const u64) as u128, 4 => ptr::read_unaligned(p.add(i) as *const u32) as u128, _ => ptr::read_unaligned(p.add(i) as *const u16) as u128 } };
        // Two reads that may overlap cover any length.
        let x = match n { 0 => 0, 1 => *p as u128, 2..4 => get(0, 2) | get(n - 2, 2) << (n - 2) * 8, 4..8 => get(0, 4) | get(n - 4, 4) << (n - 4) * 8, _ => get(0, 8) | get(n - 8, 8) << (n - 8) * 8 };
        let x = x.to_le_bytes(); ptr::read(x.as_ptr() as *const [u8; 14])
    }
}
pub fn s(b: impl AsRef<[u8]>) -> V { let b = b.as_ref(); if b.len() <= 14 { V::Short(b.len() as u8, few(b)) } else { V::Str(Str::new(b)) } }
pub fn list(v: Vec<V>) -> V { V::List(Rc::new(v.into())) }
pub fn tuple(mut v: Vec<V>) -> V { unsafe { let t = Tup::from(v.as_ptr(), v.len()); v.set_len(0); V::Tuple(t) } }
pub fn iter(v: Vec<V>) -> V { V::Iter(Rc::new(It::Own(v.into_iter()))) }
pub fn raw(b: &[u8]) -> V { V::Bytes(Str::new(b)) }

macro_rules! names { ($($n:ident)*) => {
    /// Names with a meaning. An interned name below KNOWN.len() is one of these.
    #[allow(non_camel_case_types)] #[derive(Clone, Copy, PartialEq, Eq, Debug)] #[repr(u16)] pub enum N { $($n),* }
    pub static KNOWN: &[&str] = &[$(stringify!($n)),*];
    static ALL: &[N] = &[$(N::$n),*];
} }
names! { print len open str int float bool list dict set tuple sorted range enumerate zip map filter sum min max any all isinstance abs round repr next iter reversed chr ord hex type_ exit divmod pow bin object frozenset
    __name__ __file__ __init__ replace count index find rfind rindex split rsplit splitlines strip lstrip rstrip startswith endswith join lower upper isdigit isalpha isalnum isspace isupper islower partition rpartition encode decode ljust rjust center zfill title capitalize removeprefix removesuffix format
    append extend insert pop remove sort reverse clear copy keys values items get setdefault update add discard union intersection difference issubset issuperset most_common fromkeys popleft appendleft deque
    read write readlines readline close writelines read_text write_text read_bytes write_bytes exists is_file is_dir name stem suffix parent with_name with_suffix expanduser stat st_size st_mtime iterdir glob parts as_posix joinpath
    group groups groupdict start end span search match_ fullmatch findall finditer sub subn compile escape S DOTALL M MULTILINE I IGNORECASE pattern string
    load loads dump dumps argv stdin stdout stderr environ path getenv listdir getcwd basename dirname isfile isdir getsize getmtime splitext sep Path PurePath Counter defaultdict OrderedDict pi e inf nan sqrt floor ceil radians degrees time perf_counter monotonic median flush gcd
    key encoding errors newline indent ensure_ascii separators sort_keys default flags file maxsplit keepends sys os re json math collections pathlib statistics itertools random mode parents exist_ok tau fabs isnan __slots__ sleep log log2 log10 exp
    BaseException Exception SystemExit KeyboardInterrupt GeneratorExit ArithmeticError ZeroDivisionError OverflowError LookupError IndexError KeyError ValueError UnicodeError TypeError AttributeError NameError UnboundLocalError RuntimeError RecursionError NotImplementedError StopIteration AssertionError OSError IOError EnvironmentError FileNotFoundError FileExistsError PermissionError IsADirectoryError NotADirectoryError EOFError MemoryError JSONDecodeError BrokenPipeError TimeoutError ConnectionError ImportError ModuleNotFoundError SyntaxError UnicodeDecodeError UnicodeEncodeError
    args __class__ __traceback__ __context__ __cause__ errno strerror filename code value msg doc pos lineno colno
}
pub fn known(sym: u32) -> Option<N> { ALL.get(sym as usize).copied() }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Mo { Builtin, Sys, Os, OsPath, Re, Json, Math, Collections, Time, Glob, Pathlib, Statistics, /** A type's own function, as in str.lower */ Of, Environ }
