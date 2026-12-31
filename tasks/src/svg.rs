//! Icons: filled shapes with plain colours, which is nearly all that icon themes use. Gradients become their average.
use crate::raster::{root, Matrix, Point, Shape};
use alloc::collections::BTreeMap;
use bare::{prelude::*, sys};

struct Numbers<'a>(&'a [u8]);
impl Numbers<'_> {
    fn skip(&mut self) { while self.0.first().is_some_and(|c| c.is_ascii_whitespace() || *c == b',') { self.0 = &self.0[1..]; } }
    fn next(&mut self) -> Option<f32> {
        self.skip();
        let b = self.0;
        let mut i = matches!(b.first(), Some(b'-' | b'+')) as usize;
        let (from, mut dot) = (i, false);
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.' && !dot) { dot |= b[i] == b'.'; i += 1; }
        if i == from { return None; }
        if matches!(b.get(i), Some(b'e' | b'E')) && b.get(i + 1).is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+')) {
            i += 2;
            while i < b.len() && b[i].is_ascii_digit() { i += 1; }
        }
        self.0 = &b[i..];
        core::str::from_utf8(&b[..i]).ok()?.parse().ok()
    }
    fn flag(&mut self) -> Option<bool> { self.skip(); let c = *self.0.first()?; self.0 = &self.0[1..]; Some(c == b'1') }
    fn pair(&mut self) -> Option<Point> { Some([self.next()?, self.next()?]) }
}
fn turn(degrees: f32) -> [f32; 2] {
    let x = degrees % 360. * core::f32::consts::PI / 180.;
    // Taylor series around zero after halving three times, then doubling the angle back.
    let y = x / 8.;
    let y2 = y * y;
    let (mut s, mut c) = (y * (1. - y2 / 6. * (1. - y2 / 20.)), 1. - y2 / 2. * (1. - y2 / 12. * (1. - y2 / 30.)));
    for _ in 0..3 { (s, c) = (2. * s * c, c * c - s * s); }
    [c, s]
}
fn transform(t: &[u8]) -> Matrix {
    let mut m = Matrix([1., 0., 0., 1., 0., 0.]);
    for part in t.split(|&c| c == b')') {
        let Some(at) = sys::find_byte(part, b'(') else { continue };
        let mut n = Numbers(&part[at + 1..]);
        let v: Vec<f32> = core::iter::from_fn(|| n.next()).collect();
        let g = |i: usize, d: f32| v.get(i).copied().unwrap_or(d);
        let name = part[..at].trim_ascii_start();
        let name = name.strip_prefix(b",").unwrap_or(name).trim_ascii();
        m = m.after(Matrix(match name {
            b"matrix" => [g(0, 1.), g(1, 0.), g(2, 0.), g(3, 1.), g(4, 0.), g(5, 0.)],
            b"translate" => [1., 0., 0., 1., g(0, 0.), g(1, 0.)],
            b"scale" => [g(0, 1.), 0., 0., g(1, g(0, 1.)), 0., 0.],
            b"rotate" => { let ([c, s], x, y) = (turn(g(0, 0.)), g(1, 0.), g(2, 0.)); [c, s, -s, c, x - c * x + s * y, y - s * x - c * y] }
            _ => continue,
        }));
    }
    m
}

