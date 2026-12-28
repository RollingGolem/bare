// GNU awk visits overflow keys first, dense nonnegative indices in order,
// and other keys by hash bucket. A for-in loop takes a snapshot of the keys.
use super::*;
use alloc::collections::BTreeMap;
use value::Value;

#[derive(Default)]
pub struct Array { data: Data, other: Option<Box<Array>>, len: usize }

#[derive(Default)]
enum Data {
    #[default] Empty,
    Dense { pages: Pages, spare: usize },
    Hash { buckets: Vec<Vec<Entry>>, ints: bool },
}
struct Entry { hash: u32, key: Box<[u8]>, val: Value }

fn index(k: &[u8]) -> Option<i32> {
    if k.is_empty() || k.len() > 11 || k[0] == b'+' || k.starts_with(b"-0") || k.len() > 1 && k[0] == b'0' { return None; }
    core::str::from_utf8(k).ok()?.parse().ok()
}

fn hash(k: &[u8], ints: bool) -> Option<u32> {
    if !ints { return Some(k.iter().fold(0u32, |h, &c| h.wrapping_mul(65599).wrapping_add(c as i8 as u32))); }
    let mut h = index(k)? as u32;
    for (l, r) in [(3, 5), (4, 17), (25, 6)] {
        h ^= h << l;
        h = h.wrapping_add(h >> r);
    }
    Some(h)
}

fn page(k: &[u8]) -> Option<(u32, usize, usize)> {
    Some(location(u32::try_from(index(k)?).ok()?))
}
fn location(i: u32) -> (u32, usize, usize) {
    let mut bits = i.max(1024).ilog2().div_ceil(2);
    while bits > 10 { bits = bits.div_ceil(2); }
    let size = 1 << bits;
    let offset = i % size;
    (i - offset, offset as usize, size as usize)
}

type Pages = BTreeMap<u32, Vec<Value>>;
fn dense<'a>(pages: &'a mut Pages, spare: &mut usize, len: &mut usize, (base, offset, size): (u32, usize, usize)) -> &'a mut Value {
    let p = pages.entry(base).or_insert_with(|| { *spare += size; Vec::with_capacity(size) });
    if offset >= p.len() { p.resize(offset + 1, Value::Unset); }
    let v = &mut p[offset];
    if matches!(v, Value::Unset) { *v = Value::Fresh; *len += 1; *spare -= 1; }
    v
}

fn grow(buckets: &mut Vec<Vec<Entry>>, ints: bool) {
    let sizes = [13,127,1021,8191,16381,32749,65497,131101,262147,524309,1048583,2097169,
        4194319,8388617,16777259,33554467,67108879,134217757,268435459,536870923,1073741827];
    let Some(size) = sizes.into_iter().find(|&s| s > buckets.len()) else { return };
    let mut new = Vec::new();
    new.resize_with(size, Vec::new);
    for chain in buckets.iter_mut() {
        if ints { for pair in chain.as_chunks_mut::<2>().0 { pair.swap(0, 1); } }
        while let Some(e) = chain.pop() { new[e.hash as usize % size].push(e); }
    }
    *buckets = new;
}

impl Array {
    pub fn len(&self) -> usize { self.len + self.other.as_deref().map_or(0, Array::len) }
    // split() and ARGV supply consecutive indices. Fill one page at a time.
    pub fn sequence(first: usize, mut values: impl Iterator<Item = Value>) -> Self {
        let mut pages = BTreeMap::new();
        let (mut len, mut spare) = (0, 0);
        while let Some(v) = values.next() {
            let (base, offset, size) = location((first + len) as u32);
            let mut page = Vec::with_capacity(size);
            page.resize(offset, Value::Unset);
            page.push(v);
            page.extend(values.by_ref().take(size - offset - 1));
            len += page.len() - offset;
            spare += size - page.len() + offset;
            pages.insert(base, page);
        }
        if len == 0 { return Self::default(); }
        Self { data: Data::Dense { pages, spare }, other: None, len }
    }
    fn init(&mut self, k: &[u8], dense: bool) {
        let i = index(k);
        self.data = if dense && i.is_some_and(|n| n >= 0) { Data::Dense { pages: BTreeMap::new(), spare: 0 } }
        else { Data::Hash { buckets: vec![], ints: i.is_some() } };
    }

