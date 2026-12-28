// Runs the tree.
use crate::prelude::*;
use crate::{files, g, over, parse::*, text, val::*};
use alloc::rc::Rc;

pub enum Flow { Go, Break, Continue, Return(V) }
use Flow::Go;
type F = Rc<Frame>;

pub fn truth(v: &V) -> bool { match v { V::None => false, V::Bool(b) => *b, V::Int(i) => *i != 0, V::Float(f) => *f != 0.0, V::Str(s) => !s.b.is_empty(), V::Bytes(s) => !s.is_empty(), V::List(l) => !l.is_empty(), V::Tuple(l) => !l.is_empty(), V::Dict(d) | V::Set(d) => d.n > 0, V::Range(_) | V::View(_) => len(v) > 0, V::Undef => over("an unset name"), _ => true } }
pub fn len(v: &V) -> usize { match v { V::Str(s) => s.len(), V::Bytes(s) => s.len(), V::List(l) => l.len(), V::Tuple(l) => l.len(), V::Dict(d) | V::Set(d) => d.n, V::View(d) => d.0.n, V::Range(r) => { let (a, b, s) = **r; if s > 0 && b > a { ((b - a - 1) / s + 1) as usize } else if s < 0 && a > b { ((a - b - 1) / -s + 1) as usize } else { 0 } } _ => over("the length of such a thing") } }
/// Calls f with each item, until it says no.
pub fn each(v: &V, f: &mut dyn FnMut(V) -> bool) {
    match v {
        V::List(l) => { let mut i = 0; while i < l.len() { if !f(l[i].clone()) { return; } i += 1; } }
        V::Tuple(l) => for x in l.iter() { if !f(x.clone()) { return; } },
        V::Range(r) => { let mut x = r.0; for _ in 0..len(v) { if !f(V::Int(x)) { return; } x += r.2; } }
        V::Str(t) => for c in t.str().chars() { if !f(s(c.encode_utf8(&mut [0; 4]).as_bytes())) { return; } },
        V::Bytes(b) => for c in b.iter() { if !f(V::Int(*c as i64)) { return; } },
        V::Dict(d) | V::Set(d) => {
            // The original's order in a set depends on its hashes. For text those are different every time, so any order will do.
            if matches!(v, V::Set(_)) && d.n > 1 && !d.iter().any(|(k, _)| matches!(k, V::Str(_) | V::Path(_)) || matches!(k, V::Tuple(t) if t.iter().any(|x| matches!(x, V::Str(_))))) { over("the order of a set") }
            view(d, N::keys, f)
        }
        V::View(w) => view(&w.0, w.1, f),
        V::Iter(l) => loop { let l = l.m(); let Some(x) = l.0.get_mut(l.1) else { return }; l.1 += 1; if !f(core::mem::replace(x, V::Undef)) { return; } },
        V::File(l) => loop { let t = files::line(l); if !truth(&t) || !f(t) { return; } },
        _ => over("going through such a thing"),
    }
}
fn view(d: &Rc<M<Dict>>, n: N, f: &mut dyn FnMut(V) -> bool) {
    let (mut i, had) = (0, d.n);
    while i < d.e.len() {
        let e = &d.e[i]; i += 1;
        if matches!(e.1, V::Undef) { continue; }
        let x = match n { N::keys => e.1.clone(), N::values => e.2.clone(), _ => tuple(vec![e.1.clone(), e.2.clone()]) };
        if !f(x) { return; }
        if d.n != had { over("a dict that changes meanwhile") }
    }
}
pub fn all(v: &V) -> Vec<V> { match v { V::List(l) => l.to_vec(), V::Tuple(l) => l.to_vec(), _ => { let mut o = vec![]; each(v, &mut |x| { o.push(x); true }); o } } }

