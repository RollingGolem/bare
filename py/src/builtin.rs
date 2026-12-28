// The functions that are always there, those of modules, and what lists, dicts and sets can do.
use crate::prelude::*;
use crate::{files, g, over, parse::Op, run::*, text::{self, arg, only}, val::*};
use alloc::rc::Rc;

fn sorted(mut v: Vec<V>, key: Option<&V>, back: bool) -> Vec<V> {
    let f = |a: &V, b: &V| { let o = cmp(a, b).unwrap_or_else(|| over("ordering nan")); if back { o.reverse() } else { o } };
    match key { None | Some(V::None) => { v.sort_by(f); v } Some(k) => { let mut p: Vec<(V, V)> = v.into_iter().map(|x| (crate::run::call(k, vec![x.clone()], vec![]), x)).collect(); p.sort_by(|a, b| f(&a.0, &b.0)); p.into_iter().map(|p| p.1).collect() } }
}
/// All of it where the order doesn't matter.
fn any_order(v: &V) -> Vec<V> { match v { V::Set(d) => d.iter().map(|e| e.0.clone()).collect(), v => all(v) } }
fn total(v: &V, from: V) -> V {
    // As the original does since 3.12: fractions are summed with what rounding loses.
    let (mut t, mut f) = (from, None::<(f64, f64)>);
    for x in all(v) {
        match (&mut f, num(&x)) {
            (Some((s, c)), Some(n)) => { let x = match (n, &x) { (Num::I(i), _) => { *s += Num::I(i).f(); continue; } (Num::F(x), _) => x }; let n = *s + x; if s.abs() >= x.abs() { *c += (*s - n) + x; } else { *c += (x - n) + *s; } *s = n; }
            (None, Some(Num::F(x))) if num(&t).is_some() => { let s = num(&t).unwrap().f(); let n = s + x; f = Some((n, if s.abs() >= x.abs() { (s - n) + x } else { (x - n) + s })); }
            (Some(_), None) => over("such a sum"),
            _ => { if matches!(t, V::Str(_)) { over("a sum of text") } t = bin(Op::Add, &t, &x) }
        }
    }
    match f { Some((s, c)) => V::Float(if c != 0.0 && c.is_finite() { s + c } else { s }), None => t }
}
fn is(v: &V, t: &V) -> bool {
    match t { V::Tuple(t) => t.iter().any(|t| is(v, t)), V::Fn(Mo::Builtin, t) => match (*t, v) { (N::str, V::Str(_)) | (N::int, V::Int(_) | V::Bool(_)) | (N::float, V::Float(_)) | (N::bool, V::Bool(_)) | (N::list, V::List(_)) | (N::tuple, V::Tuple(_)) | (N::dict, V::Dict(_)) | (N::set, V::Set(_)) | (N::Path, V::Path(_)) => true, (N::Counter | N::defaultdict | N::range | N::type_of | N::map | N::zip, _) => over("such a type"), (N::str | N::int | N::float | N::bool | N::list | N::tuple | N::dict | N::set | N::Path, _) => false, _ => over("such a type") }, _ => over("such a type") }
}
impl N { #[allow(non_upper_case_globals)] const type_of: N = N::type_; }
fn dict(kind: u8) -> Dict { let mut d = Dict::new(); d.kind = kind; d }
fn tally(d: &mut Dict, v: &V, by: i64) { let mut one = |k: V, n: i64| match d.slot(&k) { Some(V::Int(x)) => *x += n, Some(_) => over("counting such things"), None => d.put(k, V::Int(n)) }; match v { V::Dict(o) => for (k, x) in o.iter() { let V::Int(x) = x else { over("counting such things") }; one(k.clone(), x * by); }, _ => each(v, &mut |k| { one(k, by); true }) } }
fn fill(d: &mut Dict, v: &V) { match v { V::Dict(o) => for (k, x) in o.iter() { d.put(k.clone(), x.clone()); }, _ => each(v, &mut |p| { let p = all(&p); let [k, x] = &p[..] else { over("such pairs") }; d.put(k.clone(), x.clone()); true }) } }
fn whole(f: f64) -> V { if f.abs() < 9e15 { V::Int(f as i64) } else { over("a big whole number") } }
fn round(f: f64, n: i64) -> f64 { if !f.is_finite() { return f; } if !(0..=20).contains(&n) { over("such rounding") } format!("{:.*}", n as usize, f).parse().unwrap() }

pub fn call(n: N, a: Vec<V>, kw: Kw) -> V {
    use N::*; use crate::val::{iter, M}; use crate::run::all;
    let named = |n| arg(&a, &kw, 99, n);
    if !matches!(n, print | open | sorted | min | max | enumerate | dict | sum | zip | int | str | defaultdict) && !kw.is_empty() { over("an argument") }
    let one = || match &a[..] { [x] => x, _ => over("such arguments") };
    match n {
        print => {
            only(&a, usize::MAX, &kw, &[sep, end, file, flush]);
            let t = |n, d: &[u8]| match named(n) { None | Some(V::None) => d.to_vec(), Some(V::Str(t)) => t.b.clone(), _ => over("such an argument") };
            let (sp, fin) = (t(sep, b" "), t(end, b"\n")); let mut o = vec![];
            for (i, x) in a.iter().enumerate() { if i > 0 { o.extend(&sp); } match x { V::Str(t) => o.extend(&t.b), x => o.extend(text::string(x)) } }
            o.extend(fin);
            match named(file) { None | Some(V::None) => files::print(1, &o), Some(f) => { method_of(f, write, vec![s(o)]); } } V::None
        }
        open => files::open(&a, &kw),
        len => V::Int(crate::run::len(one()) as i64),
        str => { if !kw.is_empty() || a.len() > 1 { over("such arguments") } a.first().map_or(s(""), |v| if let V::Str(_) = v { v.clone() } else { s(text::string(v)) }) }
        repr => s(text::repr(one())),
        int => {
            let base = match arg(&a, &kw, 1, default) { None => 10, Some(V::Int(b)) => *b as u32, _ => over("such an argument") }; if !kw.is_empty() || a.len() > 2 { over("such arguments") }
            match a.first() { None => V::Int(0), Some(V::Int(i)) if a.len() == 1 => V::Int(*i), Some(V::Bool(b)) => V::Int(*b as i64), Some(V::Float(f)) if f.is_finite() => whole(*f), Some(V::Str(t)) => { let t = text::trim(t.str(), None, true, true); let t = if base == 16 { t.strip_prefix("0x").unwrap_or(t) } else { t }; if !matches!(base, 2 | 8 | 10 | 16) || t.contains('_') { over("such a number") } V::Int(i64::from_str_radix(t, base).unwrap_or_else(|_| over("not a number"))) } _ => over("not a number") }
        }
        float => match a.first() { None => V::Float(0.0), Some(V::Str(t)) => { let t = text::trim(t.str(), None, true, true); let l = t.to_ascii_lowercase(); let l = l.trim_start_matches(['+', '-']); if l.is_empty() || !(l.as_bytes()[0].is_ascii_digit() || l.starts_with('.') || matches!(l, "inf" | "nan" | "infinity")) { over("not a number") } V::Float(t.parse().unwrap_or_else(|_| over("not a number"))) } Some(v) => V::Float(num(v).unwrap_or_else(|| over("not a number")).f()) },
        bool => V::Bool(a.first().is_some_and(truth)),
        list => crate::val::list(a.first().map_or(vec![], all)), tuple => crate::val::tuple(a.first().map_or(vec![], all)),
        set | frozenset => { if n == frozenset { over("frozenset") } let mut d = Dict::new(); if let Some(v) = a.first() { for k in any_order(v) { d.put(k, V::None); } } V::Set(M::new(d)) }
        dict | defaultdict | Counter | N::OrderedDict => {
            let mut d = self::dict(match n { Counter => 1, defaultdict => 2, dict => 0, _ => over("OrderedDict") }); let mut a = a;
            if n == defaultdict { if !kw.is_empty() || a.is_empty() { over("such arguments") } d.make = a.remove(0); }
            if let Some(v) = a.first() { if n == Counter { tally(&mut d, v, 1); } else { fill(&mut d, v); } }
            for (k, v) in kw { d.put(s(g().code.syms[k as usize]), v); } V::Dict(M::new(d))
        }
        sorted => { only(&a, 1, &kw, &[key, reverse]); crate::val::list(self::sorted(any_order(&a[0]), named(key), named(reverse).is_some_and(truth))) }
        range => { let i = |k: usize| if let V::Int(i) = a[k] { i } else { over("such a range") }; let r = match a.len() { 1 => (0, i(0), 1), 2 => (i(0), i(1), 1), 3 => (i(0), i(1), i(2)), _ => over("such a range") }; if r.2 == 0 { over("such a range") } V::Range(Rc::new(r)) }
        enumerate => { only(&a, 2, &kw, &[start]); let mut i = match arg(&a, &kw, 1, start) { None => 0, Some(V::Int(i)) => *i, _ => over("such an argument") }; let mut v = vec![]; each(&a[0], &mut |x| { v.push(crate::val::tuple(vec![V::Int(i), x])); i += 1; true }); iter(v) }
        zip => { only(&a, usize::MAX, &kw, &[]); let l: Vec<Vec<V>> = a.iter().map(all).collect(); let n = l.iter().map(|l| l.len()).min().unwrap_or(0); iter((0..n).map(|i| crate::val::tuple(l.iter().map(|l| l[i].clone()).collect())).collect()) }
        map => { if a.len() < 2 { over("such arguments") } let l: Vec<Vec<V>> = a[1..].iter().map(all).collect(); let n = l.iter().map(|l| l.len()).min().unwrap(); iter((0..n).map(|i| crate::run::call(&a[0], l.iter().map(|l| l[i].clone()).collect(), vec![])).collect()) }
        filter => { if a.len() != 2 { over("such arguments") } iter(all(&a[1]).into_iter().filter(|x| truth(&if let V::None = a[0] { x.clone() } else { crate::run::call(&a[0], vec![x.clone()], vec![]) })).collect()) }
        sum => { only(&a, 2, &kw, &[start]); total(&a[0], arg(&a, &kw, 1, start).cloned().unwrap_or(V::Int(0))) }
        min | max => {
            only(&a, usize::MAX, &kw, &[key, default]); let v = if a.len() == 1 { all(&a[0]) } else { a.clone() };
            let k = named(key).filter(|k| !matches!(k, V::None)); let mut best: Option<(V, V)> = None;
            for x in v { let y = k.map_or_else(|| x.clone(), |k| crate::run::call(k, vec![x.clone()], vec![])); if best.as_ref().is_none_or(|b| compare(if n == min { Op::Lt } else { Op::Gt }, &y, &b.0)) { best = Some((y, x)); } }
            best.map(|b| b.1).or_else(|| if a.len() == 1 { named(default).cloned() } else { None }).unwrap_or_else(|| over("the most of nothing"))
        }
        any | N::all => { let mut y = n == N::all; let v = one(); if let V::Set(_) = v { over("a set") } each(v, &mut |x| { if truth(&x) == (n == any) { y = n == any; false } else { true } }); V::Bool(y) }
        isinstance => match &a[..] { [v, t] => V::Bool(is(v, t)), _ => over("such arguments") },
        abs => match num(one()) { Some(Num::I(i)) => V::Int(i.checked_abs().unwrap_or_else(|| over("a big whole number"))), Some(Num::F(f)) => V::Float(f.abs()), _ => over("such arguments") },
        N::round => match (num(a.first().unwrap_or(&V::None)), a.get(1)) { (Some(Num::I(i)), None | Some(V::None)) => V::Int(i), (Some(Num::I(i)), Some(V::Int(n))) if *n >= 0 => V::Int(i), (Some(Num::F(f)), None | Some(V::None)) if f.is_finite() => { let l = text::floor(f); let d = f - l; whole(if d > 0.5 || d == 0.5 && l as i64 & 1 == 1 { l + 1.0 } else { l }) } (Some(Num::F(f)), Some(V::Int(n))) => V::Float(self::round(f, *n)), _ => over("such rounding") },
        N::iter => match one() { v @ (V::Iter(_) | V::File(_)) => v.clone(), v => crate::val::iter(all(v)) },
        next => match &a[..] { [v @ (V::Iter(_) | V::File(_)), ..] => { let mut r = None; each(v, &mut |x| { r = Some(x); false }); r.or_else(|| a.get(1).cloned()).unwrap_or_else(|| over("nothing next")) } _ => over("such arguments") },
        reversed => { let mut v = match one() { V::Set(_) => over("a set"), v => all(v) }; v.reverse(); crate::val::iter(v) }
        chr => match one() { V::Int(i) => s(char::from_u32(*i as u32).unwrap_or_else(|| over("no such character")).encode_utf8(&mut [0; 4]).as_bytes()), _ => over("such arguments") },
        ord => match one() { V::Str(t) if t.len() == 1 => V::Int(t.str().chars().next().unwrap() as i64), _ => over("such arguments") },
        hex => match one() { V::Int(i) => s(format!("{}0x{:x}", if *i < 0 { "-" } else { "" }, i.unsigned_abs())), _ => over("such arguments") },
        type_ => V::Fn(Mo::Builtin, match one() { V::Str(_) => str, V::Int(_) => int, V::Float(_) => float, V::Bool(_) => bool, V::List(_) => list, V::Tuple(_) => tuple, V::Dict(d) if d.kind == 0 => dict, V::Set(_) => set, _ => over("such a type") }),
        N::Path => files::make(&a),
        _ => over("a function"),
    }
}
fn method_of(o: &V, n: N, a: Vec<V>) -> V { crate::run::method(o, n, a, vec![]) }
pub fn of(m: Mo, n: N, a: Vec<V>, kw: Kw) -> V {
    match m { Mo::Json => return crate::json::call(n, a, kw), Mo::Re => return crate::re::of(n, a, kw), _ => {} }
    if !kw.is_empty() { over("an argument") }
    let f = || num(a.first().unwrap_or(&V::None)).unwrap_or_else(|| over("such arguments"));
    match (m, n) {
        (Mo::Sys, N::exit) => match a.first() { None | Some(V::None) => crate::leave(0), Some(V::Int(i)) => crate::leave((*i & 255) as i32), Some(V::Bool(b)) => crate::leave(*b as i32), Some(v) => { let mut t = text::string(v); t.push(b'\n'); files::print(2, &t); crate::leave(1) } },
        (Mo::Os, N::getenv) => { let Some(V::Str(n)) = a.first() else { over("such arguments") }; match bare::rt::getenv(&n.b) { Some(v) => files::utf8(v.to_vec()), None => a.get(1).cloned().unwrap_or(V::None) } }
        (Mo::Os, N::getcwd) => files::utf8(bare::sys::cwd().unwrap_or_else(|| over("no folder"))),
        (Mo::Os | Mo::OsPath, _) => files::of(n, &a),
        (Mo::Glob, _) => { let [V::Str(p)] = &a[..] else { over("such arguments") }; list(files::glob(&p.b, false).into_iter().map(files::utf8).collect()) }
        (Mo::Math, N::sqrt) => { let f = f().f(); if f < 0.0 { over("the root of less than 0") } V::Float(text::sqrt(f)) }
        (Mo::Math, N::floor | N::ceil) => match f() { Num::I(i) => V::Int(i), Num::F(f) if f.is_finite() => whole(if n == N::floor { text::floor(f) } else { -text::floor(-f) }), _ => over("such arguments") },
        (Mo::Math, N::radians) => V::Float(f().f() * (core::f64::consts::PI / 180.0)), (Mo::Math, N::degrees) => V::Float(f().f() * (180.0 / core::f64::consts::PI)), (Mo::Math, N::fabs) => V::Float(f().f().abs()), (Mo::Math, N::isnan) => V::Bool(f().f().is_nan()),
        (Mo::Time, N::time) => { let t = bare::sys::now(0); V::Float(t.sec as f64 + t.nsec as f64 / 1e9) }
        (Mo::Statistics, N::median) => { let v = sorted(all(&a[0]), None, false); let n = v.len(); if n == 0 { over("the middle of nothing") } if n % 2 == 1 { v[n / 2].clone() } else { bin(Op::Div, &bin(Op::Add, &v[n / 2 - 1], &v[n / 2]), &V::Int(2)) } }
        _ => over("a function of a module"),
    }
}
pub fn method(o: &V, n: N, a: Vec<V>, kw: Kw) -> V {
    use N::*; use crate::val::{list, tuple, M};
    if !kw.is_empty() && n != sort && !(n == update) && n != decode { over("an argument") }
    let zero = || if !a.is_empty() { over("an argument") };
    let one = || a.first().unwrap_or_else(|| over("a missing argument"));
    match (o, n) {
        (V::List(l), _) => match n {
            append => { let x = one().clone(); l.m().push(x); V::None } extend => { let v = crate::run::all(one()); l.m().extend(v); V::None }
            insert => match &a[..] { [V::Int(i), x] => { let k = l.len() as i64; let i = (if *i < 0 { i + k } else { *i }).clamp(0, k); l.m().insert(i as usize, x.clone()); V::None } _ => over("such arguments") },
            pop => { let i = match a.first() { None => -1, Some(V::Int(i)) => *i, _ => over("such arguments") }; let i = crate::run::index(i, l.len()); l.m().remove(i) }
            remove => { let i = l.iter().position(|x| same(x, one())).unwrap_or_else(|| over("not in the list")); l.m().remove(i); V::None }
            index if a.len() == 1 => V::Int(l.iter().position(|x| same(x, one())).unwrap_or_else(|| over("not in the list")) as i64),
            count => V::Int(l.iter().filter(|x| same(x, one())).count() as i64), reverse => { zero(); l.m().reverse(); V::None } clear => { l.m().clear(); V::None } copy => list(l.to_vec()),
            sort => { only(&a, 0, &kw, &[key, reverse]); let v = self::sorted(l.to_vec(), arg(&a, &kw, 9, key), arg(&a, &kw, 9, reverse).is_some_and(truth)); *l.m() = v; V::None }
            _ => over("a method of lists"),
        },
        (V::Tuple(l), index | count) => { let p = V::List(M::new(l.to_vec())); method(&p, n, a, kw) }
        (V::Dict(d), _) => match n {
            keys | values | items => { zero(); V::View(Rc::new((d.clone(), n))) }
            get => d.get(one()).cloned().unwrap_or_else(|| a.get(1).cloned().unwrap_or(V::None)),
            pop => d.m().take(one()).unwrap_or_else(|| a.get(1).cloned().unwrap_or_else(|| over("a missing key"))),
            setdefault => { if let Some(v) = d.get(one()) { return v.clone(); } let v = a.get(1).cloned().unwrap_or(V::None); d.m().put(a[0].clone(), v.clone()); v }
            update => { if let Some(v) = a.first() { if d.kind == 1 { tally(d.m(), v, 1); } else { fill(d.m(), v); } } for (k, v) in kw { d.m().put(s(g().code.syms[k as usize]), v); } V::None }
            copy => { let mut o = self::dict(d.kind); o.make = d.make.clone(); fill(&mut o, &V::Dict(d.clone())); V::Dict(M::new(o)) }
            clear => { let k = d.kind; let m = d.make.clone(); *d.m() = self::dict(k); d.m().make = m; V::None }
            most_common if d.kind == 1 => { let mut row: Vec<(&V, &V)> = d.iter().collect(); row.sort_by(|a, b| cmp(b.1, a.1).unwrap()); let k = match a.first() { None | Some(V::None) => row.len(), Some(V::Int(i)) => (*i).max(0) as usize, _ => over("such arguments") }; list(row.into_iter().take(k).map(|(k, v)| tuple(vec![k.clone(), v.clone()])).collect()) }
            _ => over("a method of dicts"),
        },
        (V::Set(d), _) => match n {
            add => { let k = one().clone(); if d.get(&k).is_none() { d.m().put(k, V::None); } V::None } discard => { d.m().take(one()); V::None } remove => { d.m().take(one()).unwrap_or_else(|| over("not in the set")); V::None }
            update => { for x in &a { for k in any_order(x) { if d.get(&k).is_none() { d.m().put(k, V::None); } } } V::None } copy => { let mut o = Dict::new(); for (k, _) in d.iter() { o.put(k.clone(), V::None); } V::Set(M::new(o)) }
            union | intersection | difference if a.len() == 1 => bin(match n { union => Op::Or, intersection => Op::And, _ => Op::Sub }, o, &call(set, a, vec![])),
            issubset => V::Bool(compare(Op::Le, o, &call(set, a, vec![]))), issuperset => V::Bool(compare(Op::Ge, o, &call(set, a, vec![]))),
            _ => over("a method of sets"),
        },
        (V::Bytes(b), _) => {
            let arg = |i: usize| match a.get(i) { Some(V::Bytes(b)) if !b.is_empty() || i > 0 => b, _ => over("such arguments") };
            match n {
                decode => { only(&a, 1, &kw, &[encoding, errors]); files::plain(text::arg(&a, &kw, 0, encoding)); files::utf8(b.to_vec()) }
                count if a.len() == 1 => V::Int(text::count(b, arg(0)) as i64), replace if a.len() == 2 => V::Bytes(Rc::new(text::replace(b, arg(0), arg(1), usize::MAX))),
                find | index if a.len() == 1 => match bare::sys::find(b, arg(0)) { Some(i) => V::Int(i as i64), None if n == find => V::Int(-1), _ => over("a missing text") },
                startswith if a.len() == 1 => V::Bool(b.starts_with(arg(0))), endswith if a.len() == 1 => V::Bool(b.ends_with(arg(0))),
                _ => over("a method of bytes"),
            }
        }
        _ => over("such a method"),
    }
}