fn arc(s: &mut Shape, [rx, ry]: Point, tilt: f32, large: bool, sweep: bool, p: Point) {
    let a = s.pen;
    let [c, n] = turn(tilt);
    if rx == 0. || ry == 0. || a == p { return s.line(p); }
    // To the unit circle and back.
    let to = |q: Point| [(c * q[0] + n * q[1]) / rx.abs(), (c * q[1] - n * q[0]) / ry.abs()];
    let (u, v) = (to(a), to(p));
    let (d, mid) = ([v[0] - u[0], v[1] - u[1]], [(u[0] + v[0]) / 2., (u[1] + v[1]) / 2.]);
    let half = root(d[0] * d[0] + d[1] * d[1]) / 2.;
    let r = half.max(1.);
    let h = root((r * r - half * half).max(0.)) / (half * 2.) * if large == sweep { -1. } else { 1. };
    let o = [mid[0] - d[1] * h, mid[1] + d[0] * h];
    let (mut w, e) = ([u[0] - o[0], u[1] - o[1]], [v[0] - o[0], v[1] - o[1]]);
    let [sc, ss] = turn(if sweep { 9. } else { -9. });
    let side = |a: Point, b: Point| (a[0] * b[1] - a[1] * b[0]) * if sweep { 1. } else { -1. };
    for i in 0..41 {
        let next = [w[0] * sc - w[1] * ss, w[0] * ss + w[1] * sc];
        if side(w, e) >= 0. && side(e, next) >= 0. && (i > 0 || !large) { break; }
        w = next;
        let q = [(w[0] + o[0]) * rx.abs(), (w[1] + o[1]) * ry.abs()];
        s.line([c * q[0] - n * q[1], n * q[0] + c * q[1]]);
    }
    s.line(p);
}

fn path(s: &mut Shape, d: &[u8]) -> Option<()> {
    let mut n = Numbers(d);
    let (mut op, mut start, mut last) = (b'M', [0.; 2], [0.; 2]);
    let mut smooth = 0; // whether the last command left a control point: cubic or quadratic
    loop {
        n.skip();
        match n.0.first() { None => return Some(()), Some(c) if c.is_ascii_alphabetic() => { op = *c; n.0 = &n.0[1..]; } _ if op & 0xdf == b'Z' => return None, _ => {} }
        let from = s.pen;
        let base = if op.is_ascii_lowercase() { from } else { [0.; 2] };
        let rel = |p: Point| [p[0] + base[0], p[1] + base[1]];
        let mirror = [2. * from[0] - last[0], 2. * from[1] - last[1]];
        let was = core::mem::replace(&mut smooth, 0);
        match op.to_ascii_uppercase() {
            b'M' => { start = rel(n.pair()?); s.go(start); op = if op == b'm' { b'l' } else { b'L' }; }
            b'L' => s.line(rel(n.pair()?)),
            b'H' => s.line([n.next()? + base[0], from[1]]),
            b'V' => s.line([from[0], n.next()? + base[1]]),
            b'C' => { let (a, b, p) = (rel(n.pair()?), rel(n.pair()?), rel(n.pair()?)); s.curve(a, b, p); last = b; smooth = 1; }
            b'S' => { let (b, p) = (rel(n.pair()?), rel(n.pair()?)); s.curve(if was == 1 { mirror } else { from }, b, p); last = b; smooth = 1; }
            b'Q' => { let (a, p) = (rel(n.pair()?), rel(n.pair()?)); s.bend(a, p); last = a; smooth = 2; }
            b'T' => { let (a, p) = (if was == 2 { mirror } else { from }, rel(n.pair()?)); s.bend(a, p); last = a; smooth = 2; }
            b'A' => { let (r, t, l, w, p) = (n.pair()?, n.next()?, n.flag()?, n.flag()?, rel(n.pair()?)); arc(s, r, t, l, w, p); }
            b'Z' => { s.close(); s.pen = start; }
            _ => return None,
        }
    }
}