    pub fn entry(&mut self, k: &Value, fmt: Spec) -> &mut Value {
        if let Value::Num(n) = k {
            let i = *n as u32;
            if *n == i as f64 && i <= i32::MAX as u32 && self.other.is_none()
                && matches!(self.data, Data::Dense { spare: 0..=1024, .. }) {
                let Data::Dense { pages, spare } = &mut self.data else { unreachable!() };
                return dense(pages, spare, &mut self.len, location(i));
            }
        }
        self.slot(&k.bytes(fmt))
    }

    pub fn slot(&mut self, k: &[u8]) -> &mut Value {
        if matches!(self.data, Data::Empty) { self.init(k, true); }
        match &mut self.data {
            Data::Dense { pages, spare } => if let Some((base, offset, size)) = page(k) {
                let room = *spare + if size == 1024 { 32 } else { size } <= 2048;
                if room && !self.other.as_deref().is_some_and(|a| a.contains(k)) ||
                    pages.get(&base).and_then(|p| p.get(offset)).is_some_and(|v| !matches!(v, Value::Unset)) {
                    return dense(pages, spare, &mut self.len, (base, offset, size));
                }
            },
            Data::Hash { buckets, ints } => if let Some(h) = hash(k, *ints) {
                if buckets.is_empty() { grow(buckets, *ints); }
                let n = h as usize % buckets.len();
                if let Some(i) = buckets[n].iter().position(|e| e.hash == h && &*e.key == k) { return &mut buckets[n][i].val; }
                self.len += 1;
                if self.len >= 11 * buckets.len() { grow(buckets, *ints); }
                let n = h as usize % buckets.len();
                buckets[n].push(Entry { hash: h, key: k.into(), val: Value::Fresh });
                return &mut buckets[n].last_mut().unwrap().val;
            },
            Data::Empty => unreachable!(),
        }
        let a = self.other.get_or_insert_with(|| Box::new(Array::default()));
        if matches!(a.data, Data::Empty) { a.init(k, false); }
        a.slot(k)
    }
    pub fn contains(&self, k: &[u8]) -> bool {
        match &self.data {
            Data::Dense { pages, .. } => if let Some((base, offset, _)) = page(k) {
                if pages.get(&base).and_then(|p| p.get(offset)).is_some_and(|v| !matches!(v, Value::Unset)) { return true; }
            }
            Data::Hash { buckets, ints } => if let Some(h) = hash(k, *ints) {
                return !buckets.is_empty() && buckets[h as usize % buckets.len()].iter().any(|e| e.hash == h && &*e.key == k);
            }
            Data::Empty => (),
        }
        self.other.as_deref().is_some_and(|a| a.contains(k))
    }
    pub fn remove(&mut self, k: &[u8]) {
        let mut removed = false;
        match &mut self.data {
            Data::Dense { pages, spare } => if let Some((base, offset, size)) = page(k) {
                if let Some(p) = pages.get_mut(&base) {
                    if offset < p.len() && !matches!(p[offset], Value::Unset) {
                        p[offset] = Value::Unset;
                        *spare += 1;
                        removed = true;
                        if p.iter().all(|v| matches!(v, Value::Unset)) { pages.remove(&base); *spare -= size; }
                    }
                }
            },
            Data::Hash { buckets, ints } => if let Some(h) = hash(k, *ints) {
                let n = h as usize % buckets.len();
                let b = &mut buckets[n];
                if let Some(i) = b.iter().position(|e| e.hash == h && &*e.key == k) {
                    if *ints && i / 2 != (b.len() - 1) / 2 {
                        if i % 2 == 0 { b.swap(i, i + 1); }
                        b.swap_remove(i | 1);
                    } else { b.remove(i); }
                    removed = true;
                }
            },
            Data::Empty => (),
        }
        if removed {
            self.len -= 1;
            if self.len == 0 { *self = self.other.take().map_or_else(Self::default, |a| *a); }
        } else if let Some(other) = &mut self.other { other.remove(k); }
    }
    pub fn keys(&self) -> Vec<Value> {
        let mut keys = self.other.as_deref().map_or_else(Vec::new, Array::keys);
        keys.reserve(self.len);
        match &self.data {
            Data::Dense { pages, .. } => for (&base, p) in pages {
                for (i, v) in p.iter().enumerate() {
                    if !matches!(v, Value::Unset) { keys.push(Value::literal(output::digits(base as u64 + i as u64, &mut [0; 20]))); }
                }
            },
            Data::Hash { buckets, ints } => for b in buckets {
                for unit in b.chunks(if *ints { 2 } else { 1 }).rev() {
                    for e in unit { keys.push(Value::literal(&e.key)); }
                }
            },
            Data::Empty => (),
        }
        keys
    }
}
