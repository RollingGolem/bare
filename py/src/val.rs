// Values, and the names that ours knows.
use crate::err::Py;
use crate::prelude::*;
use crate::{big::{self, Big}, code::Code, err::{fail, kind}, iter::It, over};
use core::{cell::{Cell, RefCell, Ref, RefMut}, ptr};

mod block;
use block::Block;
pub type Rc<T> = Block<T, ()>;
pub const BODY: usize = Rc::<Fun>::BODY;
const _: () = {
    assert!(size_of::<V>() == 16 && align_of::<V>() == 8 && BODY == 8);
    assert!(Rc::<Cell<V>>::BODY == BODY && Block::<Body, Cell<V>>::BODY == BODY);
};
#[inline(always)]
fn retain(n: &Cell<u32>) { n.set(n.get().checked_add(1).unwrap_or_else(|| over("too many references"))); }

#[repr(transparent)]
pub struct Shared<T>(Rc<RefCell<T>>);
impl<T> Clone for Shared<T> { fn clone(&self) -> Self { Self(self.0.clone()) } }
impl<T> Shared<T> {
    pub fn new(v: T) -> Self { Self(Rc::new(RefCell::new(v))) }
    pub fn is(&self, other: &Self) -> bool { self.0.is(&other.0) }
    pub fn r(&self) -> Ref<'_, T> { self.0.borrow() }
    pub fn m(&self) -> RefMut<'_, T> { self.0.borrow_mut() }
}
impl Shared<List> {
    // Ask RefCell for the data location. Its private layout is not an ABI.
    pub fn offset() -> i32 {
        let cell = RefCell::new(List::new());
        (Rc::<RefCell<List>>::BODY + cell.as_ptr().addr() - ptr::from_ref(&cell).addr()) as i32
    }
    pub fn kind(&self) -> u8 { self.r().kind() }
    pub fn len(&self) -> usize { self.r().len() }
    pub fn at(&self, i: usize) -> V { self.r().at(i) }
    pub fn all(&self) -> Vec<V> { self.r().all() }
    pub fn part(&self, a: usize, b: usize) -> List { self.r().part(a, b) }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = V> + ExactSizeIterator + '_ { (0..self.len()).map(|i| self.at(i)) }
}

#[derive(Clone)]
#[repr(transparent)]
pub struct Str(Block<Bytes, u8>);
struct Bytes { len: u32, chars: Cell<u32> }
impl Str {
    fn block(len: usize, cap: usize, byte: impl FnMut(usize) -> u8) -> Self {
        if cap >= u32::MAX as usize { over("a huge text") }
        Self(Block::with_tail(Bytes { len: len as u32, chars: Cell::new(u32::MAX) }, cap, byte))
    }
    pub fn new(b: &[u8]) -> Self { Self::block(b.len(), b.len(), |i| b[i]) }
    pub fn cat(a: &[u8], b: &[u8]) -> Self { Self::join(a, b, a.len() + b.len()) }
    fn join(a: &[u8], b: &[u8], cap: usize) -> Self {
        let mut value = Self::block(a.len() + b.len(), cap, |_| 0);
        let (_, bytes) = value.0.unique().unwrap();
        bytes[..a.len()].copy_from_slice(a);
        bytes[a.len()..a.len()+b.len()].copy_from_slice(b);
        value
    }
    pub fn read(fd: i32, n: usize) -> Option<Self> {
        if n >= u32::MAX as usize - 16 { over("a huge text") }
        let mut value = Self::block(0, n + 16, |_| 0);
        loop {
            let (meta, bytes) = value.0.unique().unwrap();
            let start = meta.len as usize;
            if start == bytes.len() {
                if start >= u32::MAX as usize - 1 { over("a huge text") }
                value = Self::join(bytes, &[], (start * 2).min(u32::MAX as usize - 1));
                continue;
            }
            let n = bare::fs::read_some(fd, None, &mut bytes[start..]).ok()?;
            if n == 0 { return Some(value); }
            meta.len += n as u32;
        }
    }
    pub fn b(&self) -> &[u8] { &self.0.items()[..self.0.value().len as usize] }
    pub fn t(&self) -> Text<'_> { Text { b: self.b(), n: Some(&self.0.value().chars) } }
    pub fn push(&mut self, b: &[u8]) {
        if let Some((meta, bytes)) = self.0.unique() {
            let at = meta.len as usize;
            if let Some(dst) = bytes.get_mut(at..at + b.len()) {
                dst.copy_from_slice(b);
                meta.len += b.len() as u32;
                meta.chars.set(u32::MAX);
                return;
            }
        }
        let n = self.b().len() + b.len();
        *self = Self::join(self.b(), b, n.next_power_of_two().min(u32::MAX as usize - 1).max(n));
    }
}

