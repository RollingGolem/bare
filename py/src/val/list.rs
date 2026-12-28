use super::{V, over};
use alloc::vec::Vec;
use core::{mem::offset_of, ptr};

pub const ANY: u8 = 0; pub const INT: u8 = 1; pub const FLOAT: u8 = 2; pub const BOOL: u8 = 3; const EMPTY: u8 = 4;
/// The JIT needs fixed offsets and a 32-bit length. Keep the parts of one Vec,
/// with the element type given by kind. Only this module constructs its header.
#[repr(C)]
pub struct List { kind: u8, len: u32, cap: u32, p: *mut u8 }
const _: () = {
    assert!(offset_of!(List, kind) == 0 && offset_of!(List, len) == 4);
    assert!(offset_of!(List, cap) == 8 && offset_of!(List, p) == 16);
};
trait Item { const KIND: u8; }
impl Item for V { const KIND: u8 = ANY; }
impl Item for i64 { const KIND: u8 = INT; }
impl Item for f64 { const KIND: u8 = FLOAT; }
impl Item for u8 { const KIND: u8 = BOOL; }

macro_rules! with_vec {
    ($list:expr, |$v:ident| $body:expr) => {
        match $list.kind {
            INT => $list.edit(|$v: &mut Vec<i64>| $body),
            FLOAT => $list.edit(|$v: &mut Vec<f64>| $body),
            BOOL => $list.edit(|$v: &mut Vec<u8>| $body),
            ANY => $list.edit(|$v: &mut Vec<V>| $body),
            _ => (),
        }
    }
}
macro_rules! with_item {
    ($list:expr, $value:expr, |$v:ident, $x:ident| $body:expr) => {
        match $value {
            V::Int($x) if $list.accepts(INT) => $list.edit(|$v: &mut Vec<i64>| $body),
            V::Float($x) if $list.accepts(FLOAT) => $list.edit(|$v: &mut Vec<f64>| $body),
            V::Bool(b) if $list.accepts(BOOL) => { let $x = b as u8; $list.edit(|$v: &mut Vec<u8>| $body) }
            $x => { $list.any(); $list.edit(|$v: &mut Vec<V>| $body) }
        }
    }
}
impl List {
    pub fn new() -> Self { Self { kind: EMPTY, len: 0, cap: 0, p: ptr::null_mut() } }
    pub fn kind(&self) -> u8 { self.kind }
    pub fn len(&self) -> usize { self.len as usize }
    fn pack<T: Item>(values: Vec<T>) -> Self {
        if values.capacity() > u32::MAX as usize { over("a huge list") }
        let (p, len, cap) = values.into_raw_parts();
        Self { kind: T::KIND, len: len as u32, cap: cap as u32, p: p.cast() }
    }
    fn take<T: Item>(&mut self) -> Vec<T> {
        if self.kind == EMPTY { return Vec::new(); }
        assert_eq!(self.kind, T::KIND);
        let p = self.p;
        let (len, cap) = (self.len(), self.cap as usize);
        self.kind = EMPTY;
        self.len = 0;
        self.cap = 0;
        self.p = ptr::null_mut();
        // pack transferred this allocation. JIT pushes initialize one slot up to cap.
        unsafe { Vec::from_raw_parts(p.cast(), len, cap) }
    }
    #[inline(always)]
    fn edit<T: Item, R>(&mut self, f: impl FnOnce(&mut Vec<T>) -> R) -> R {
        let mut data = self.take();
        let r = f(&mut data);
        *self = Self::pack(data);
        r
    }
    #[inline(always)]
    fn view<T: Item>(&self) -> &[T] {
        assert_eq!(self.kind, T::KIND);
        // The typed Vec stays owned and borrowed through self.
        unsafe { core::slice::from_raw_parts(self.p.cast(), self.len()) }
    }
    #[inline(always)]
    fn accepts(&mut self, kind: u8) -> bool {
        if self.kind == kind || self.kind == EMPTY { return true; }
        if self.len != 0 { return false; }
        self.clear();
        true
    }
    fn any(&mut self) {
        if !matches!(self.kind, ANY | EMPTY) { *self = Self::pack(self.all()); }
    }
    pub fn reserve(&mut self, to: usize) {
        if to <= self.cap as usize { return; }
        if to > u32::MAX as usize { over("a huge list") }
        with_vec!(self, |v| v.reserve_exact(to - v.len()));
    }
    #[inline(always)]
    pub fn at(&self, i: usize) -> V {
        match self.kind {
            ANY => self.view::<V>()[i].clone(),
            INT => V::Int(self.view()[i]),
            FLOAT => V::Float(self.view()[i]),
            BOOL => V::Bool(self.view::<u8>()[i] != 0),
            _ => over("empty list index"),
        }
    }
    pub fn set(&mut self, i: usize, value: V) { with_item!(self, value, |v, x| v[i] = x); }
    pub fn push(&mut self, value: V) { with_item!(self, value, |v, x| v.push(x)); }
    pub fn insert(&mut self, i: usize, value: V) { with_item!(self, value, |v, x| v.insert(i, x)); }
    pub fn pop(&mut self, i: usize) -> V {
        match self.kind {
            INT => V::Int(self.edit(|v| v.remove(i))),
            FLOAT => V::Float(self.edit(|v| v.remove(i))),
            BOOL => V::Bool(self.edit(|v: &mut Vec<u8>| v.remove(i)) != 0),
            ANY => self.edit(|v| v.remove(i)),
            _ => over("empty list index"),
        }
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = V> + ExactSizeIterator + '_ { (0..self.len()).map(|i| self.at(i)) }
    pub fn clear(&mut self) { *self = Self::new(); }
    pub fn part(&self, a: usize, b: usize) -> List {
        if b <= a { return Self::new(); }
        match self.kind {
            INT => Self::pack(self.view::<i64>()[a..b].to_vec()),
            FLOAT => Self::pack(self.view::<f64>()[a..b].to_vec()),
            BOOL => Self::pack(self.view::<u8>()[a..b].to_vec()),
            _ => Self::pack(self.view::<V>()[a..b].to_vec()),
        }
    }
    pub fn add(&mut self, o: &List) {
        if o.len == 0 { return; }
        if self.len == 0 { *self = o.part(0, o.len()); }
        else if self.kind == o.kind { with_vec!(self, |v| v.extend_from_slice(o.view())); }
        else { self.any(); self.edit(|v: &mut Vec<V>| v.extend(o.iter())); }
    }
    pub fn fill(&mut self, value: V, n: usize) { with_item!(self, value, |v, x| v.resize(n, x)); }
    pub fn ints(&mut self) -> Option<&mut [i64]> {
        if self.kind != INT { return None; }
        // Same as view, with exclusive access for sorting.
        Some(unsafe { core::slice::from_raw_parts_mut(self.p.cast(), self.len()) })
    }
    pub fn floats(&self) -> Option<&[f64]> { (self.kind == FLOAT).then(|| self.view()) }
    pub fn bools(&self) -> Option<&[u8]> { (self.kind == BOOL).then(|| self.view()) }
    pub fn all(&self) -> Vec<V> { self.iter().collect() }
    pub fn fit(&mut self) { with_vec!(self, |v| v.shrink_to_fit()); }
}
impl Drop for List {
    fn drop(&mut self) {
        match self.kind {
            INT => drop(self.take::<i64>()),
            FLOAT => drop(self.take::<f64>()),
            BOOL => drop(self.take::<u8>()),
            ANY => drop(self.take::<V>()),
            _ => (),
        }
    }
}
impl From<Vec<V>> for List {
    fn from(v: Vec<V>) -> List {
        match v.first() {
            Some(V::Int(_)) if v.iter().all(|x| matches!(x, V::Int(_))) => Self::pack(v.into_iter().map(|x| if let V::Int(i) = x { i } else { unreachable!() }).collect()),
            Some(V::Float(_)) if v.iter().all(|x| matches!(x, V::Float(_))) => Self::pack(v.into_iter().map(|x| if let V::Float(f) = x { f } else { unreachable!() }).collect()),
            Some(V::Bool(_)) if v.iter().all(|x| matches!(x, V::Bool(_))) => Self::pack(v.into_iter().map(|x| matches!(x, V::Bool(true)) as u8).collect()),
            _ => Self::pack(v),
        }
    }
}
