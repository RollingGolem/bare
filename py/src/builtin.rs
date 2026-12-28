// The functions that are always there, those of modules, and what lists, dicts and sets can do.
use crate::prelude::*;
use crate::{big::{self, Big}, err::{self, fail, kind}, files, g, iter::*, over, parse::Op, text::{self, arg, only}, val::*, vm::*};

/// In place, and without tags or a second list where there are only numbers.
fn sort_list(l: &mut List, key: Option<&V>, back: bool) {
    if matches!(key, None | Some(V::None)) {
        if let Some(v) = l.ints() { v.sort_unstable(); if back { v.reverse(); } return; }
        if let Some(v) = l.floats() { if v.iter().any(|f| f.is_nan()) { over("ordering nan") } }
    }
    let v = sorted(l.all(), key, back); *l = v.into(); l.fit();
}
/// 8 bytes that compare like the start of a value, for sorting. Only for values that are alike.
fn first(v: &V) -> Option<u64> { Some(match v { V::Int(i) => *i as u64 ^ 1 << 63, V::Float(f) if !f.is_nan() => { let b = (*f + 0.0).to_bits(); if b >> 63 == 1 { !b } else { b | 1 << 63 } } V::Tuple(t) if !t.is_empty() && !matches!(t[0], V::Tuple(_)) => return first(&t[0]), _ => { let t = v.bytes()?; let mut b = [0; 8]; let n = t.len().min(8); b[..n].copy_from_slice(&t[..n]); u64::from_be_bytes(b) } }) }
fn alike<'a>(mut v: impl Iterator<Item = &'a V>) -> bool { let kind = |v: &V| -> (bool, u8) { let (t, v) = if let V::Tuple(t) = v { (true, t.first().unwrap_or(&V::None)) } else { (false, v) }; (t, if v.text().is_some() { 5 } else { v.tag() }) }; let Some(a) = v.next() else { return true }; let a = kind(a); v.all(|x| kind(x) == a) }
fn sorted(mut v: Vec<V>, key: Option<&V>, back: bool) -> Vec<V> {
    let f = |a: &V, b: &V| { let o = cmp(a, b, "<").unwrap_or_else(|| over("ordering nan")); if back { o.reverse() } else { o } };
    // Things that can't be compared should be found in the original's order.
    let try_all = |mut v: Vec<&V>| { if back { v.reverse(); } for w in v.windows(2) { cmp(w[1], w[0], "<"); } };
    let Some(k) = key.filter(|k| !matches!(k, V::None)) else {
        if v.len() < 9 || v.iter().any(|x| first(x).is_none()) || !alike(v.iter()) { if !alike(v.iter()) { try_all(v.iter().collect()); } v.sort_by(f); return v; }
        let mut p: Vec<(u64, V)> = v.into_iter().map(|x| (first(&x).unwrap(), x)).collect(); p.sort_by(|a, b| { let o = a.0.cmp(&b.0); if o.is_eq() { f(&a.1, &b.1) } else if back { o.reverse() } else { o } }); return p.into_iter().map(|p| p.1).collect();
    };
    let mut p: Vec<(u64, V, V)> = v.into_iter().map(|x| { let y = crate::vm::call(k, vec![x.clone()], vec![]); (0, y, x) }).collect();
    if alike(p.iter().map(|x| &x.1)) { if p.iter().all(|x| first(&x.1).is_some()) { for x in &mut p { x.0 = first(&x.1).unwrap(); } } } else { try_all(p.iter().map(|x| &x.1).collect()); }
    p.sort_by(|a, b| { let o = a.0.cmp(&b.0); if o.is_eq() { f(&a.1, &b.1) } else if back { o.reverse() } else { o } }); p.into_iter().map(|p| p.2).collect()
}
/// All of it where the order doesn't matter.
fn any_order(v: &V) -> Vec<V> { match v { V::Set(d) => d.iter().map(|e| e.0.clone()).collect(), v => all(v) } }
/// Adds x to t, rounding as the original does: from the second one on fractions are summed with what's lost, which is in c, but
/// a boolean among them ends that, and c becomes one.
pub fn sum_up(t: &mut V, c: &mut V, x: &V) {
    if let (V::Float(_), V::None) = (&t, &c) { *c = V::Float(0.0); }
    if let (V::Float(s), V::Float(l), V::Float(_) | V::Int(_)) = (&mut *t, &mut *c, x) { add(s, l, num(x).unwrap().f()); return; }
    if let (V::Float(s), V::Float(l)) = (&mut *t, &*c) { *s = both(*s, *l); *c = V::Bool(false); }
    if let (V::Int(_), V::Float(_)) = (&t, x) { *c = V::Float(0.0); } let n = bin(Op::Add, t, x); *t = n;
}
fn add(s: &mut f64, l: &mut f64, x: f64) { let n = *s + x; *l += if s.abs() >= x.abs() { (*s - n) + x } else { (x - n) + *s }; *s = n; }
fn both(s: f64, l: f64) -> f64 { if l != 0.0 && l.is_finite() { s + l } else { s } }
fn total(v: &V, from: V) -> V {
    if from.text().is_some() { fail!(TypeError, "sum() can't sum strings [use ''.join(seq) instead]") }
    if let (V::List(l), V::Int(t)) = (v, &from) { let mut t = *t; if let Some(v) = l.m().ints() { if v.iter().all(|x| x.checked_add(t).is_some_and(|n| { t = n; true })) { return V::Int(t); } } let t = if let V::Int(t) = &from { *t } else { 0 }; if let Some(v) = l.bools() { return V::Int(t + v.iter().map(|b| *b as i64).sum::<i64>()); } }
    let (mut t, mut c) = (from, V::None); if let (V::List(l), V::Int(z)) = (v, &t) { if let Some([x, v @ ..]) = l.floats() { let (mut s, mut c) = (*z as f64 + x, 0.0); for x in v { add(&mut s, &mut c, *x); } return V::Float(both(s, c)); } }
    each(v, &mut |x| { sum_up(&mut t, &mut c, &x); true });
    if let (V::Float(s), V::Float(c)) = (&t, &c) { return V::Float(both(*s, *c)); } t
}
fn is(v: &V, t: &V) -> bool {
    match t { V::Tuple(t) => t.iter().any(|t| is(v, t)), V::Fn(Mo::Builtin, t) => match (*t, v) { (N::str, V::Str(_) | V::Short(..)) | (N::int, V::Int(_) | V::Bool(_) | V::Big(_)) | (N::float, V::Float(_)) | (N::bool, V::Bool(_)) | (N::list, V::List(_)) | (N::tuple, V::Tuple(_)) | (N::dict, V::Dict(_)) | (N::set, V::Set(_)) | (N::Path, V::Path(_)) => true, (N::Counter, V::Dict(d)) if d.kind == 1 => true, (N::defaultdict, V::Dict(d)) if d.kind == 2 => true, (N::range, V::Range(_)) | (N::object, _) => true, (N::type_of | N::map | N::zip | N::filter | N::enumerate | N::reversed, _) => over("such a type"), (N::Counter | N::defaultdict | N::range | N::str | N::int | N::float | N::bool | N::list | N::tuple | N::dict | N::set | N::Path, _) => false, _ => over("such a type") }, V::Fn(..) => over("such a type"), V::Class(k) => if let V::Obj(o) = v { let mut c = Some(o.class.clone()); while let Some(x) = c { if x.is(k) { return true; } c = x.base.clone(); } false } else { false }, _ => fail!(TypeError, "isinstance() arg 2 must be a type, a tuple of types, or a union") }
}
impl N { #[allow(non_upper_case_globals)] const type_of: N = N::type_; }
fn dict(kind: u8) -> Dict { let mut d = Dict::new(); d.kind = kind; d }
fn tally(d: &mut Dict, v: &V, by: i64) { let mut one = |k: V, n: i64| if let V::List(_) | V::Dict(_) | V::Set(_) = k { fail!(TypeError, "unhashable type: '{}'", kind(&k)) } else { match d.slot(&k) { Some(V::Int(x)) => *x += n, Some(_) => over("counting such things"), None => d.put(k, V::Int(n)) } }; match v { V::Dict(o) => for (k, x) in o.iter() { let V::Int(x) = x else { over("counting such things") }; one(k.clone(), x * by); }, _ => each(v, &mut |k| { one(k, by); true }) } }
fn fill(d: &mut Dict, v: &V) { let mut i = 0; match v { V::Dict(o) => for (k, x) in o.iter() { d.put(k.clone(), x.clone()); }, _ => each(v, &mut |p| { match &p { V::Tuple(p) if p.len() == 2 => d.put(p[0].clone(), p[1].clone()), _ => { if !iterable(&p) { over("such pairs") } let p = all(&p); let [k, x] = &p[..] else { fail!(ValueError, "dictionary update sequence element #{i} has length {}; 2 is required", p.len()) }; d.put(k.clone(), x.clone()); } } i += 1; true }) } }
fn whole(f: f64) -> V { if f.abs() < 9e18 { V::Int(f as i64) } else if f.is_nan() { fail!(ValueError, "cannot convert float NaN to integer") } else if f.is_infinite() { fail!(OverflowError, "cannot convert float infinity to integer") } else { Big::from_f(f).v() } }
/// A whole number from text.
fn read_int(v: &V, base: u32) -> V {
    let t = v.text().unwrap().str(); let bad = || -> ! { fail!(ValueError, "invalid literal for int() with base {base}: {}", String::from_utf8_lossy(&text::repr(v))) }; if !matches!(base, 2 | 8 | 10 | 16) || t.contains('_') || !t.is_ascii() { over("such a number") }
    let t = text::trim(t, None, true, true); let (neg, d) = match t.as_bytes() { [b'-', d @ ..] => (true, d), [b'+', d @ ..] => (false, d), d => (false, d) };
    let d = match d { [b'0', c, r @ ..] if base == 16 && c | 32 == b'x' || base == 8 && c | 32 == b'o' || base == 2 && c | 32 == b'b' => r, d => d }; if d.is_empty() || !d.iter().all(|c| (*c as char).is_digit(base)) { bad() }
    if let Ok(i) = i64::from_str_radix(core::str::from_utf8(d).unwrap(), base) { return V::Int(if neg { -i } else { i }); }
    if d.len() > 4300 && base == 10 { fail!(ValueError, "Exceeds the limit (4300 digits) for integer string conversion: value has {} digits; use sys.set_int_max_str_digits() to increase the limit", d.len()) }
    let b = Big::read(d, base as u64).v(); if neg { big::op(Op::Sub, &V::Int(0), &b).unwrap() } else { b }
}
fn round(f: f64, n: i64) -> f64 { if !f.is_finite() { return f; } if !(0..=20).contains(&n) { over("such rounding") } format!("{:.*}", n as usize, f).parse().unwrap() }

pub fn call(n: N, a: Vec<V>, kw: Kw) -> V {
    use N::*; use crate::{iter::all, vm::bin};
    let named = |n| arg(&a, &kw, 99, n);
    if !matches!(n, print | open | sorted | min | max | enumerate | dict | sum | zip | int | str | defaultdict) && !kw.is_empty() { over("an argument") }
    let one = || match &a[..] { [x] => x, _ => over("such arguments") };
    match n {
        print => {
            only(&a, usize::MAX, &kw, &[sep, end, file, flush]);
            let t = |n, d: &[u8]| match named(n) { None | Some(V::None) => d.to_vec(), Some(t) => t.bytes().unwrap_or_else(|| over("such an argument")).to_vec() };
            let (sp, fin) = (t(sep, b" "), t(end, b"\n")); let v: Vec<Vec<u8>> = a.iter().map(|x| if x.text().is_some() { vec![] } else { text::string(x) }).collect();
            let mut o: Vec<&[u8]> = Vec::with_capacity(2 * a.len() + 1); for (i, (x, y)) in a.iter().zip(&v).enumerate() { if i > 0 { o.push(&sp); } o.push(x.bytes().unwrap_or(y)); } o.push(&fin);
            match named(file) { None | Some(V::None) => crate::out::pieces(&o), Some(f) => { method_of(f, write, vec![s(o.concat())]); } } if named(flush).is_some_and(truth) { match named(file) { None | Some(V::None) => crate::out::flush(), Some(f) => { method_of(f, flush, vec![]); } } } V::None
        }
        open => files::open(&a, &kw),
        N::len => V::Int(crate::vm::len(one()) as i64),
        str => { if !kw.is_empty() || a.len() > 1 { over("such arguments") } a.first().map_or(s(""), |v| if v.text().is_some() { v.clone() } else { let mut o = Vec::with_capacity(24); text::write(v, &mut o); s(o) }) }
        repr => s(text::repr(one())),
        int => {
            let base = match arg(&a, &kw, 1, default) { None => 10, Some(V::Int(b)) => *b as u32, _ => over("such an argument") }; if !kw.is_empty() || a.len() > 2 { over("such arguments") }
            match a.first() { None => V::Int(0), Some(t) if t.text().is_some() => read_int(t, base), Some(_) if a.len() > 1 => fail!(TypeError, "int() can't convert non-string with explicit base"), Some(V::Int(i)) => V::Int(*i), Some(V::Bool(b)) => V::Int(*b as i64), Some(V::Float(f)) => whole(*f), Some(b @ V::Big(_)) => b.clone(), Some(V::Bytes(_)) => over("a number in bytes"), Some(v) => fail!(TypeError, "int() argument must be a string, a bytes-like object or a real number, not '{}'", kind(v)) }
        }
        float => match a.first() { None => V::Float(0.0), Some(v) if v.text().is_some() => { let t = v.text().unwrap().str(); if t.contains('_') || !t.is_ascii() { over("such a number") } let t = text::trim(t, None, true, true); let l = t.to_ascii_lowercase(); let l = l.trim_start_matches(['+', '-']); let ok = !l.is_empty() && (l.as_bytes()[0].is_ascii_digit() || l.starts_with('.') || matches!(l, "inf" | "nan" | "infinity")); match t.parse() { Ok(f) if ok => V::Float(f), _ => fail!(ValueError, "could not convert string to float: {}", String::from_utf8_lossy(&text::repr(v))) } } Some(V::Big(b)) => V::Float(b.f()), Some(V::Bytes(_)) => over("a number in bytes"), Some(v) => V::Float(num(v).unwrap_or_else(|| fail!(TypeError, "float() argument must be a string or a real number, not '{}'", kind(v))).f()) },
        bool => V::Bool(a.first().is_some_and(truth)),
        list => V::List(Rc::new(a.first().map_or_else(List::new, listed))), tuple => crate::val::tuple(a.first().map_or(vec![], all)),
        set | frozenset => { if n == frozenset { over("frozenset") } let mut d = Dict::set(); match a.first() { Some(V::Set(o)) => for (k, _) in o.iter() { d.join(k.clone()); }, Some(v) => each(v, &mut |k| { d.join(k); true }), None => {} } V::Set(Rc::new(d)) }
        dict | defaultdict | Counter | N::OrderedDict => {
            let mut d = self::dict(match n { Counter => 1, defaultdict => 2, dict => 0, _ => over("OrderedDict") }); let mut a = a;
            if n == defaultdict { if !kw.is_empty() || a.is_empty() { over("such arguments") } d.make = Some(Box::new(a.remove(0))); }
            if let Some(v) = a.first() { if n == Counter { err::via(1, || tally(&mut d, v, 1)); } else { fill(&mut d, v); } }
            for (k, v) in kw { d.put(s(g().syms[k as usize]), v); } V::Dict(Rc::new(d))
        }
        sorted => { only(&a, 1, &kw, &[key, reverse]); let mut l = if let V::Set(_) = a[0] { any_order(&a[0]).into() } else { listed(&a[0]) }; sort_list(&mut l, named(key), named(reverse).is_some_and(truth)); V::List(Rc::new(l)) }
        range => V::Range(Rc::new(range_of(&a))),
        enumerate => { only(&a, 2, &kw, &[start]); let i = match arg(&a, &kw, 1, start) { None => 0, Some(V::Int(i)) => *i, _ => over("such an argument") }; V::Iter(Rc::new(It::Enum(Box::new(It::new(&a[0])), i))) }
        zip => { only(&a, usize::MAX, &kw, &[]); V::Iter(Rc::new(It::Zip(a.iter().map(It::new).collect()))) }
        map => { if a.len() < 2 { over("such arguments") } V::Iter(Rc::new(It::Map(a[0].clone(), a[1..].iter().map(It::new).collect()))) }
        filter => { if a.len() != 2 { over("such arguments") } V::Iter(Rc::new(It::Filter(a[0].clone(), Box::new(It::new(&a[1]))))) }
        sum => { only(&a, 2, &kw, &[start]); total(&a[0], arg(&a, &kw, 1, start).cloned().unwrap_or(V::Int(0))) }
        min | max => {
            only(&a, usize::MAX, &kw, &[key, default]);
            if let ([V::List(l)], true) = (&a[..], kw.is_empty()) { if l.len() > 0 { if let Some(v) = l.m().ints() { return V::Int(*if n == min { v.iter().min() } else { v.iter().max() }.unwrap()); } if let Some(v) = l.floats() { let mut b = v[0]; for x in v { if if n == min { *x < b } else { *x > b } { b = *x; } } return V::Float(b); } } }
            let mut v = if a.len() == 1 { if let V::Set(_) = a[0] { It::Own(any_order(&a[0]).into_iter()) } else { It::new(&a[0]) } } else { It::Own(a.clone().into_iter()) };
            let k = named(key).filter(|k| !matches!(k, V::None)); let mut best: Option<(V, V)> = None;
            while let Some(x) = v.next() { let y = k.map_or_else(|| x.clone(), |k| crate::vm::call(k, vec![x.clone()], vec![])); if best.as_ref().is_none_or(|b| compare(if n == min { Op::Lt } else { Op::Gt }, &y, &b.0)) { best = Some((y, x)); } }
            best.map(|b| b.1).or_else(|| if a.len() == 1 { named(default).cloned() } else { None }).unwrap_or_else(|| if a.len() == 1 { fail!(ValueError, "{}() iterable argument is empty", if n == min { "min" } else { "max" }) } else { over("such arguments") })
        }
        any | N::all => { let mut y = n == N::all; let v = one(); if let V::Set(_) = v { over("a set") } each(v, &mut |x| { if truth(&x) == (n == any) { y = n == any; false } else { true } }); V::Bool(y) }
        isinstance => match &a[..] { [v, t] => V::Bool(is(v, t)), _ => over("such arguments") },
        abs => match (one(), num(one())) { (_, Some(Num::I(i))) if i != i64::MIN => V::Int(i.abs()), (_, Some(Num::F(f))) => V::Float(f.abs()), (v @ (V::Int(_) | V::Big(_)), _) => Big::of(v).unwrap().abs().v(), (v, _) => fail!(TypeError, "bad operand type for abs(): '{}'", kind(v)) },
        N::round => match (num(a.first().unwrap_or(&V::None)), a.get(1)) { (Some(Num::I(i)), None | Some(V::None)) => V::Int(i), (Some(Num::I(i)), Some(V::Int(n))) if *n >= 0 => V::Int(i), (Some(Num::F(f)), None | Some(V::None)) if !f.is_finite() => whole(f), (Some(Num::F(f)), None | Some(V::None)) => { let l = text::floor(f); let d = f - l; whole(if d > 0.5 || d == 0.5 && l as i64 & 1 == 1 { l + 1.0 } else { l }) } (Some(Num::F(f)), Some(V::Int(n))) => V::Float(self::round(f, *n)), (None, _) if !a.is_empty() && !matches!(a[0], V::Big(_)) => fail!(TypeError, "type {} doesn't define __round__ method", kind(&a[0])), (None, None) if !a.is_empty() => a[0].clone(), _ => over("such rounding") },
        N::iter => match one() { v @ (V::Iter(_) | V::File(_)) => v.clone(), v => V::Iter(Rc::new(It::new(v))) },
        next => match &a[..] { [v @ (V::Iter(_) | V::File(_)), ..] => { let mut r = None; each(v, &mut |x| { r = Some(x); false }); r.or_else(|| a.get(1).cloned()).unwrap_or_else(|| err::fail_with(N::StopIteration, vec![])) } [v, ..] => fail!(TypeError, "'{}' object is not an iterator", kind(v)), _ => over("such arguments") },
        reversed => { if let V::List(l) = one() { return V::Iter(Rc::new(It::Back(l.clone(), l.len()))); } let mut v = match one() { V::Set(_) => over("a set"), v => all(v) }; v.reverse(); crate::val::iter(v) }
        chr => match one() { V::Int(i) => s(char::from_u32(if (0..0x110000).contains(i) { *i as u32 } else { fail!(ValueError, "chr() arg not in range(0x110000)") }).unwrap_or_else(|| over("half a character")).encode_utf8(&mut [0; 4]).as_bytes()), _ => over("such arguments") },
        ord => match one().text() { Some(t) if t.len() == 1 => V::Int(t.str().chars().next().unwrap() as i64), Some(t) => fail!(TypeError, "ord() expected a character, but string of length {} found", t.len()), None => if let V::Bytes(_) = one() { over("a byte") } else { fail!(TypeError, "ord() expected string of length 1, but {} found", kind(one())) } },
        divmod => match &a[..] { [x, y] => crate::val::tuple(vec![bin(Op::Floor, x, y), bin(Op::Mod, x, y)]), _ => over("such arguments") }, N::pow => match &a[..] { [x, y] => bin(Op::Pow, x, y), [x, y, m] => big::power(x, y, m).unwrap_or_else(|| over("such arguments")), _ => over("such arguments") },
        N::bin => match one() { V::Big(b) => s([if b.negative() { &b"-0b"[..] } else { b"0b" }, &b.radix(1, false)].concat()), V::Int(i) => s(format!("{}0b{:b}", if *i < 0 { "-" } else { "" }, i.unsigned_abs())), _ => over("such arguments") },
        hex => match one() { V::Big(b) => s([if b.negative() { &b"-0x"[..] } else { b"0x" }, &b.radix(4, false)].concat()), V::Int(i) => s(format!("{}0x{:x}", if *i < 0 { "-" } else { "" }, i.unsigned_abs())), _ => over("such arguments") },
        type_ => V::Fn(Mo::Builtin, match one() { V::Str(_) | V::Short(..) => str, V::Obj(o) => return V::Class(o.class.clone()), V::Int(_) | V::Big(_) => int, V::Float(_) => float, V::Bool(_) => bool, V::List(_) => list, V::Tuple(_) => tuple, V::Dict(d) if d.kind == 0 => dict, V::Set(_) => set, _ => over("such a type") }), exit if a.len() < 2 => err::fail_with(N::SystemExit, a),
        N::Path => files::make(&a),
        _ => over("a function"),
    }
}
fn method_of(o: &V, n: N, a: Vec<V>) -> V { crate::vm::method(o, n as u32, a, vec![], false) }
pub fn of(m: Mo, n: N, a: Vec<V>, kw: Kw) -> V {
    match m { Mo::Json => return crate::json::call(n, a, kw), Mo::Re => return crate::re::of(n, a, kw), _ => {} }
    if !kw.is_empty() { over("an argument") }
    let f = || match a.first() { Some(V::Big(b)) => Num::F(b.f()), Some(v) => num(v).unwrap_or_else(|| fail!(TypeError, "must be real number, not {}", kind(v))), None => over("a missing argument") };
    match (m, n) {
        (Mo::Sys, N::exit) if a.len() < 2 => err::fail_with(N::SystemExit, a),
        (Mo::Os, N::getenv) => { let Some(n) = a.first().and_then(|v| v.bytes()) else { over("such arguments") }; match bare::rt::getenv(n) { Some(v) => files::utf8(v.to_vec()), None => a.get(1).cloned().unwrap_or(V::None) } }
        (Mo::Os, N::getcwd) => files::utf8(bare::sys::cwd().unwrap_or_else(|| over("no folder"))),
        (Mo::Os | Mo::OsPath, _) => files::of(n, &a),
        (Mo::Glob, _) => { let [p] = &a[..] else { over("such arguments") }; list(files::glob(p.bytes().unwrap_or_else(|| over("such arguments")), false).into_iter().map(files::utf8).collect()) }
        (Mo::Math, N::sqrt) => { let f = f().f(); if f < 0.0 { fail!(ValueError, "expected a nonnegative input, got {}", text::float(f)) } V::Float(text::sqrt(f)) }
        (Mo::Math, N::floor | N::ceil) => match f() { Num::I(i) => V::Int(i), _ if matches!(a[0], V::Big(_)) => a[0].clone(), Num::F(f) => whole(if n == N::floor { text::floor(f) } else { -text::floor(-f) }) },
        (Mo::Math, N::exp) => { let x = f().f(); let r = crate::math::exp(x); if r.is_infinite() && x.is_finite() { fail!(OverflowError, "math range error") } V::Float(r) }
        (Mo::Math, N::log | N::log2) => { let g = |x: f64| if x <= 0.0 { fail!(ValueError, "expected a positive input") } else if n == N::log { crate::math::log(x) } else { crate::math::log2(x) }; let x = g(f().f()); match &a[..] { [_] => V::Float(x), [_, b] if n == N::log => { let b = g(num(b).unwrap_or_else(|| over("such a base")).f()); if b == 0.0 { fail!(ZeroDivisionError, "division by zero") } V::Float(x / b) } _ => over("such arguments") } }
        (Mo::Math, N::pow) => { let (x, y) = (f().f(), a.get(1).and_then(num).unwrap_or_else(|| over("such arguments")).f()); if a.len() > 2 || !x.is_finite() || !y.is_finite() || x == 0.0 && y < 0.0 || x < 0.0 && text::floor(y) != y { over("such a power") } let r = crate::math::pow(x, y); if r.is_infinite() { fail!(OverflowError, "math range error") } V::Float(r) }
        (Mo::Math, N::radians) => V::Float(f().f() * (core::f64::consts::PI / 180.0)), (Mo::Math, N::degrees) => V::Float(f().f() * (180.0 / core::f64::consts::PI)), (Mo::Math, N::fabs) => V::Float(f().f().abs()), (Mo::Math, N::isnan) => V::Bool(f().f().is_nan()),
        (Mo::Math, N::gcd) => match &a[..] { [V::Int(x), V::Int(y)] => { let (mut x, mut y) = (x.unsigned_abs(), y.unsigned_abs()); while y > 0 { (x, y) = (y, x % y); } V::Int(x as i64) } _ => over("such arguments") },
        (Mo::Time, N::sleep) => {
            let t = f().f(); if t < 0.0 { fail!(ValueError, "sleep length must be non-negative") } if a.len() > 1 || t.is_nan() || t > 1e9 { over("such a time") }
            // Whoever is waited for may look at the files.
            crate::out::flush_files(); let mut t = [t as i64, ((t - t as i64 as f64) * 1e9) as i64]; while unsafe { bare::rt::call(35, t.as_ptr() as usize, t.as_mut_ptr() as usize, 0, 0, 0, 0) } == -4 {} V::None // nanosleep
        }
        (Mo::Time, _) => { let t = bare::sys::now((n != N::time) as i32); V::Float(t.sec as f64 + t.nsec as f64 / 1e9) }
        (Mo::Statistics, N::median) => { let v = err::via(5, || sorted(all(&a[0]), None, false)); let n = v.len(); if n == 0 { over("the middle of nothing") } if n % 2 == 1 { v[n / 2].clone() } else { bin(Op::Div, &bin(Op::Add, &v[n / 2 - 1], &v[n / 2]), &V::Int(2)) } }
        _ => over("a function of a module"),
    }
}
pub fn method(o: &V, n: N, a: Vec<V>, kw: Kw) -> V {
    use N::*; use crate::{val::{list, tuple}, vm::bin};
    if !kw.is_empty() && n != sort && !(n == update) && n != decode { over("an argument") }
    let zero = || if !a.is_empty() { over("an argument") };
    let one = || a.first().unwrap_or_else(|| over("a missing argument"));
    match (o, n) {
        (V::List(l), _) => match n {
            append => { let x = one().clone(); l.m().push(x); V::None } extend => { if let V::List(o) = one() { if !o.is(l) { l.m().add(o); return V::None; } } let v = listed(one()); l.m().add(&v); V::None }
            insert => match &a[..] { [V::Int(i), x] => { let k = l.len() as i64; let i = (if *i < 0 { i + k } else { *i }).clamp(0, k); l.m().insert(i as usize, x.clone()); V::None } _ => over("such arguments") },
            pop => { let i = match a.first() { None => -1, Some(V::Int(i)) => *i, _ => over("such arguments") }; if l.len() == 0 { fail!(IndexError, "pop from empty list") } let i = crate::vm::index(i, l.len(), "pop "); l.m().pop(i) }
            remove => { let i = l.iter().position(|x| same(&x, one())).unwrap_or_else(|| fail!(ValueError, "list.remove(x): x not in list")); l.m().pop(i); V::None }
            index if a.len() == 1 => V::Int(l.iter().position(|x| same(&x, one())).unwrap_or_else(|| fail!(ValueError, "list.index(x): x not in list")) as i64),
            count => V::Int(l.iter().filter(|x| same(x, one())).count() as i64), clear => { l.m().clear(); V::None } copy => V::List(Rc::new(l.part(0, l.len()))),
            reverse => { zero(); let n = l.len(); for i in 0..n / 2 { let (x, y) = (l.at(i), l.at(n - 1 - i)); l.m().set(i, y); l.m().set(n - 1 - i, x); } V::None }
            sort => { only(&a, 0, &kw, &[key, reverse]); sort_list(l.m(), arg(&a, &kw, 9, key), arg(&a, &kw, 9, reverse).is_some_and(truth)); V::None }
            _ => err::no_attr(o, n as u32),
        },
        (V::Tuple(l), index | count) => { let p = list(l.to_vec()); method(&p, n, a, kw) }
        (V::Dict(d), _) => match n {
            keys | values | items => { zero(); V::View(Rc::new((d.clone(), n))) }
            get => d.get(one()).cloned().unwrap_or_else(|| a.get(1).cloned().unwrap_or(V::None)),
            pop => d.m().take(one()).unwrap_or_else(|| a.get(1).cloned().unwrap_or_else(|| err::fail_with(N::KeyError, vec![a[0].clone()]))),
            setdefault => { if let Some(v) = d.get(one()) { return v.clone(); } let v = a.get(1).cloned().unwrap_or(V::None); d.m().put(a[0].clone(), v.clone()); v }
            update => { if let Some(v) = a.first() { if d.kind == 1 { err::via(2, || tally(d.m(), v, 1)); } else { fill(d.m(), v); } } for (k, v) in kw { d.m().put(s(g().syms[k as usize]), v); } V::None }
            copy => { let mut o = self::dict(d.kind); o.make = d.make.clone(); fill(&mut o, &V::Dict(d.clone())); V::Dict(Rc::new(o)) }
            clear => { d.m().clear(); V::None }
            most_common if d.kind == 1 => { let mut row: Vec<(&V, &V)> = d.iter().collect(); row.sort_by(|a, b| cmp(b.1, a.1, "<").unwrap()); let k = match a.first() { None | Some(V::None) => row.len(), Some(V::Int(i)) => (*i).max(0) as usize, _ => over("such arguments") }; list(row.into_iter().take(k).map(|(k, v)| tuple(vec![k.clone(), v.clone()])).collect()) }
            _ => err::no_attr(o, n as u32),
        },
        (V::Set(d), _) => match n {
            add => { d.m().join(one().clone()); V::None } discard => { d.m().take(one()); V::None } remove => { if d.m().take(one()).is_none() { err::fail_with(N::KeyError, vec![a[0].clone()]) } V::None }
            update => { for x in &a { for k in any_order(x) { d.m().join(k); } } V::None } copy => { let mut o = Dict::set(); for (k, _) in d.iter() { o.join(k.clone()); } V::Set(Rc::new(o)) }
            union | intersection | difference if a.len() == 1 => bin(match n { union => Op::Or, intersection => Op::And, _ => Op::Sub }, o, &call(set, a, vec![])),
            issubset => V::Bool(compare(Op::Le, o, &call(set, a, vec![]))), issuperset => V::Bool(compare(Op::Ge, o, &call(set, a, vec![]))),
            _ => err::no_attr(o, n as u32),
        },
        (V::Bytes(b), _) => {
            let b = b.b();
            let arg = |i: usize| match a.get(i) { Some(V::Bytes(b)) if !b.b().is_empty() || i > 0 => b.b(), _ => over("such arguments") };
            match n {
                decode => { only(&a, 1, &kw, &[encoding, errors]); files::plain(text::arg(&a, &kw, 0, encoding)); let how = files::soft(text::arg(&a, &kw, 1, errors)); if how == 0 && core::str::from_utf8(b).is_err() { err::no_text(b, "", vec![]) } s(files::decoded(b, how)) }
                count if a.len() == 1 => V::Int(text::count(b, arg(0)) as i64), replace if a.len() == 2 => raw(&text::replace(b, arg(0), arg(1), usize::MAX)),
                find | index if a.len() == 1 => match bare::sys::find(b, arg(0)) { Some(i) => V::Int(i as i64), None if n == find => V::Int(-1), _ => fail!(ValueError, "subsection not found") },
                startswith if a.len() == 1 => V::Bool(b.starts_with(arg(0))), endswith if a.len() == 1 => V::Bool(b.ends_with(arg(0))),
                _ => err::no_attr(o, n as u32),
            }
        }
        _ => err::no_attr(o, n as u32),
    }
}