#[derive(Clone)]
#[repr(transparent)]
pub struct Tup(Block<(), V>);
const _: () = assert!(Block::<(), V>::START == 8);
impl Tup {
    pub fn from_slots(values: &[crate::vm::Slot]) -> Self {
        Self(Block::with_tail((), values.len(), |i| values[i].take()))
    }
    pub fn take(values: &mut [V]) -> Self {
        Self(Block::with_tail((), values.len(), |i| core::mem::replace(&mut values[i], V::Undef)))
    }
}
impl core::ops::Deref for Tup { type Target = [V]; fn deref(&self) -> &[V] { self.0.items() } }
/// A look at text, short or long.
#[derive(Clone, Copy)]
pub struct Text<'a> { pub b: &'a [u8], n: Option<&'a Cell<u32>> }
impl<'a> Text<'a> {
    pub fn len(&self) -> usize { match self.n { None => chars(self.b), Some(n) => { if n.get() == u32::MAX { n.set(chars(self.b) as u32); } n.get() as usize } } }
    /// Where a character starts.
    pub fn byte(&self, c: usize) -> usize { let n = self.len(); if n == self.b.len() { return c.min(n); } if c >= n { return self.b.len(); } let mut k = 0; for (i, x) in self.b.iter().enumerate() { if x & 0xC0 != 0x80 { if k == c { return i; } k += 1; } } self.b.len() }
    pub fn char(&self, b: usize) -> usize { if self.len() == self.b.len() { b } else { chars(&self.b[..b]) } }
    pub fn str(&self) -> &'a str { core::str::from_utf8(self.b).unwrap_or_else(|_| over("invalid text")) }
}
impl<'a> From<&'a [u8]> for Text<'a> { fn from(b: &'a [u8]) -> Text<'a> { Text { b, n: None } } }
pub fn chars(b: &[u8]) -> usize { if b.is_ascii() { b.len() } else { b.iter().map(|x| (x & 0xC0 != 0x80) as usize).sum() } }

/// What the JIT counts on: the tag is the first byte, a Bool the second, numbers and pointers are at 8, Undef is 0,
/// and what comes before Str holds no memory.
#[derive(Clone)]
#[repr(u8)]
pub enum V {
    Undef = 0, None, Bool(bool), Int(i64), Float(f64), /** Up to 14 bytes, the rest of them 0. Text is long only if it has to be. */ Short(u8, [u8; 14]), Mod(Mo), Fn(Mo, N),
    Str(Str), List(Shared<List>), Tuple(Tup), Dict(Shared<Dict>), Set(Shared<Dict>), Range(Rc<(i64, i64, i64)>), Fun(Rc<Fun>), Iter(Shared<It>), View(Rc<(Shared<Dict>, N)>), Bytes(Str), Path(Str), File(Shared<File>),
    Bound(Rc<(V, u32)>), Re(Rc<crate::re::Re>), Match(Rc<crate::re::Match>), Stat(Rc<(i64, f64)>), /** A variable that inner functions share. */ Cell(Rc<Cell<V>>), Class(Rc<Class>), Obj(Obj), /** A whole number that needs more than 64 bits. */ Big(Rc<Big>),
}
pub const HEAP: u8 = 8;
impl V {
    #[inline(always)]
    pub fn copied(&self) -> V {
        match *self {
            V::Int(x) => V::Int(x), V::Float(x) => V::Float(x),
            V::Bool(x) => V::Bool(x), V::None => V::None, V::Undef => V::Undef,
            V::Short(n, text) => V::Short(n, text),
            V::Dict(ref d) => V::Dict(d.clone()), V::List(ref l) => V::List(l.clone()),
            V::Tuple(ref t) => V::Tuple(t.clone()), V::Str(ref s) => V::Str(s.clone()),
            _ => self.clone(),
        }
    }
    #[inline(always)]
    pub fn discard(self) { if self.tag() < HEAP { core::mem::forget(self); } }
    #[inline(always)] pub fn tag(&self) -> u8 {
        match self {
            Self::Undef => 0, Self::None => 1, Self::Bool(..) => 2, Self::Int(..) => 3,
            Self::Float(..) => 4, Self::Short(..) => 5, Self::Mod(..) => 6, Self::Fn(..) => 7,
            Self::Str(..) => 8, Self::List(..) => 9, Self::Tuple(..) => 10, Self::Dict(..) => 11,
            Self::Set(..) => 12, Self::Range(..) => 13, Self::Fun(..) => 14, Self::Iter(..) => 15,
            Self::View(..) => 16, Self::Bytes(..) => 17, Self::Path(..) => 18, Self::File(..) => 19,
            Self::Bound(..) => 20, Self::Re(..) => 21, Self::Match(..) => 22, Self::Stat(..) => 23,
            Self::Cell(..) => 24, Self::Class(..) => 25, Self::Obj(..) => 26, Self::Big(..) => 27,
        }
    }
    pub fn text(&self) -> Option<Text<'_>> { match self { V::Short(n, b) => Some(Text { b: &b[..*n as usize], n: None }), V::Str(s) => Some(s.t()), _ => None } }
    pub fn bytes(&self) -> Option<&[u8]> { self.text().map(|t| t.b) }
}

