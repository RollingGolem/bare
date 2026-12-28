use super::{V, over};
use alloc::vec::Vec;
use core::mem::{offset_of, replace};

pub const ANY: u8 = 0; pub const INT: u8 = 1; pub const FLOAT: u8 = 2; pub const BOOL: u8 = 3; const EMPTY: u8 = 4;

/// The JIT sees the tag, visible length, initialized length and data pointer.
/// The Vec owns every slot, including the spare slots available for appends.
#[repr(C, u8)]
pub enum List {
    Any(Buffer<V>) = ANY, Int(Buffer<i64>) = INT, Float(Buffer<f64>) = FLOAT,
    Bool(Buffer<u8>) = BOOL, Empty(u32) = EMPTY,
}
#[repr(C)]
pub struct Buffer<T> { len: u32, end: u32, p: *mut T, data: Vec<T> }
pub trait Item: Clone { const EMPTY: Self; }
impl Item for V { const EMPTY: Self = V::Undef; }
impl Item for i64 { const EMPTY: Self = 0; }
impl Item for f64 { const EMPTY: Self = 0.; }
impl Item for u8 { const EMPTY: Self = 0; }

impl<T: Item> Buffer<T> {
    fn new(mut data: Vec<T>) -> Self {
        let len = u32::try_from(data.len()).unwrap_or_else(|_| over("a huge list"));
        Self { len, end: len, p: data.as_mut_ptr(), data }
    }
    fn view(&self) -> &[T] { &self.data[..self.len as usize] }
    // Renew the pointer after any exclusive borrow of the elements.
    fn edit<R>(&mut self, f: impl FnOnce(&mut [T]) -> R) -> R {
        let r = f(&mut self.data[..self.len as usize]);
        self.p = self.data.as_mut_ptr();
        r
    }
    fn extend_slots(&mut self, n: usize) {
        self.end = u32::try_from(n).unwrap_or_else(|_| over("a huge list"));
        self.data.resize_with(n, || T::EMPTY);
        self.p = self.data.as_mut_ptr();
    }
    fn reserve(&mut self, n: usize) {
        if n > self.data.len() {
            self.data.reserve_exact(n - self.data.len());
            self.extend_slots(n);
        }
    }
    fn fit(&mut self) {
        self.data.truncate(self.len as usize);
        self.data.shrink_to_fit();
        self.end = self.len;
        self.p = self.data.as_mut_ptr();
    }
    fn push(&mut self, value: T) {
        if self.len == self.end {
            // Leave unused pages untouched even when the Vec doubles.
            self.data.reserve(1);
            self.extend_slots(self.data.capacity().min(self.data.len() + 4096 / size_of::<T>()));
        }
        self.data[self.len as usize] = value;
        self.p = self.data.as_mut_ptr();
        self.len += 1;
    }
    fn pop(&mut self, i: usize) -> T {
        let value = self.edit(|items| {
            items[i..].rotate_left(1);
            replace(items.last_mut().unwrap(), T::EMPTY)
        });
        self.len -= 1;
        value
    }
    fn add(&mut self, other: &[T]) {
        let n = self.len as usize + other.len();
        if n > self.data.len() {
            self.data.truncate(self.len as usize);
            self.data.extend_from_slice(other);
            self.end = u32::try_from(n).unwrap_or_else(|_| over("a huge list"));
        } else {
            self.data[self.len as usize..n].clone_from_slice(other);
        }
        self.p = self.data.as_mut_ptr();
        self.len = n as u32;
    }
    fn fill(&mut self, n: usize, x: T) {
        let n = u32::try_from(n).unwrap_or_else(|_| over("a huge list"));
        self.data.truncate(self.len as usize);
        self.data.resize(n as usize, x);
        self.p = self.data.as_mut_ptr();
        self.len = n;
        self.end = n;
    }
}
macro_rules! with_vec {
    ($list:expr, |$v:ident| $body:expr) => {
        match $list {
            List::Int($v) => $body, List::Float($v) => $body, List::Bool($v) => $body,
            List::Any($v) => $body, List::Empty(_) => (),
        }
    }
}
macro_rules! with_item {
    ($list:expr, $value:expr, |$v:ident, $x:ident| $body:expr) => {{
        match $value {
            V::Int($x) if $list.accepts(INT) => {
                if !matches!($list, List::Int(_)) { *$list = List::Int(Buffer::new(Vec::new())); }
                let List::Int($v) = $list else { unreachable!() }; $body
            }
            V::Float($x) if $list.accepts(FLOAT) => {
                if !matches!($list, List::Float(_)) { *$list = List::Float(Buffer::new(Vec::new())); }
                let List::Float($v) = $list else { unreachable!() }; $body
            }
            V::Bool(b) if $list.accepts(BOOL) => {
                if !matches!($list, List::Bool(_)) { *$list = List::Bool(Buffer::new(Vec::new())); }
                let List::Bool($v) = $list else { unreachable!() }; let $x = b as u8; $body
            }
            $x => { let $v = $list.any(); $body }
        }
    }}
}
impl List {
    // repr(C, u8) puts the payload after the tag at the union's alignment.
    pub const LEN: i32 = align_of::<Self>() as i32;
    pub const END: i32 = Self::LEN + offset_of!(Buffer<V>, end) as i32;
    pub const PTR: i32 = Self::LEN + offset_of!(Buffer<V>, p) as i32;
    pub fn new() -> Self { Self::Empty(0) }
    pub fn kind(&self) -> u8 { match self { Self::Int(_) => INT, Self::Float(_) => FLOAT, Self::Bool(_) => BOOL, Self::Any(_) => ANY, Self::Empty(_) => EMPTY } }
    pub fn len(&self) -> usize {
        (match self { Self::Int(v) => v.len, Self::Float(v) => v.len, Self::Bool(v) => v.len, Self::Any(v) => v.len, Self::Empty(n) => *n }) as usize
    }
    fn accepts(&self, kind: u8) -> bool { self.kind() == kind || self.len() == 0 }
    fn any(&mut self) -> &mut Buffer<V> {
        if !matches!(self, Self::Any(_)) { *self = Self::Any(Buffer::new(self.all())); }
        let Self::Any(v) = self else { unreachable!() }; v
    }
    pub fn reserve(&mut self, to: usize) {
        if to > u32::MAX as usize { over("a huge list") }
        with_vec!(self, |v| v.reserve(to));
    }
    #[inline(always)]
    pub fn at(&self, i: usize) -> V {
        match self {
            Self::Any(v) => v.view()[i].copied(),
            Self::Int(v) => V::Int(v.view()[i]),
            Self::Float(v) => V::Float(v.view()[i]),
            Self::Bool(v) => V::Bool(v.view()[i] != 0),
            _ => over("empty list index"),
        }
    }
    pub fn set(&mut self, i: usize, value: V) { with_item!(self, value, |v, x| v.edit(|items| items[i] = x)); }
    pub fn push(&mut self, value: V) { with_item!(self, value, |v, x| v.push(x)); }
    pub fn insert(&mut self, i: usize, value: V) {
        self.push(value);
        with_vec!(self, |v| v.edit(|items| items[i..].rotate_right(1)));
    }
    pub fn pop(&mut self, i: usize) -> V {
        match self {
            Self::Int(v) => V::Int(v.pop(i)), Self::Float(v) => V::Float(v.pop(i)),
            Self::Bool(v) => V::Bool(v.pop(i) != 0), Self::Any(v) => v.pop(i),
            _ => over("empty list index"),
        }
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = V> + ExactSizeIterator + '_ { (0..self.len()).map(|i| self.at(i)) }
    pub fn clear(&mut self) { *self = Self::new(); }
    pub fn part(&self, a: usize, b: usize) -> List {
        if b <= a { return Self::new(); }
        match self {
            Self::Int(v) => Self::Int(Buffer::new(v.view()[a..b].to_vec())),
            Self::Float(v) => Self::Float(Buffer::new(v.view()[a..b].to_vec())),
            Self::Bool(v) => Self::Bool(Buffer::new(v.view()[a..b].to_vec())),
            Self::Any(v) => Self::Any(Buffer::new(v.view()[a..b].to_vec())),
            _ => over("empty list slice"),
        }
    }
    pub fn add(&mut self, o: &List) {
        if o.len() == 0 { return; }
        if self.len() == 0 { *self = o.part(0, o.len()); return; }
        match (self, o) {
            (Self::Int(a), Self::Int(b)) => a.add(b.view()),
            (Self::Float(a), Self::Float(b)) => a.add(b.view()),
            (Self::Bool(a), Self::Bool(b)) => a.add(b.view()),
            (a, Self::Any(b)) => a.any().add(b.view()),
            (a, b) => { let v = a.any(); for x in b.iter() { v.push(x); } }
        }
    }
    pub fn fill(&mut self, value: V, n: usize) { with_item!(self, value, |v, x| v.fill(n, x)); }
    pub fn sort_ints(&mut self, reverse: bool) -> bool {
        let Self::Int(v) = self else { return false };
        v.edit(|a| { a.sort_unstable(); if reverse { a.reverse(); } });
        true
    }
    pub fn ints(&self) -> Option<&[i64]> { if let Self::Int(v) = self { Some(v.view()) } else { None } }
    pub fn floats(&self) -> Option<&[f64]> { if let Self::Float(v) = self { Some(v.view()) } else { None } }
    pub fn bools(&self) -> Option<&[u8]> { if let Self::Bool(v) = self { Some(v.view()) } else { None } }
    pub fn all(&self) -> Vec<V> { self.iter().collect() }
    pub fn fit(&mut self) { with_vec!(self, |v| v.fit()); }
}
impl From<Vec<V>> for List {
    fn from(v: Vec<V>) -> List {
        match v.first() {
            Some(V::Int(_)) if v.iter().all(|x| matches!(x, V::Int(_))) => Self::Int(Buffer::new(v.into_iter().map(|x| if let V::Int(i) = x { i } else { unreachable!() }).collect())),
            Some(V::Float(_)) if v.iter().all(|x| matches!(x, V::Float(_))) => Self::Float(Buffer::new(v.into_iter().map(|x| if let V::Float(f) = x { f } else { unreachable!() }).collect())),
            Some(V::Bool(_)) if v.iter().all(|x| matches!(x, V::Bool(_))) => Self::Bool(Buffer::new(v.into_iter().map(|x| matches!(x, V::Bool(true)) as u8).collect())),
            _ => Self::Any(Buffer::new(v)),
        }
    }
}