fn declared<'a>(style: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    style.split(|&c| c == b';').find_map(|p| p.trim_ascii().strip_prefix(key)?.trim_ascii_start().strip_prefix(b":")).map(<[u8]>::trim_ascii)
}
#[derive(Clone)]
struct Style { map: Matrix, fill: [f32; 4], alpha: f32, hidden: bool }
fn colour(v: &[u8], paints: &BTreeMap<Vec<u8>, [f32; 4]>, ink: [f32; 4]) -> Option<[f32; 4]> {
    if let Some(hex) = v.strip_prefix(b"#") {
        let d: Vec<f32> = hex.iter().filter_map(|&c| (c as char).to_digit(16)).map(|d| d as f32).collect();
        return Some(match d[..] { [r, g, b, ..] if d.len() < 6 => [r / 15., g / 15., b / 15., 1.], [r, q, g, h, b, i, ..] => [(r * 16. + q) / 255., (g * 16. + h) / 255., (b * 16. + i) / 255., 1.], _ => return None });
    }
    if let Some(id) = v.strip_prefix(b"url(") { let id = id.split(|&c| c == b')').next()?; return paints.get(id.trim_ascii().trim_prefix(b"#")).copied(); }
    if let Some(at) = v.strip_prefix(b"rgb(") { let mut n = Numbers(at); return Some([n.next()? / 255., n.next()? / 255., n.next()? / 255., 1.]); }
    Some(match v { b"none" | b"transparent" => [0.; 4], b"currentColor" => ink, b"white" => [1.; 4], b"red" => [1., 0., 0., 1.], b"inherit" => return None, _ => [0., 0., 0., 1.] })
}