fn slot<'a>(n: u32, f: &'a F) -> Result<&'a mut V, u32> {
    let (d, i) = g().code.at[n as usize];
    if d == GLOBAL { return Ok(&mut g().top.v.m()[i as usize]); }
    if d == BUILTIN { return Err(i); }
    let mut f = f; for _ in 0..d { f = f.up.as_ref().unwrap(); }
    Ok(&mut f.v.m()[i as usize])
}
pub fn run(v: &[S], f: &F) -> Flow {
    for x in v {
        match x {
            S::Expr(e) => { ev(e, f); }
            S::Assign(t, e) => { let v = ev(e, f); for t in &t[1..] { put(t, v.clone(), f); } put(&t[0], v, f); }
            S::Aug(t, op, e) => aug(t, *op, e, f),
            S::If(c, a, b) => { let r = run(if truth(&ev(c, f)) { a } else { b }, f); if !matches!(r, Go) { return r; } }
            S::For(t, i, b, e) => {
                let i = ev(i, f); let mut r = Go; let mut broke = false;
                each(&i, &mut |x| { put(t, x, f); match run(b, f) { Flow::Break => { broke = true; false } Flow::Return(v) => { r = Flow::Return(v); false } _ => true } });
                if matches!(r, Go) && !broke { r = run(e, f); }
                if !matches!(r, Go) { return r; }
            }
            S::While(c, b, e) => {
                let mut broke = false;
                while truth(&ev(c, f)) { match run(b, f) { Flow::Break => { broke = true; break; } Flow::Return(v) => return Flow::Return(v), _ => {} } }
                if !broke { let r = run(e, f); if !matches!(r, Go) { return r; } }
            }
            S::Def(t, d) => { let v = fun(d, f); put(t, v, f); }
            S::Return(e) => return Flow::Return(e.as_ref().map_or(V::None, |e| ev(e, f))),
            S::Break => return Flow::Break, S::Continue => return Flow::Continue,
            S::Import(t, v) => put(t, v.clone(), f),
            S::Assert(e) => if !truth(&ev(e, f)) { over("a failed assertion") },
            S::Block(b) => { let r = run(b, f); if !matches!(r, Go) { return r; } }
            S::Del(E::Sub(o, k)) => { let (o, k) = (ev(o, f), ev(k, f)); match &o { V::Dict(d) => { d.m().take(&k).unwrap_or_else(|| over("a missing key")); } V::List(l) => match k { V::Int(i) => { let i = index(i, l.len()); l.m().remove(i); } _ => over("deleting a part") }, _ => over("deleting from such a thing") } }
            S::Del(E::Name(n)) => match slot(*n, f) { Ok(v) if !matches!(v, V::Undef) => *v = V::Undef, _ => over("an unset name") },
            S::Del(_) => over("deleting such a thing"),
            S::Fail | S::Exit(_) => over("an exception"),
        }
    }
    Go
}
fn fun(d: &Rc<Def>, f: &F) -> V { V::Fun(Rc::new(Fun { def: d.clone(), defaults: d.defaults.iter().map(|e| ev(e, f)).collect(), up: f.clone() })) }
fn put(t: &E, v: V, f: &F) {
    match t {
        E::Name(n) => match slot(*n, f) { Ok(s) => *s = v, _ => over("assigning to a builtin") },
        E::Tuple(t) | E::List(t) => {
            let v = all(&v);
            if let Some(k) = t.iter().position(|e| matches!(e, E::Star(_))) {
                let after = t.len() - k - 1; if v.len() < k + after { over("too few to unpack") }
                for (e, x) in t[..k].iter().zip(&v) { put(e, x.clone(), f); }
                let E::Star(e) = &t[k] else { return }; put(e, list(v[k..v.len() - after].to_vec()), f);
                for (e, x) in t[k + 1..].iter().zip(&v[v.len() - after..]) { put(e, x.clone(), f); }
            } else { if v.len() != t.len() { over("the wrong number to unpack") } for (e, x) in t.iter().zip(v) { put(e, x, f); } }
        }
        E::Sub(o, k) => { let o = ev(o, f); store(&o, ev(k, f), v) }
        _ => over("assigning to such a thing"),
    }
}
fn store(o: &V, k: V, v: V) {
    match (o, &k) {
        (V::Dict(d), _) => d.m().put(k, v),
        (V::List(l), V::Int(i)) => { let i = index(*i, l.len()); l.m()[i] = v; }
        (V::List(l), V::Range(r)) if r.2 == 1 => { let v = all(&v); l.m().splice(r.0 as usize..r.1.max(r.0) as usize, v); }
        _ => over("assigning to a part of such a thing"),
    }
}
pub fn index(i: i64, n: usize) -> usize { let j = if i < 0 { i + n as i64 } else { i }; if j < 0 || j >= n as i64 { over("beyond the end") } j as usize }
fn aug(t: &E, op: Op, e: &E, f: &F) {
    if let E::Sub(o, k) = t {
        let (o, k) = (ev(o, f), ev(k, f)); let old = item(&o, &k); let v = ev(e, f);
        let v = match (&old, op) { (V::List(l), Op::Add) => { let v = all(&v); l.m().extend(v); old } _ => bin(op, &old, &v) };
        return store(&o, k, v);
    }
    let E::Name(n) = t else { over("changing such a thing") };
    let v = ev(e, f); let Ok(s) = slot(*n, f) else { over("changing a builtin") };
    if let V::Undef = s { over("an unset name") }
    // Text and lists grow in place.
    match (&mut *s, op, &v) {
        (V::Str(a), Op::Add, V::Str(b)) => if let Some(a) = Rc::get_mut(a) { a.push(&b.b); return; },
        (V::List(l), Op::Add, _) => { let v = all(&v); l.m().extend(v); return; }
        (V::Set(l), Op::Or, V::Set(b)) => { for (k, _) in b.iter() { l.m().put(k.clone(), V::None); } return; }
        (V::Set(_) | V::Dict(_), ..) => over("changing a set"),
        _ => {}
    }
    *s = bin(op, s, &v);
}
fn many(v: &[E], f: &F) -> Vec<V> { let mut o = Vec::with_capacity(v.len()); for e in v { if let E::Star(e) = e { o.extend(all(&ev(e, f))); } else { o.push(ev(e, f)); } } o }
fn loops(v: &[(E, E, Vec<E>)], f: &F, give: &mut dyn FnMut()) {
    let Some((t, i, ifs)) = v.first() else { return give() };
    let i = ev(i, f);
    each(&i, &mut |x| { put(t, x, f); if ifs.iter().all(|c| truth(&ev(c, f))) { loops(&v[1..], f, give); } true });
}
pub fn ev(e: &E, f: &F) -> V {
    match e {
        E::Const(v) => v.clone(),
        E::Name(n) => match slot(*n, f) { Ok(V::Undef) => over("an unset name"), Ok(v) => v.clone(), Err(n) => match known(n).unwrap() { N::__name__ => s("__main__"), n if n as u32 <= N::frozenset as u32 => V::Fn(Mo::Builtin, n), _ => over("an unknown name") } },
        E::Bin(op, a, b) => { let a = ev(a, f); bin(*op, &a, &ev(b, f)) }
        E::Attr(o, n) => attr(&ev(o, f), *n),
        E::Sub(o, k) => { let o = ev(o, f); item(&o, &ev(k, f)) }
        E::Call(t, a, k) => {
            let on = if let E::Attr(o, n) = &**t { Some((ev(o, f), *n)) } else { None };
            let t = if on.is_none() { ev(t, f) } else { V::None };
            let a = many(a, f);
            let mut kw = Vec::with_capacity(k.len());
            for (n, e) in k { let v = ev(e, f); match n { Some(n) => kw.push((*n, v)), None => { let V::Dict(d) = v else { over("such arguments") }; for (k, v) in d.iter() { let V::Str(k) = k else { over("such arguments") }; let Some(i) = g().code.syms.iter().position(|s| *s == &k.b[..]) else { over("such arguments") }; kw.push((i as u32, v.clone())); } } } }
            match on { Some((o, n)) => method(&o, n, a, kw), None => call(&t, a, kw) }
        }
        E::Cmp(a, v) => { let mut a = ev(a, f); for (i, (op, b)) in v.iter().enumerate() { let b = ev(b, f); let r = compare(*op, &a, &b); if !r || i + 1 == v.len() { return V::Bool(r); } a = b; } V::None }
        E::And(a, b) => { let a = ev(a, f); if truth(&a) { ev(b, f) } else { a } }
        E::Or(a, b) => { let a = ev(a, f); if truth(&a) { a } else { ev(b, f) } }
        E::Not(a) => V::Bool(!truth(&ev(a, f))),
        E::Neg(a) => match num(&ev(a, f)) { Some(Num::I(i)) => V::Int(-i), Some(Num::F(x)) => V::Float(-x), _ => over("minus such a thing") },
        E::If(c, a, b) => ev(if truth(&ev(c, f)) { a } else { b }, f),
        E::Tuple(v) => tuple(many(v, f)), E::List(v) => list(many(v, f)),
        E::Set(v) => { let mut d = Dict::new(); for k in many(v, f) { d.put(k, V::None); } V::Set(M::new(d)) }
        E::Dict(v) => { let mut d = Dict::new(); for (k, x) in v { match k { Some(k) => { let k = ev(k, f); d.put(k, ev(x, f)); } None => { let V::Dict(x) = ev(x, f) else { over("such a dict") }; for (k, v) in x.iter() { d.put(k.clone(), v.clone()); } } } } V::Dict(M::new(d)) }
        E::Slice(p) => { let n = |e: &Option<E>| match e.as_ref().map(|e| ev(e, f)) { None | Some(V::None) => V::None, Some(V::Int(i)) => V::Int(i), _ => over("such a part") }; let v = vec![V::Undef, n(&p[0]), n(&p[1]), n(&p[2])]; tuple(v) }
        E::Lambda(d) => fun(d, f),
        E::Comp(k, e, v) => match k {
            0 | 3 => { let mut o = vec![]; loops(v, f, &mut || o.push(ev(&e[0], f))); if *k == 0 { list(o) } else { iter(o) } }
            _ => { let mut d = Dict::new(); loops(v, f, &mut || { let k = ev(&e[0], f); let v = e.get(1).map_or(V::None, |e| ev(e, f)); d.put(k, v); }); if *k == 1 { V::Set(M::new(d)) } else { V::Dict(M::new(d)) } }
        },
        E::Text(v) => { let mut o = vec![]; pieces(v, f, &mut o); s(o) }
        E::Star(_) => over("a star"),
        E::Put(t, e) => { let v = ev(e, f); put(t, v.clone(), f); v }
    }
}
fn pieces(v: &[Piece], f: &F, o: &mut Vec<u8>) { for p in v { match p { Piece::Lit(b) => o.extend(b), Piece::Val(e, c, spec) => { let mut v = ev(e, f); match c { b'r' => v = s(text::repr(&v)), b's' => v = s(text::string(&v)), _ => {} } let mut sp = vec![]; pieces(spec, f, &mut sp); text::format(&v, &sp, o); } } } }

