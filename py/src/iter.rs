// Going through things one item at a time.
use crate::err::Py;
use crate::prelude::*;
use crate::{err::{fail, kind}, files, over, text, val::*, vm};
use bare::sys::find;

pub enum It {
    Own(alloc::vec::IntoIter<V>), /** Where it is, how many are left, and the step. */ Range(i64, usize, i64), List(Shared<List>, usize), Back(Shared<List>, usize), Tuple(Tup, usize), /** Place, and how many there were. */ Dict(Shared<Dict>, N, usize, u32),
    Chars(V, usize), Bytes(Str, usize), /** split() without and with a separator, and splitlines() */ Words(V, usize), Parts(V, V, usize), Lines(V, usize, bool), File(Shared<File>),
    Enum(Box<It>, i64), Zip(Vec<It>), Map(V, Vec<It>), Filter(V, Box<It>), Gen(Box<vm::Gen>), Shared(Shared<It>),
}
/// The original's order in a set depends on its hashes. For text those are different every time, so any order will do.
fn any_order(d: &Dict) { if d.n > 1 && !d.iter().any(|(k, _)| matches!(k, V::Short(..) | V::Str(_) | V::Path(_)) || matches!(k, V::Tuple(t) if t.iter().any(|x| x.text().is_some()))) { over("the order of a set") } }
impl It {
    pub fn new(v: &V) -> Py<It> {
        Ok(match v {
            V::List(l) => It::List(l.clone(), 0), V::Tuple(l) => It::Tuple(l.clone(), 0), V::Range(r) => It::Range(r.0, vm::len(v)?, r.2), V::Short(..) | V::Str(_) => It::Chars(v.clone(), 0), V::Bytes(b) => It::Bytes(b.clone(), 0),
            V::Dict(d) => It::Dict(d.clone(), N::keys, 0, d.r().n), V::Set(d) => { any_order(&d.r()); It::Dict(d.clone(), N::keys, 0, d.r().n) } V::View(w) => It::Dict(w.0.clone(), w.1, 0, w.0.r().n),
            V::Iter(i) => It::Shared(i.clone()), V::File(f) => It::File(f.clone()), V::Fn(..) | V::Mod(_) | V::Class(_) => over("going through such a thing"), _ => fail!(TypeError, "'{}' object is not iterable", kind(v)),
        })
    }
    pub fn next(&mut self) -> Py<Option<V>> {
        macro_rules! more { ($value:expr) => { match $value { Some(v) => v, None => return Ok(None) } } }
        Ok(Some(match self {
            It::Own(v) => return Ok(v.next()),
            It::Range(x, n, st) => { if *n == 0 { return Ok(None); } *n -= 1; let r = *x; if *n > 0 { *x += *st; } V::Int(r) }
            It::List(l, i) => { if *i >= l.len() { *i = usize::MAX; return Ok(None); } *i += 1; l.at(*i - 1) }
            It::Back(l, i) => { if *i == 0 || *i > l.len() { return Ok(None); } *i -= 1; l.at(*i) }
            It::Tuple(l, i) => { *i += 1; return Ok(l.get(*i - 1).cloned()); }
            It::Dict(d, n, i, had) => { let d = d.r(); if d.n != *had { return Err(vm::changed(&d)) } let (j, k, v) = more!(d.next(*i)); *i = j; match n { N::keys => k.clone(), N::values => v.clone(), _ => tuple(vec![k.clone(), v.clone()]) } }
            It::Chars(t, i) => { let b = t.bytes().unwrap(); let c = *more!(b.get(*i)); if c < 128 { *i += 1; return Ok(Some(vm::letter(c))); } let n = if c < 0xE0 { 2 } else if c < 0xF0 { 3 } else { 4 }; *i += n; s(&b[*i - n..*i]) }
            It::Bytes(b, i) => { *i += 1; V::Int(*more!(b.b().get(*i - 1)) as i64) }
            It::Words(t, i) => { let (w, j) = more!(text::word(t.bytes().unwrap(), *i)); *i = j; s(w) }
            It::Parts(t, sep, i) => { if *i == usize::MAX { return Ok(None); } let (b, w) = (t.bytes().unwrap(), sep.bytes().unwrap()); let r = &b[*i..]; match find(r, w) { Some(k) => { *i += k + w.len(); s(&r[..k]) } None => { *i = usize::MAX; s(r) } } }
            It::Lines(t, i, keep) => { let b = t.bytes().unwrap(); if *i >= b.len() { return Ok(None); } let (e, n) = text::line_end(b, *i); let r = s(&b[*i..if *keep { n } else { e }]); *i = n; r }
            It::File(f) => { let t = files::line(f)?; if vm::truth(&t) { t } else { return Ok(None); } }
            It::Enum(i, n) => { let x = more!(i.next()?); *n += 1; tuple(vec![V::Int(*n - 1), x]) }
            It::Zip(v) => { let mut o = Vec::with_capacity(v.len()); for i in v { o.push(more!(i.next()?)); } if o.is_empty() { return Ok(None); } tuple(o) }
            It::Map(f, v) => { let mut o = Vec::with_capacity(v.len()); for i in v { o.push(more!(i.next()?)); } vm::call(f, o, vec![])? }
            It::Filter(f, i) => loop { let x = more!(i.next()?); if vm::truth(&if let V::None = f { x.clone() } else { vm::call(f, vec![x.clone()], vec![])? }) { return Ok(Some(x)); } },
            It::Gen(g) => return vm::resume(g), It::Shared(i) => return i.m().next(),
        }))
    }
}
/// Whether It::new has something for it.
pub fn iterable(v: &V) -> bool { matches!(v, V::List(_) | V::Tuple(_) | V::Range(_) | V::Short(..) | V::Str(_) | V::Bytes(_) | V::Dict(_) | V::Set(_) | V::View(_) | V::Iter(_) | V::File(_)) }
/// Calls f with each item, until it says no.
pub fn each(v: &V, f: &mut dyn FnMut(V) -> Py<bool>) -> Py<()> { let mut i = It::new(v)?; while let Some(x) = i.next()? { if !f(x)? { break; } } Ok(()) }
pub fn all(v: &V) -> Py<Vec<V>> { Ok(match v { V::List(l) => l.all(), V::Tuple(l) => l.to_vec(), _ => { let mut o = vec![]; each(v, &mut |x| { o.push(x); Ok(true) })?; o } }) }
/// All of it as a list of its own.
pub fn listed(v: &V) -> Py<List> { Ok(match v { V::List(l) => l.part(0, l.len()), _ => { let mut o = List::new(); each(v, &mut |x| { o.push(x); Ok(true) })?; o.fit(); o } }) }