/// Draws an icon into a square of that many pixels, as premultiplied red, green, blue and alpha.
pub fn draw(file: &[u8], size: usize, ink: [f32; 4]) -> Option<Vec<[f32; 4]>> {
    let mut out = vec![[0f32; 4]; size * size];
    let mut stack = vec![Style { map: Matrix([1., 0., 0., 1., 0., 0.]), fill: [0., 0., 0., 1.], alpha: 1., hidden: false }];
    let mut paints: BTreeMap<Vec<u8>, [f32; 4]> = BTreeMap::new();
    let mut classes: BTreeMap<&[u8], &[u8]> = BTreeMap::new();
    let mut stops: (Vec<u8>, [f32; 4], f32) = (vec![], [0.; 4], 0.);
    // Gradients can come after what uses them, so they are read first.
    for pass in 0..2 {
        let mut rest = file;
        let mut open = false;
        while let Some(at) = sys::find_byte(rest, b'<') {
            rest = &rest[at + 1..];
            if rest.starts_with(b"!--") { rest = &rest[sys::find(rest, b"-->")?..]; continue; }
            let tag;
            (tag, rest) = rest.split_at(sys::find_byte(rest, b'>')?);
            if tag.starts_with(b"?") || tag.starts_with(b"!") { continue; }
            if tag.starts_with(b"/") {
                if pass == 1 && stack.len() > 1 { stack.pop(); }
                if pass == 0 && tag.ends_with(b"Gradient") && stops.2 > 0. { paints.insert(stops.0.clone(), stops.1.map(|c| c / stops.2)); }
                continue;
            }
            let leaf = tag.ends_with(b"/");
            let name = tag.split(|c| c.is_ascii_whitespace() || *c == b'/').next()?;
            let attribute = |key: &[u8]| {
                let mut t = tag;
                while let Some(i) = sys::find(t, key) {
                    let before = i > 0 && t[i - 1].is_ascii_whitespace();
                    t = &t[i + key.len()..];
                    let v = t.trim_ascii_start();
                    if before && v.first() == Some(&b'=') { let v = v[1..].trim_ascii_start(); let q = *v.first()?; return v[1..].split(|&c| c == q).next(); }
                }
                None
            };
            if name == b"style" && pass == 0 {
                for rule in rest[1..sys::find_byte(rest, b'<')?].split(|&c| c == b'}') {
                    let Some(at) = sys::find_byte(rule, b'{') else { continue };
                    for s in rule[..at].split(|&c| c == b',') { if let Some(s) = s.trim_ascii().strip_prefix(b".") { classes.insert(s, &rule[at + 1..]); } }
                }
            }
            let look = |key: &[u8]| [attribute(b"style"), attribute(b"class").and_then(|c| classes.get(c).copied())].into_iter().flatten().find_map(|s| declared(s, key)).or_else(|| attribute(key));
            let n = |v: Option<&[u8]>| v.and_then(|v| { let mut n = Numbers(v); n.next().map(|x| if n.0.starts_with(b"%") { x / 100. } else { x }) });
            if pass == 0 {
                if name.ends_with(b"Gradient") {
                    stops = (attribute(b"id").unwrap_or_default().to_vec(), [0.; 4], 0.);
                    if let Some(p) = attribute(b"xlink:href").or_else(|| attribute(b"href")).and_then(|h| paints.get(h.get(1..)?)).copied() { paints.insert(stops.0.clone(), p); }
                } else if name == b"stop" {
                    let c = colour(look(b"stop-color").unwrap_or(b"black"), &paints, ink).unwrap_or(ink);
                    for (s, c) in stops.1.iter_mut().zip([c[0], c[1], c[2], n(look(b"stop-opacity")).unwrap_or(1.)]) { *s += c; }
                    stops.2 += 1.;
                }
                continue;
            }
            let mut s = stack.last()?.clone();
            if name == b"svg" && !open {
                open = true;
                let mut b = Numbers(attribute(b"viewBox").unwrap_or_default());
                let (x, y, w, h) = match (b.next(), b.next(), b.next(), b.next()) { (Some(x), Some(y), Some(w), Some(h)) => (x, y, w, h), _ => (0., 0., n(attribute(b"width"))?, n(attribute(b"height"))?) };
                let k = size as f32 / w.max(h);
                s.map = Matrix([k, 0., 0., k, (size as f32 - w * k) / 2. - x * k, (size as f32 - h * k) / 2. - y * k]);
            }
            if let Some(t) = attribute(b"transform") { s.map = s.map.after(transform(t)); }
            if attribute(b"class").is_some_and(|c| c.starts_with(b"ColorScheme")) { s.fill = ink; }
            if let Some(c) = look(b"fill").and_then(|v| colour(v, &paints, ink)) { s.fill = c; }
            s.alpha *= n(look(b"opacity")).unwrap_or(1.);
            s.hidden |= look(b"display") == Some(b"none") || matches!(name, b"defs" | b"clipPath" | b"mask" | b"symbol" | b"pattern" | b"filter" | b"metadata" | b"style" | b"text");
            let mut shape = Shape::new(size, size, s.map);
            let get = |k: &[u8]| n(attribute(k)).unwrap_or(0.);
            let drawn = match name {
                _ if s.hidden => false,
                b"path" => { path(&mut shape, attribute(b"d").unwrap_or_default()); true }
                b"rect" => { let (rx, ry) = (n(attribute(b"rx")), n(attribute(b"ry"))); shape.rounded([get(b"x"), get(b"y")], [get(b"width"), get(b"height")], [rx.or(ry).unwrap_or(0.), ry.or(rx).unwrap_or(0.)]); true }
                b"circle" => { shape.ellipse([get(b"cx"), get(b"cy")], [get(b"r"); 2]); true }
                b"ellipse" => { shape.ellipse([get(b"cx"), get(b"cy")], [get(b"rx"), get(b"ry")]); true }
                b"polygon" => { let mut p = Numbers(attribute(b"points").unwrap_or_default()); if let Some(a) = p.pair() { shape.go(a); } while let Some(a) = p.pair() { shape.line(a); } true }
                _ => false,
            };
            let alpha = s.alpha * s.fill[3] * n(look(b"fill-opacity")).unwrap_or(1.);
            if drawn && alpha > 0. {
                for (o, c) in out.iter_mut().zip(shape.fill()) {
                    if c == 0 { continue; }
                    let a = alpha * c as f32 / 255.;
                    for i in 0..4 { o[i] = if i < 3 { s.fill[i] * a } else { a } + o[i] * (1. - a); }
                }
            }
            if !leaf { stack.push(s); }
        }
    }
    Some(out)
}