/// The bounds of a slice: start, end and step over n things. Empty if end is before start.
fn part(k: &[V], n: usize) -> (i64, i64, i64) {
    let n = n as i64; let get = |v: &V| if let V::Int(i) = v { Some(*i) } else { None };
    let st = get(&k[3]).unwrap_or(1); if st == 0 { over("a step of 0") }
    let fix = |i: i64| { let i = if i < 0 { i.saturating_add(n) } else { i }; if st > 0 { i.clamp(0, n) } else { i.clamp(-1, n - 1) } };
    (get(&k[1]).map_or(if st > 0 { 0 } else { n - 1 }, fix), get(&k[2]).map_or(if st > 0 { n } else { -1 }, fix), st)
}
pub fn item(o: &V, k: &V) -> V {
    if let V::Tuple(t) = k { if let [V::Undef, ..] = t[..] {
        let pick = |v: &[V]| { let (a, b, s) = part(t, v.len()); if s == 1 { v[a as usize..b.max(a) as usize].to_vec() } else { let mut o = vec![]; let mut i = a; while if s > 0 { i < b } else { i > b } { o.push(v[i as usize].clone()); i += s; } o } };
        return match o {
            V::Str(t0) => { let (a, b, st) = part(t, t0.len()); if st == 1 { if b <= a { return s(""); } let (a, b) = (t0.byte(a as usize), t0.byte(b as usize)); s(&t0.b[a..b]) } else { let c: Vec<char> = t0.str().chars().collect(); let mut o = String::new(); let mut i = a; while if st > 0 { i < b } else { i > b } { o.push(c[i as usize]); i += st; } s(o) } }
            V::Bytes(x) => { let (a, b, st) = part(t, x.len()); if st != 1 { over("bytes in steps") } V::Bytes(Rc::new(x[a as usize..b.max(a) as usize].to_vec())) }
            V::List(v) => list(pick(v)), V::Tuple(v) => tuple(pick(v)), _ => over("a part of such a thing"),
        };
    } }
    match (o, k) {
        (V::List(l), V::Int(i)) => l[index(*i, l.len())].clone(), (V::Tuple(l), V::Int(i)) => l[index(*i, l.len())].clone(),
        (V::Str(t), V::Int(i)) => { let i = index(*i, t.len()); let (a, b) = (t.byte(i), t.byte(i + 1)); s(&t.b[a..b]) }
        (V::Bytes(b), V::Int(i)) => V::Int(b[index(*i, b.len())] as i64),
        (V::Range(r), V::Int(i)) => V::Int(r.0 + index(*i, len(o)) as i64 * r.2),
        (V::Dict(d), _) => match d.get(k) { Some(v) => v.clone(), None => match d.kind { 1 => V::Int(0), 2 => { let v = call(&d.make.clone(), vec![], vec![]); d.m().put(k.clone(), v.clone()); v } _ => over("a missing key") } },
        (V::Match(m), _) => m.group(k),
        (V::Fn(Mo::Environ, _), V::Str(n)) => match bare::rt::getenv(&n.b) { Some(v) => files::utf8(v.to_vec()), None => over("a missing variable") },
        _ => over("a part of such a thing"),
    }
}
pub fn compare(op: Op, a: &V, b: &V) -> bool {
    use core::cmp::Ordering::*;
    match op {
        Op::Eq => same(a, b), Op::Ne => !same(a, b), Op::In => within(a, b), Op::NotIn => !within(a, b),
        Op::Is | Op::IsNot => { let y = match (a, b) { (V::None, V::None) => true, (V::Bool(a), V::Bool(b)) => a == b, _ => false }; y == (op == Op::Is) }
        _ => { if let (V::Set(a), V::Set(b)) = (a, b) { let sub = |a: &Dict, b: &Dict| a.iter().all(|(k, _)| b.get(k).is_some()); return match op { Op::Le => sub(a, b), Op::Ge => sub(b, a), Op::Lt => a.n < b.n && sub(a, b), _ => b.n < a.n && sub(b, a) }; }
            match cmp(a, b) { None => false, Some(o) => match op { Op::Lt => o == Less, Op::Le => o != Greater, Op::Gt => o == Greater, _ => o != Less } } }
    }
}
fn within(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Str(a), V::Str(b)) => a.b.is_empty() || bare::sys::find(&b.b, &a.b).is_some(), (V::Bytes(a), V::Bytes(b)) => a.is_empty() || bare::sys::find(b, a).is_some(),
        (_, V::Dict(d) | V::Set(d)) => d.get(a).is_some(), (_, V::List(l)) => l.iter().any(|x| same(a, x)), (_, V::Tuple(l)) => l.iter().any(|x| same(a, x)),
        (V::Str(n), V::Fn(Mo::Environ, _)) => bare::rt::getenv(&n.b).is_some(),
        (_, V::View(w)) if w.1 == N::keys => w.0.get(a).is_some(), (_, V::Range(_) | V::View(_) | V::Iter(_)) => { let mut y = false; each(b, &mut |x| { y = same(a, &x); !y }); y }
        _ => over("looking in such a thing"),
    }
}
pub fn bin(op: Op, a: &V, b: &V) -> V {
    let big = || -> ! { over("a big whole number") };
    if let (Some(x), Some(y)) = (num(a), num(b)) {
        if let (V::Bool(_), V::Bool(_), Op::And | Op::Or | Op::Xor) = (a, b, op) { let (Num::I(x), Num::I(y)) = (x, y) else { big() }; return V::Bool(match op { Op::And => x & y, Op::Or => x | y, _ => x ^ y } != 0); }
        if let (Num::I(x), Num::I(y)) = (x, y) {
            let r = match op {
                Op::Add => x.checked_add(y), Op::Sub => x.checked_sub(y), Op::Mul => x.checked_mul(y),
                Op::Div => { if y == 0 { over("dividing by 0") } return V::Float(Num::I(x).f() / Num::I(y).f()); }
                Op::Floor | Op::Mod => { if y == 0 { over("dividing by 0") } let (q, r) = (x.wrapping_div(y), x.wrapping_rem(y)); let low = r != 0 && (r < 0) != (y < 0); Some(if op == Op::Floor { q - low as i64 } else if low { r + y } else { r }) }
                Op::Pow => if y < 0 { over("a power") } else { u32::try_from(y).ok().and_then(|y| x.checked_pow(y)) },
                Op::And => Some(x & y), Op::Or => Some(x | y), Op::Xor => Some(x ^ y),
                Op::Shl => if (0..63).contains(&y) { x.checked_mul(1 << y) } else { None }, Op::Shr => if y < 0 { None } else { Some(x >> y.min(63)) }, _ => None,
            };
            return V::Int(r.unwrap_or_else(|| big()));
        }
        let (x, y) = (x.f(), y.f());
        return V::Float(match op {
            Op::Add => x + y, Op::Sub => x - y, Op::Mul => x * y, Op::Div => { if y == 0.0 { over("dividing by 0") } x / y }
            Op::Floor | Op::Mod => { if y == 0.0 { over("dividing by 0") } let mut m = x % y; let mut d = (x - m) / y; if m != 0.0 { if (y < 0.0) != (m < 0.0) { m += y; d -= 1.0; } } else { m = f64::from_bits(y.to_bits() & 1 << 63); } if op == Op::Mod { m } else if d == 0.0 { f64::from_bits((x / y).to_bits() & 1 << 63) } else { let fl = text::floor(d); if d - fl > 0.5 { fl + 1.0 } else { fl } } }
            Op::Pow => if y == 2.0 { x * x } else if y == 0.5 && x > 0.0 { text::sqrt(x) } else if y == 1.0 { x } else { over("a power") }, _ => over("such arithmetic"),
        });
    }
    match (op, a, b) {
        (Op::Add, V::Str(a), V::Str(b)) => s([&a.b[..], &b.b].concat()), (Op::Add, V::Bytes(a), V::Bytes(b)) => V::Bytes(Rc::new([&a[..], b].concat())),
        (Op::Add, V::List(a), V::List(b)) => list([&a[..], b].concat()), (Op::Add, V::Tuple(a), V::Tuple(b)) => tuple([&a[..], b].concat()),
        (Op::Mul, V::Str(t), V::Int(n)) | (Op::Mul, V::Int(n), V::Str(t)) => { let n = (*n).max(0) as usize; if n * t.b.len() > 1 << 28 { over("a huge text") } s(t.b.repeat(n)) }
        (Op::Mul, V::List(l), V::Int(n)) | (Op::Mul, V::Int(n), V::List(l)) => { let n = (*n).max(0) as usize; let mut o = Vec::with_capacity(n * l.len()); for _ in 0..n { o.extend_from_slice(l); } list(o) }
        (Op::Mul, V::Tuple(l), V::Int(n)) => { let mut o = vec![]; for _ in 0..(*n).max(0) { o.extend_from_slice(l); } tuple(o) }
        (Op::Mod, V::Str(t), _) => s(text::percent(&t.b, b)),
        (Op::Div, V::Path(p), V::Str(q) | V::Path(q)) => files::join(p, q), (Op::Div, V::Str(p), V::Path(q)) => files::join(p, q),
        (Op::Or, V::Set(a), V::Set(b)) => { let mut d = Dict::new(); for x in [a, b] { for (k, _) in x.iter() { d.put(k.clone(), V::None); } } V::Set(M::new(d)) }
        (Op::Or, V::Dict(a), V::Dict(b)) if a.kind + b.kind == 0 => { let mut d = Dict::new(); for x in [a, b] { for (k, v) in x.iter() { d.put(k.clone(), v.clone()); } } V::Dict(M::new(d)) }
        (Op::And | Op::Sub, V::Set(a), V::Set(b)) => { let mut d = Dict::new(); for (k, _) in a.iter() { if b.get(k).is_some() == (op == Op::And) { d.put(k.clone(), V::None); } } V::Set(M::new(d)) }
        _ => over("such an operation"),
    }
}

