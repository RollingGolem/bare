// Values, and the names that ours knows.
use crate::prelude::*;
use crate::{over, parse::Def};
use alloc::rc::Rc;
use core::cell::{Cell, UnsafeCell};

/// Shared and changeable. There is one thread, and no reference outlives a call into a script.
pub struct M<T>(UnsafeCell<T>);
impl<T> M<T> { pub fn new(t: T) -> Rc<M<T>> { Rc::new(M(UnsafeCell::new(t))) } #[allow(clippy::mut_from_ref)] pub fn m(&self) -> &mut T { unsafe { &mut *self.0.get() } } }
impl<T> core::ops::Deref for M<T> { type Target = T; fn deref(&self) -> &T { unsafe { &*self.0.get() } } }

/// UTF-8, and how many characters it has once somebody asked.
pub struct Str { pub b: Vec<u8>, n: Cell<usize> }
impl Str {
    pub fn new(b: Vec<u8>) -> Rc<Str> { Rc::new(Str { b, n: Cell::new(usize::MAX) }) }
    pub fn len(&self) -> usize { if self.n.get() == usize::MAX { self.n.set(chars(&self.b)); } self.n.get() }
    pub fn push(&mut self, b: &[u8]) { self.b.extend_from_slice(b); self.n.set(usize::MAX); }
    /// Where a character starts.
    pub fn byte(&self, c: usize) -> usize { let n = self.len(); if n == self.b.len() { return c.min(n); } if c >= n { return self.b.len(); } let mut k = 0; for (i, x) in self.b.iter().enumerate() { if x & 0xC0 != 0x80 { if k == c { return i; } k += 1; } } self.b.len() }
    pub fn char(&self, b: usize) -> usize { if self.len() == self.b.len() { b } else { chars(&self.b[..b]) } }
    pub fn str(&self) -> &str { unsafe { core::str::from_utf8_unchecked(&self.b) } }
}
pub fn chars(b: &[u8]) -> usize { b.iter().map(|x| (x & 0xC0 != 0x80) as usize).sum() }

#[derive(Clone)]
pub enum V {
    Undef, None, Bool(bool), Int(i64), Float(f64), Str(Rc<Str>), Bytes(Rc<Vec<u8>>), List(Rc<M<Vec<V>>>), Tuple(Rc<Vec<V>>), Dict(Rc<M<Dict>>), Set(Rc<M<Dict>>),
    Range(Rc<(i64, i64, i64)>), Fun(Rc<Fun>), Mod(Mo), Fn(Mo, N), Bound(Rc<(V, N)>), Iter(Rc<M<(Vec<V>, usize)>>), View(Rc<(Rc<M<Dict>>, N)>),
    Re(Rc<crate::re::Re>), Match(Rc<crate::re::Match>), Path(Rc<Str>), File(Rc<M<File>>), Stat(i64, f64),
}
pub struct Fun { pub def: Rc<Def>, pub defaults: Vec<V>, pub up: Rc<Frame> }
pub struct Frame { pub v: M<Vec<V>>, pub up: Option<Rc<Frame>> }
impl Frame { pub fn new(n: usize, up: Option<Rc<Frame>>) -> Rc<Frame> { Rc::new(Frame { v: M(UnsafeCell::new(vec![V::Undef; n])), up }) } }
pub enum File { /** Text, where it's read next, and whether it's bytes. */ In(Rc<Str>, usize, bool), Out(Rc<M<Vec<u8>>>, bool), Stdin, Stdout, Stderr }

/// In the order things were put in. Kind: a dict, a Counter, or a defaultdict with what makes its values.
pub struct Dict { pub e: Vec<(u64, V, V)>, table: Vec<u32>, pub n: usize, pub kind: u8, pub make: V }
impl Dict {
    pub fn new() -> Dict { Dict { e: vec![], table: vec![], n: 0, kind: 0, make: V::None } }
    fn at(&self, h: u64, k: &V) -> Result<usize, usize> {
        if self.table.is_empty() { return Err(0); }
        let m = self.table.len() - 1; let mut i = h as usize & m;
        loop { match self.table[i] { 0 => return Err(i), x => { let e = &self.e[x as usize - 1]; if e.0 == h && !matches!(e.1, V::Undef) && same(&e.1, k) { return Ok(x as usize - 1); } } } i = (i + 1) & m; }
    }
    pub fn get(&self, k: &V) -> Option<&V> { let h = hash(k); self.at(h, k).ok().map(|i| &self.e[i].2) }
    pub fn slot(&mut self, k: &V) -> Option<&mut V> { let h = hash(k); match self.at(h, k) { Ok(i) => Some(&mut self.e[i].2), _ => None } }
    pub fn put(&mut self, k: V, v: V) {
        let h = hash(&k);
        match self.at(h, &k) {
            Ok(i) => self.e[i].2 = v,
            Err(mut i) => {
                if (self.e.len() + 1) * 3 > self.table.len() * 2 {
                    self.e.retain(|e| !matches!(e.1, V::Undef));
                    let n = ((self.e.len() + 1) * 3).next_power_of_two().max(8); self.table = vec![0; n];
                    for (j, e) in self.e.iter().enumerate() { let mut i = e.0 as usize & (n - 1); while self.table[i] != 0 { i = (i + 1) & (n - 1); } self.table[i] = j as u32 + 1; }
                    i = h as usize & (n - 1); while self.table[i] != 0 { i = (i + 1) & (n - 1); }
                }
                self.e.push((h, k, v)); self.table[i] = self.e.len() as u32; self.n += 1;
            }
        }
    }
    pub fn take(&mut self, k: &V) -> Option<V> { let h = hash(k); let i = self.at(h, k).ok()?; self.n -= 1; self.e[i].1 = V::Undef; Some(core::mem::replace(&mut self.e[i].2, V::None)) }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&V, &V)> { self.e.iter().filter(|e| !matches!(e.1, V::Undef)).map(|e| (&e.1, &e.2)) }
}
fn mix(h: u64, x: u64) -> u64 { let m = (h ^ x) as u128 * 0x9E37_79B9_7F4A_7C15_F39C_u128; (m >> 64) as u64 ^ m as u64 }
fn bytes(b: &[u8]) -> u64 { let mut h = b.len() as u64; let mut c = b.chunks_exact(8); for x in &mut c { h = mix(h, u64::from_le_bytes(x.try_into().unwrap())); } let mut l = [0; 8]; l[..c.remainder().len()].copy_from_slice(c.remainder()); mix(mix(h, u64::from_le_bytes(l)), 77) }
pub fn hash(v: &V) -> u64 {
    match v {
        V::None => 5, V::Bool(b) => mix(1, *b as u64), V::Int(i) => mix(1, *i as u64),
        V::Float(f) => if *f as i64 as f64 == *f { mix(1, *f as i64 as u64) } else { mix(2, f.to_bits()) },
        V::Str(s) => bytes(&s.b), V::Path(s) => mix(3, bytes(&s.b)), V::Bytes(s) => mix(4, bytes(s)), V::Tuple(t) => t.iter().fold(9, |h, v| mix(h, hash(v))),
        V::Fn(a, b) => mix(*a as u64 + 10, *b as u64), _ => over("such a key"),
    }
}
pub fn same(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Str(a), V::Str(b)) => Rc::ptr_eq(a, b) || a.b == b.b, (V::Path(a), V::Path(b)) => a.b == b.b, (V::Bytes(a), V::Bytes(b)) => a == b,
        (V::None, V::None) => true, (V::List(a), V::List(b)) => all(a, b), (V::Tuple(a), V::Tuple(b)) => all(a, b),
        (V::Dict(a), V::Dict(b)) => a.n == b.n && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w))),
        (V::Set(a), V::Set(b)) => a.n == b.n && a.iter().all(|(k, _)| b.get(k).is_some()),
        (V::Fn(a, x), V::Fn(b, y)) => a == b && x == y, (V::Range(_) | V::View(_), V::Range(_) | V::View(_)) => over("comparing such things"),
        (V::Fun(a), V::Fun(b)) => Rc::ptr_eq(a, b), (V::Match(_) | V::File(_) | V::Iter(_) | V::Re(_) | V::Bound(_), V::Match(_) | V::File(_) | V::Iter(_) | V::Re(_) | V::Bound(_)) => over("comparing such things"),
        _ => match (num(a), num(b)) { (Some(Num::I(a)), Some(Num::I(b))) => a == b, (Some(a), Some(b)) => a.f() == b.f(), _ => false },
    }
}
fn all(a: &[V], b: &[V]) -> bool { a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)) }
#[derive(Clone, Copy)]
pub enum Num { I(i64), F(f64) }
impl Num { pub fn f(self) -> f64 { match self { Num::I(i) => { if i.unsigned_abs() > 1 << 53 { over("a big whole number as a fraction") } i as f64 } Num::F(f) => f } } }
pub fn num(v: &V) -> Option<Num> { Some(match v { V::Int(i) => Num::I(*i), V::Bool(b) => Num::I(*b as i64), V::Float(f) => Num::F(*f), _ => return None }) }
pub fn cmp(a: &V, b: &V) -> Option<core::cmp::Ordering> {
    let list = |a: &[V], b: &[V]| { for (x, y) in a.iter().zip(b) { if !same(x, y) { return cmp(x, y); } } Some(a.len().cmp(&b.len())) };
    match (a, b) {
        (V::Str(a), V::Str(b)) => Some(a.b.cmp(&b.b)), (V::Bytes(a), V::Bytes(b)) => Some(a.cmp(b)), (V::Path(a), V::Path(b)) => Some(a.b.split(|c| *c == b'/').cmp(b.b.split(|c| *c == b'/'))),
        (V::List(a), V::List(b)) => list(a, b), (V::Tuple(a), V::Tuple(b)) => list(a, b),
        _ => match (num(a), num(b)) { (Some(Num::I(a)), Some(Num::I(b))) => Some(a.cmp(&b)), (Some(a), Some(b)) => a.f().partial_cmp(&b.f()), _ => over("ordering such things") },
    }
}
pub fn s(b: impl Into<Vec<u8>>) -> V { V::Str(Str::new(b.into())) }
pub fn list(v: Vec<V>) -> V { V::List(M::new(v)) }
pub fn tuple(v: Vec<V>) -> V { V::Tuple(Rc::new(v)) }
pub fn iter(v: Vec<V>) -> V { V::Iter(M::new((v, 0))) }