pub struct Fun {
    pub code: &'static Code, pub defaults: Vec<V>, pub free: Box<[V]>,
    // Stable for the JIT regardless of Rust's Vec and slice layouts.
    pub outer: *const V,
}
impl Fun {
    pub fn new(code: &'static Code, defaults: Vec<V>, free: Box<[V]>) -> Self {
        Self { code, defaults, outer: free.as_ptr(), free }
    }
}
pub enum File { /** Text, where it's read next, and whether it's bytes (1) or else certainly text (2). */ In(Str, usize, u8), /** A big one, read bit by bit. */ Big(Box<crate::files::Big>), Out(usize, bool), Shut, Stdin, Stdout, Stderr }
/// Objects keep their fields in the order of a list that all of a class share.
pub struct Class { pub name: u32, pub own: Vec<(u32, V)>, pub base: Option<Rc<Class>>, pub fields: RefCell<Vec<u32>>, /** Whether it's a kind of exception. */ pub exc: bool }
/// Known fields live beside the class pointer. Only fields discovered
/// after this object was constructed need separate storage.
#[repr(C)]
pub struct Body { pub class: Rc<Class>, pub extra: Cell<Option<Box<Extra>>> }
#[repr(C)]
pub struct Extra { pub len: u32, pub p: *const Cell<V>, slots: Vec<Cell<V>> }
#[derive(Clone)]
#[repr(transparent)]
pub struct Obj(Block<Body, Cell<V>>);
impl Obj {
    pub const START: usize = Block::<Body, Cell<V>>::START;
    pub fn new(class: Rc<Class>) -> Self {
        let len = class.fields.borrow().len();
        Self(Block::with_tail(Body { class, extra: Cell::new(None) }, len, |_| Cell::new(V::Undef)))
    }
    pub fn is(&self, other: &Self) -> bool { self.addr() == other.addr() }
    pub fn addr(&self) -> usize { self.0.addr() }
    pub fn at(&self, i: usize) -> Option<V> {
        let slots = self.0.items();
        if let Some(slot) = slots.get(i) { return copy(slot); }
        let more = self.extra.take()?;
        let value = more.slots.get(i - slots.len()).and_then(copy);
        self.extra.set(Some(more));
        value
    }
    pub fn set(&self, i: usize, v: V) {
        let slots = self.0.items();
        if let Some(slot) = slots.get(i) { slot.set(v); return; }
        let mut more = self.extra.take().unwrap_or_else(|| Box::new(Extra { len: 0, p: ptr::null(), slots: vec![] }));
        if i >= more.len as usize {
            more.len = (i + 1).try_into().unwrap_or_else(|_| over("too many fields"));
            more.slots.resize_with(i + 1 - slots.len(), || Cell::new(V::Undef));
            // Generated loads use the original index, after both bounds checks.
            more.p = more.slots.as_ptr().wrapping_sub(slots.len());
        }
        more.slots[i - slots.len()].set(v);
        self.extra.set(Some(more));
    }
}
pub fn copy(slot: &Cell<V>) -> Option<V> {
    let v = slot.replace(V::Undef);
    if matches!(v, V::Undef) { return None; }
    let r = v.copied();
    core::mem::forget(slot.replace(v));
    Some(r)
}
impl core::ops::Deref for Obj { type Target = Body; fn deref(&self) -> &Body { self.0.value() } }
impl Class { pub fn find(&self, n: u32) -> Option<&V> { self.own.iter().find(|x| x.0 == n).map(|x| &x.1).or_else(|| self.base.as_ref().and_then(|b| b.find(n))) } }