// ---- calls ----
pub type Kw = Vec<(u32, V)>;
pub fn call(t: &V, a: Vec<V>, kw: Kw) -> V {
    match t {
        V::Fun(u) => {
            let d = &u.def; let n = d.params.len();
            let fr = Frame::new(g().code.slots[d.scope], Some(u.up.clone())); let v = fr.v.m();
            let mut a = a;
            if a.len() > n.min(d.only) { let Some(s) = d.star else { over("too many arguments") }; let rest = a.split_off(n.min(d.only)); v[s as usize] = tuple(rest); } else if let Some(s) = d.star { v[s as usize] = tuple(vec![]); }
            for (i, x) in a.into_iter().enumerate() { v[i] = x; }
            let mut more = Dict::new();
            for (k, x) in kw { match d.params.iter().position(|p| p.0 == k) { Some(i) => { if !matches!(v[i], V::Undef) { over("an argument given twice") } v[i] = x; } None => if d.kw.is_some() { more.put(s(g().code.syms[k as usize]), x) } else { over("an unknown argument") } } }
            if let Some(k) = d.kw { v[k as usize] = V::Dict(M::new(more)); }
            let mut j = 0;
            for (i, p) in d.params.iter().enumerate() { if matches!(v[i], V::Undef) { if !p.1 { over("a missing argument") } v[i] = u.defaults[j].clone(); } j += p.1 as usize; }
            g().deep += 1; if g().deep > 400 { over("deep recursion") }
            let r = run(&d.body, &fr); g().deep -= 1;
            match r { Flow::Return(v) => v, _ => V::None }
        }
        V::Fn(Mo::Of, N::open) => a.into_iter().next().unwrap(),
        V::Fn(Mo::Of, n) => { let mut a = a; if a.is_empty() { over("a missing argument") } let o = a.remove(0); method(&o, *n, a, kw) }
        V::Fn(Mo::Builtin, n) => crate::builtin::call(*n, a, kw), V::Fn(m, n) => crate::builtin::of(*m, *n, a, kw),
        V::Bound(b) => method(&b.0, b.1, a, kw),
        _ => over("calling such a thing"),
    }
}
pub fn member(m: Mo, n: N) -> V {
    use N::*; use crate::val::{list, M};
    let own: &[N] = match m {
        Mo::Sys => &[exit], Mo::Os => &[getenv, listdir, getcwd], Mo::OsPath => &[join, exists, basename, dirname, isfile, isdir, getsize, getmtime, splitext, expanduser],
        Mo::Re => &[search, match_, fullmatch, findall, finditer, N::sub, subn, N::split, compile, escape], Mo::Json => &[load, loads, dump, dumps], Mo::Math => &[N::sqrt, N::floor, ceil, radians, degrees, isnan, fabs],
        Mo::Collections => &[Counter, defaultdict], Mo::Time => &[time], Mo::Glob => &[glob], Mo::Pathlib => &[N::Path], Mo::Statistics => &[median], _ => &[],
    };
    if own.contains(&n) { return if matches!(m, Mo::Collections | Mo::Pathlib) { V::Fn(Mo::Builtin, n) } else { V::Fn(m, n) }; }
    match (m, n) {
        (Mo::Sys, argv) => list(g().argv.clone()), (Mo::Sys, stdin) => V::File(M::new(File::Stdin)), (Mo::Sys, stdout) => V::File(M::new(File::Stdout)), (Mo::Sys, stderr) => V::File(M::new(File::Stderr)),
        (Mo::Os, path) => V::Mod(Mo::OsPath), (Mo::Os, environ) => V::Fn(Mo::Environ, environ), (Mo::Os, sep) => s("/"),
        (Mo::Re, S | DOTALL) => V::Int(16), (Mo::Re, N::M | MULTILINE) => V::Int(8), (Mo::Re, I | IGNORECASE) => V::Int(2),
        (Mo::Math, pi) => V::Float(core::f64::consts::PI), (Mo::Math, e) => V::Float(core::f64::consts::E), (Mo::Math, inf) => V::Float(f64::INFINITY), (Mo::Math, nan) => V::Float(f64::NAN), (Mo::Math, tau) => V::Float(core::f64::consts::TAU),
        _ => over("a part of a module"),
    }
}
fn attr(o: &V, n: N) -> V {
    match o {
        V::Mod(m) => member(*m, n),
        V::Fn(Mo::Builtin, t @ (N::str | N::list | N::dict | N::set | N::int)) => { if *t != N::str && n == N::fromkeys { over("fromkeys") } V::Fn(Mo::Of, n) }
        V::Path(p) => files::attr(p, n).unwrap_or_else(|| V::Bound(Rc::new((o.clone(), n)))),
        V::Stat(a, b) => match n { N::st_size => V::Int(*a), N::st_mtime => V::Float(*b), _ => over("a file's detail") },
        V::Undef => over("an unset name"),
        _ => V::Bound(Rc::new((o.clone(), n))),
    }
}
pub fn method(o: &V, n: N, a: Vec<V>, kw: Kw) -> V {
    match o {
        V::Mod(m) => call(&member(*m, n), a, kw),
        V::Str(t) => text::method(t, n, &a, &kw),
        V::Path(p) => files::path(p, n, &a, &kw), V::File(l) => files::method(l, n, &a),
        V::Re(r) => crate::re::method(r, n, &a, &kw), V::Match(m) => m.method(n, &a, &kw),
        V::Fn(Mo::Builtin, N::dict) if n == N::fromkeys && !a.is_empty() => { let mut d = Dict::new(); let v = a.get(1).cloned().unwrap_or(V::None); each(&a[0], &mut |k| { d.put(k, v.clone()); true }); V::Dict(M::new(d)) }
        V::Fn(Mo::Environ, _) if n == N::get => crate::builtin::of(Mo::Os, N::getenv, a, kw),
        V::Fn(..) => call(&attr(o, n), a, kw),
        _ => crate::builtin::method(o, n, a, kw),
    }
}