macro_rules! names { ($($n:ident)*) => {
    /// Names with a meaning. An interned name below KNOWN.len() is one of these.
    #[allow(non_camel_case_types)] #[derive(Clone, Copy, PartialEq, Eq, Debug)] #[repr(u32)] pub enum N { $($n),* }
    pub static KNOWN: &[&str] = &[$(stringify!($n)),*];
    static ALL: &[N] = &[$(N::$n),*];
} }
names! { print len open str int float bool list dict set tuple sorted range enumerate zip map filter sum min max any all isinstance abs round repr next iter reversed chr ord hex type_ exit frozenset
    True_ __name__ __file__ replace count index find rfind rindex split rsplit splitlines strip lstrip rstrip startswith endswith join lower upper isdigit isalpha isalnum isspace isupper islower partition rpartition encode decode ljust rjust center zfill title capitalize removeprefix removesuffix format
    append extend insert pop remove sort reverse clear copy keys values items get setdefault update add discard union intersection difference issubset issuperset most_common fromkeys
    read write readlines readline close writelines read_text write_text read_bytes write_bytes exists is_file is_dir name stem suffix parent with_name with_suffix expanduser stat st_size st_mtime iterdir glob parts as_posix joinpath
    group groups groupdict start end span search match_ fullmatch findall finditer sub subn compile escape S DOTALL M MULTILINE I IGNORECASE pattern string
    load loads dump dumps argv stdin stdout stderr environ path getenv listdir getcwd basename dirname isfile isdir getsize getmtime splitext sep Path PurePath Counter defaultdict OrderedDict pi e inf nan sqrt floor ceil radians degrees time median flush
    key encoding errors newline indent ensure_ascii separators sort_keys default flags file maxsplit keepends sys os re json math collections glob_ pathlib statistics itertools random string_ mode parents exist_ok islice tau fabs isnan
}
pub fn known(sym: u32) -> Option<N> { ALL.get(sym as usize).copied() }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mo { Builtin, Sys, Os, OsPath, Re, Json, Math, Collections, Time, Glob, Pathlib, Statistics, /** A type's own function, as in str.lower */ Of, Environ }