mod list;
pub use list::{List, ANY, INT, FLOAT, BOOL};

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
    fn at(&self, k: &V) -> Py<Option<usize>> {
        let w = self.w as usize;
        if self.table.is_empty() { if !plain_key(k) { hash(k, self.w, k)?; } return Ok((0..self.places()).find(|i| is_key(&self.e[i * w], k))); }
        let h = hash(k, self.w, k)?; let m = self.table.len() - 1; let mut i = h as usize & m; let top = (h >> 32) as u32 & !(m as u32);
        loop { let x = self.table[i]; if x == 0 { return Ok(None); } if (x ^ top) & !(m as u32) == 0 { let j = (x & m as u32) as usize; if j > 0 && is_key(&self.e[(j - 1) * w], k) { return Ok(Some(j - 1)); } } i = (i + 1) & m; }
    }
    pub fn get(&self, k: &V) -> Py<Option<&V>> { Ok(self.at(k)?.map(|i| &self.e[i * 2 + 1])) }
    pub fn has(&self, k: &V) -> Py<bool> { Ok(self.at(k)?.is_some()) }
    pub fn slot(&mut self, k: &V) -> Py<Option<&mut V>> { Ok(self.at(k)?.map(|i| &mut self.e[i * 2 + 1])) }
    /// Never full: places fill at most two thirds, so that one more than all of them still fits their bits.
    fn index(&mut self, n: usize) -> Py<()> {
        let n = (n * 3 / 2 + 2).next_power_of_two(); let m = n - 1; self.table.clear(); self.table.resize(n, 0); let w = self.w as usize;
        for j in 0..self.places() { let h = hash(&self.e[j * w], self.w, &self.e[j * w])?; let mut i = h as usize & m; while self.table[i] != 0 { i = (i + 1) & m; } self.table[i] = (h >> 32) as u32 & !(m as u32) | (j as u32 + 1); }
        Ok(())
    }
    fn add(&mut self, k: V) -> Py<()> {
        let w = self.w as usize;
        if self.e.len() + w > self.e.capacity() { let n = self.places(); if self.n as usize * 4 < n * 3 { self.pack()?; } else { self.e.reserve_exact(if n == 0 { 4 } else { (n / 2).max(4) } * w); } }
        let n = self.places() + 1;
        if n > FEW { if self.table.is_empty() || n * 3 > self.table.len() * 2 { self.e.push(k); if w == 2 { self.e.push(V::Undef); } self.index(n * 4 / 3)?; self.n += 1; return Ok(()); }
            let h = hash(&k, self.w, &k)?; let m = self.table.len() - 1; let mut i = h as usize & m; while self.table[i] != 0 { i = (i + 1) & m; } self.table[i] = (h >> 32) as u32 & !(m as u32) | n as u32; }
        self.e.push(k); if w == 2 { self.e.push(V::Undef); } self.n += 1;
        Ok(())
    }
    /// Without the holes that removing left.
    fn pack(&mut self) -> Py<()> { let w = self.w as usize; let mut j = 0; for i in 0..self.places() { if !matches!(self.e[i * w], V::Undef) { if i != j { for x in 0..w { self.e.swap(i * w + x, j * w + x); } } j += 1; } } self.e.truncate(j * w); if !self.table.is_empty() { self.index(j + 1)?; } Ok(()) }
    pub fn put(&mut self, k: V, v: V) -> Py<()> { match self.at(&k)? { Some(i) => { core::mem::replace(&mut self.e[i * 2 + 1], v).discard(); k.discard(); }, None => { if !plain_key(&k) { hash(&k, self.w, &k)?; } self.add(k)?; *self.e.last_mut().unwrap() = v; } } Ok(()) }
    /// Into a set.
    pub fn join(&mut self, k: V) -> Py<()> { if !self.has(&k)? { if !plain_key(&k) { hash(&k, self.w, &k)?; } self.add(k)?; } Ok(()) }
    pub fn take(&mut self, k: &V) -> Py<Option<V>> { let Some(j) = self.at(k)? else { return Ok(None) }; let i = j * self.w as usize; self.n -= 1; self.e[i] = V::Undef; Ok(Some(if self.w == 2 { core::mem::replace(&mut self.e[i + 1], V::None) } else { V::None })) }
    /// The key and value at a place or after it, and the next place.
    pub fn next(&self, mut i: usize) -> Option<(usize, &V, &V)> { let w = self.w as usize; while i * w < self.e.len() { let k = &self.e[i * w]; i += 1; if !matches!(k, V::Undef) { return Some((i, k, &self.e[i * w - 1])); } } None }
    pub fn iter(&self) -> impl Iterator<Item = (&V, &V)> { let mut i = 0; core::iter::from_fn(move || { let (n, k, v) = self.next(i)?; i = n; Some((k, v)) }) }
    pub fn fit(&mut self) { self.e.shrink_to_fit(); }
    pub fn clear(&mut self) { self.e.clear(); self.table.clear(); self.n = 0; }
}
fn plain_key(k: &V) -> bool { matches!(k, V::Short(..) | V::Int(_) | V::Str(_)) }
#[inline(always)]
pub fn words(v: &V) -> [u64; 2] {
    let V::Short(n, bytes) = v else { over("expected short text") };
    let a = u64::from_le_bytes(*bytes.first_chunk().unwrap());
    let b = u64::from_le_bytes(*bytes.last_chunk().unwrap());
    [(a << 16) | (*n as u64) << 8 | 5, b]
}
#[inline(always)]
fn is_key(a: &V, b: &V) -> bool { match (a, b) { (V::Short(i, a), V::Short(j, b)) => i == j && a == b, (V::Int(a), V::Int(b)) => a == b, (V::Str(a), V::Str(b)) => a.b() == b.b(), (V::Undef, _) | (V::Short(..), _) | (_, V::Short(..)) => false, _ => same(a, b) } }
#[inline(always)]
fn mix(h: u64, x: u64) -> u64 { let m = (h ^ x) as u128 * 0x9E37_79B9_7F4A_7C15_F39C_u128; (m >> 64) as u64 ^ m as u64 }
fn long(b: &[u8]) -> u64 { let mut h = b.len() as u64; let mut c = b.chunks_exact(8); for x in &mut c { h = mix(h, u64::from_le_bytes(x.try_into().unwrap())); } let mut l = [0; 8]; l[..c.remainder().len()].copy_from_slice(c.remainder()); mix(mix(h, u64::from_le_bytes(l)), 77) }
// Fibonacci hashing spreads consecutive and power-of-two spaced integers.
// Equal bool, integer and floating-point keys must share the same hash.
#[inline(always)]
fn integer(i: i64) -> u64 { (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(16) }
/// For a set (w is 1) or a dict, as a part of `all`.
pub fn hash(v: &V, w: u8, all: &V) -> Py<u64> {
    Ok(match v {
        V::Short(..) => { let [a, b] = words(v); mix(mix(a, 0x5bd1e995), b) } V::Int(i) => integer(*i), V::Str(s) => long(s.b()),
        V::None => 5, V::Bool(b) => integer(*b as i64),
        V::Float(f) => if f.abs() < 9e18 && *f as i64 as f64 == *f { integer(*f as i64) } else if f.abs() >= 9e18 && f.is_finite() { let i = Big::from_f(*f).v(); hash(&i, w, all)? } else { mix(2, f.to_bits()) }, V::Big(b) => b.hash(), V::Class(k) => k.addr() as u64 >> 4,
        V::Path(s) => mix(3, long(s.b())), V::Bytes(s) => mix(4, long(s.b())), V::Tuple(t) => t.iter().try_fold(9, |h, v| Ok(mix(h, hash(v, w, all)?)))?,
        V::Fn(a, b) => mix(*a as u64 + 10, *b as u64), V::Obj(o) => o.addr() as u64 >> 4, V::Fun(f) => f.addr() as u64 >> 4, V::List(_) | V::Dict(_) | V::Set(_) => fail!(TypeError, "cannot use '{}' as a {} (unhashable type: '{}')", kind(all), if w == 1 { "set element" } else { "dict key" }, kind(v)), _ => over("such a key"),
    })
}
pub fn same(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Short(i, a), V::Short(j, b)) => i == j && a == b, (V::Str(a), V::Str(b)) => a.0.is(&b.0) || a.b() == b.b(), (V::Path(a), V::Path(b)) => a.b() == b.b(), (V::Bytes(a), V::Bytes(b)) => a.b() == b.b(),
        (V::None, V::None) => true, (V::List(a), V::List(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same(&a, &b)), (V::Tuple(a), V::Tuple(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same(a, b)),
        (V::Dict(a), V::Dict(b)) => { let (a, b) = (a.r(), b.r()); a.n == b.n && a.iter().all(|(k, v)| b.get(k).unwrap().is_some_and(|w| same(v, w))) },
        (V::Set(a), V::Set(b)) => { let (a, b) = (a.r(), b.r()); a.n == b.n && a.iter().all(|(k, _)| b.has(k).unwrap()) },
        (V::Fn(a, x), V::Fn(b, y)) => a == b && x == y, (V::Range(x), V::Range(y)) => { let n = crate::vm::len(a).unwrap(); n == crate::vm::len(b).unwrap() && (n == 0 || x.0 == y.0 && (n == 1 || x.2 == y.2)) } (V::View(_), V::View(_) | V::Set(_)) | (V::Set(_), V::View(_)) => over("comparing such things"),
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
pub fn cmp(a: &V, b: &V, op: &str) -> Py<Option<core::cmp::Ordering>> {
    if let (Some(a), Some(b)) = (a.bytes(), b.bytes()) { return Ok(Some(a.cmp(b))); }
    Ok(match (a, b) {
        (V::Bytes(a), V::Bytes(b)) => Some(a.b().cmp(b.b())), (V::Path(a), V::Path(b)) => Some(a.b().split(|c| *c == b'/').cmp(b.b().split(|c| *c == b'/'))),
        (V::List(a), V::List(b)) => { for (x, y) in a.iter().zip(b.iter()) { if !same(&x, &y) { return cmp(&x, &y, op); } } Some(a.len().cmp(&b.len())) }
        (V::Tuple(a), V::Tuple(b)) => { for (x, y) in a.iter().zip(b.iter()) { if !same(x, y) { return cmp(x, y, op); } } Some(a.len().cmp(&b.len())) }
        _ => if let Some(v) = numbers(a, b) { v } else { if let (V::Set(_) | V::View(_), V::Set(_) | V::View(_)) = (a, b) { over("ordering such things") } fail!(TypeError, "'{op}' not supported between instances of '{}' and '{}'", kind(a), kind(b)) },
    })
}
/// Up to 14 bytes, then 0.
#[inline(always)]
fn few(b: &[u8]) -> [u8; 14] {
    let n = b.len();
    macro_rules! pair {
        ($t:ty, $width:expr) => {{
            let a = <$t>::from_le_bytes(*b.first_chunk().unwrap()) as u128;
            let z = <$t>::from_le_bytes(*b.last_chunk().unwrap()) as u128;
            a | z << (n - $width) * 8
        }}
    }
    let value = match n {
        0 => 0, 1 => b[0] as u128, 2..4 => pair!(u16, 2), 4..8 => pair!(u32, 4), _ => pair!(u64, 8),
    };
    *value.to_le_bytes().first_chunk().unwrap()
}
#[inline(always)]
pub fn s(b: impl AsRef<[u8]>) -> V { let b = b.as_ref(); if b.len() <= 14 { V::Short(b.len() as u8, few(b)) } else { V::Str(Str::new(b)) } }
pub fn list(v: Vec<V>) -> V { V::List(Shared::new(v.into())) }
pub fn tuple(mut v: Vec<V>) -> V { V::Tuple(Tup::take(&mut v)) }
pub fn iter(v: Vec<V>) -> V { V::Iter(Shared::new(It::Own(v.into_iter()))) }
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

/// Stop comparing after the first exception. Rust's slice sort must finish
/// restoring ownership of its elements before we return to the VM.
pub fn sort<T>(v: &mut [T], mut compare: impl FnMut(&T, &T) -> Py<core::cmp::Ordering>) -> Py<()> {
    let mut status = Ok(());
    v.sort_by(|a, b| {
        if status.is_ok() {
            match compare(a, b) {
                Ok(order) => return order,
                Err(e) => status = Err(e),
            }
        }
        core::cmp::Ordering::Equal
    });
    status
}
