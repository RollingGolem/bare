// Which lines two texts have in common, chosen as Git chooses: the histogram way, or Myers's.
// The limits and scores are Git's, because the same input has to give the same patch.
use bare::{prelude::*, rt};

/// A text in lines. Equal lines have the same number in both texts.
pub struct Text<'a> { pub data: &'a [u8], /** Where lines start, and the end. */ pub at: Vec<u32>, same: Vec<u32>, /** Lines that are only in this text, after an extra one at the front. */ changed: Vec<bool> }
impl<'a> Text<'a> {
    fn new(data: &'a [u8]) -> Text<'a> {
        let mut at = Vec::with_capacity(data.len() / 32 + 2);
        let mut i = 0;
        while i < data.len() { at.push(i as u32); i = rt::memchr(&data[i..], b'\n').map_or(data.len(), |k| i + k + 1); }
        at.push(data.len() as u32);
        let n = at.len() - 1;
        Text { data, at, same: vec![0; n], changed: vec![false; n + 2] }
    }
    pub fn len(&self) -> usize { self.same.len() }
    pub fn line(&self, i: usize) -> &'a [u8] { &self.data[self.at[i] as usize..self.at[i + 1] as usize] }
    fn is(&self, i: isize) -> bool { self.changed[(i + 1) as usize] }
    fn set(&mut self, i: usize, v: bool) { self.changed[i + 1] = v; }
}
#[inline]
fn hash(b: &[u8]) -> u64 {
    let mut h = b.len() as u64 ^ 0x51_7C_C1_B7_27_22_0A_95;
    let mut c = b.chunks_exact(8);
    for w in &mut c { h = (h.rotate_left(5) ^ u64::from_le_bytes(w.try_into().unwrap())).wrapping_mul(0x9E37_79B9_7F4A_7C15); }
    let mut t = 0;
    for x in c.remainder() { t = t << 8 | *x as u64; }
    h = (h.rotate_left(5) ^ t).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^ h >> 29
}
/// Numbers the lines of both; how many different ones there are.
fn number<'a>(a: &mut Text<'a>, b: &mut Text<'a>) -> usize {
    let size = ((a.len() + b.len()) * 2).next_power_of_two().max(16);
    // The number of a line plus one, and part of its hash.
    let mut table = vec![(0u32, 0u32); size];
    let mut first: Vec<&'a [u8]> = vec![];
    for t in [a, b] {
        for i in 0..t.len() {
            let l = t.line(i);
            let h = hash(l);
            let mut k = h as usize & (size - 1);
            loop {
                let e = table[k];
                if e.0 == 0 { first.push(l); table[k] = (first.len() as u32, (h >> 32) as u32); t.same[i] = first.len() as u32 - 1; break; }
                if e.1 == (h >> 32) as u32 && first[e.0 as usize - 1] == l { t.same[i] = e.0 - 1; break; }
                k = (k + 1) & (size - 1);
            }
        }
    }
    first.len()
}
#[derive(Clone, Copy)]
struct Area { a: usize, a_end: usize, b: usize, b_end: usize }

// ---- histogram: goes by the longest stretch around the rarest lines ----
const RARE: u32 = 64;
const NONE: u32 = u32::MAX;
fn histogram(a: &mut Text, b: &mut Text, kinds: usize) {
    // For each line of a, the next like it; for each kind, the first and how many.
    let (mut next, mut head, mut many) = (vec![NONE; a.len()], vec![NONE; kinds], vec![0u32; kinds]);
    let mut todo = vec![Area { a: 0, a_end: a.len(), b: 0, b_end: b.len() }];
    while let Some(r) = todo.pop() {
        if r.a == r.a_end { for i in r.b..r.b_end { b.set(i, true); } continue; }
        if r.b == r.b_end { for i in r.a..r.a_end { a.set(i, true); } continue; }
        for i in (r.a..r.a_end).rev() { let k = a.same[i] as usize; next[i] = head[k]; head[k] = i as u32; many[k] += 1; }
        let (mut best, mut count, mut common) = (None::<(usize, usize, usize)>, RARE + 1, false);
        let mut at = r.b;
        while at < r.b_end {
            let k = b.same[at] as usize;
            let mut go = at + 1;
            if many[k] > 0 { common = true; }
            if many[k] > 0 && many[k] <= count {
                let mut s = head[k] as usize;
                loop {
                    let mut np = next[s];
                    let (mut x, mut y, mut e, mut f, mut rc) = (s, at, s, at, many[k]);
                    while x > r.a && y > r.b && a.same[x - 1] == b.same[y - 1] { x -= 1; y -= 1; if rc > 1 { rc = rc.min(many[a.same[x] as usize]); } }
                    while e + 1 < r.a_end && f + 1 < r.b_end && a.same[e + 1] == b.same[f + 1] { e += 1; f += 1; if rc > 1 { rc = rc.min(many[a.same[e] as usize]); } }
                    go = go.max(f + 1);
                    if best.map_or(0, |b| b.2) < e - x || rc < count { best = Some((x, y, e - x)); count = rc; }
                    while np != NONE && np as usize <= e { np = next[np as usize]; }
                    if np == NONE { break; }
                    s = np as usize;
                }
            }
            at = go;
        }
        for i in r.a..r.a_end { let k = a.same[i] as usize; head[k] = NONE; many[k] = 0; }
        if common && count > RARE { myers(a, b, r, kinds); continue; }
        let Some((x, y, n)) = best else { for i in r.a..r.a_end { a.set(i, true); } for i in r.b..r.b_end { b.set(i, true); } continue; };
        todo.push(Area { a: x + n + 1, a_end: r.a_end, b: y + n + 1, b_end: r.b_end });
        todo.push(Area { a: r.a, a_end: x, b: r.b, b_end: y });
    }
}

// ---- Myers: from both ends until they meet ----
fn root(mut n: usize) -> usize { let mut i = 1; while n > 0 { i <<= 1; n >>= 2; } i }
/// Lines worth comparing. Those without a match are changes already, and so are common ones among them.
fn useful(t: &mut Text, from: usize, to: usize, lines: usize, other: &[u32]) -> Vec<u32> {
    let most = root(lines).min(1024) as u32;
    let kind: Vec<u8> = (from..to).map(|i| match other[t.same[i] as usize] { 0 => 0, n if n < most => 1, _ => 2 }).collect();
    let mut keep = Vec::with_capacity(kind.len());
    for i in 0..kind.len() {
        let drop = kind[i] == 0 || kind[i] == 2 && {
            let run = |v: &mut dyn Iterator<Item = &u8>| { let (mut none, mut much) = (0, 1); for k in v { match k { 0 => none += 1, 2 => much += 1, _ => break } } (none, much) };
            let (n1, m1) = run(&mut kind[i.saturating_sub(100)..i].iter().rev());
            let (n2, m2) = run(&mut kind[i + 1..(i + 101).min(kind.len())].iter());
            n1 > 0 && n2 > 0 && (m1 + m2) * 4 < m1 + m2 + n1 + n2
        };
        if drop { t.set(from + i, true); } else { keep.push((from + i) as u32); }
    }
    keep
}
fn myers(a: &mut Text, b: &mut Text, r: Area, kinds: usize) {
    let (na, nb) = (r.a_end - r.a, r.b_end - r.b);
    let (mut in_a, mut in_b) = (vec![0u32; kinds], vec![0u32; kinds]);
    for i in r.a..r.a_end { a.set(i, false); in_a[a.same[i] as usize] += 1; }
    for i in r.b..r.b_end { b.set(i, false); in_b[b.same[i] as usize] += 1; }
    let mut r = r;
    while r.a < r.a_end && r.b < r.b_end && a.same[r.a] == b.same[r.b] { r.a += 1; r.b += 1; }
    while r.a < r.a_end && r.b < r.b_end && a.same[r.a_end - 1] == b.same[r.b_end - 1] { r.a_end -= 1; r.b_end -= 1; }
    let ka = useful(a, r.a, r.a_end, na, &in_b);
    let kb = useful(b, r.b, r.b_end, nb, &in_a);
    let (x, y): (Vec<u32>, Vec<u32>) = (ka.iter().map(|i| a.same[*i as usize]).collect(), kb.iter().map(|i| b.same[*i as usize]).collect());
    let diagonals = x.len() + y.len() + 3;
    let mut m = Meet { x: &x, y: &y, ahead: vec![0; diagonals + 1], back: vec![0; diagonals + 1], zero: y.len() as isize + 1, most: root(diagonals).max(256) as isize };
    let mut todo = vec![(Area { a: 0, a_end: x.len(), b: 0, b_end: y.len() }, false)];
    while let Some((mut r, exact)) = todo.pop() {
        while r.a < r.a_end && r.b < r.b_end && x[r.a] == y[r.b] { r.a += 1; r.b += 1; }
        while r.a < r.a_end && r.b < r.b_end && x[r.a_end - 1] == y[r.b_end - 1] { r.a_end -= 1; r.b_end -= 1; }
        if r.a == r.a_end { for i in r.b..r.b_end { b.set(kb[i] as usize, true); } continue; }
        if r.b == r.b_end { for i in r.a..r.a_end { a.set(ka[i] as usize, true); } continue; }
        let (i, j, lo, hi) = m.split(r, exact);
        todo.push((Area { a: i, b: j, ..r }, hi));
        todo.push((Area { a_end: i, b_end: j, ..r }, lo));
    }
}
struct Meet<'a> { x: &'a [u32], y: &'a [u32], /** How far each diagonal got, from either end. */ ahead: Vec<isize>, back: Vec<isize>, zero: isize, most: isize }
impl Meet<'_> {
    /// Where to cut in two, and whether each half has to be solved exactly.
    fn split(&mut self, r: Area, exact: bool) -> (usize, usize, bool, bool) {
        const SNAKE: isize = 20;
        let (x, y) = (self.x, self.y);
        let (o1, l1, o2, l2) = (r.a as isize, r.a_end as isize, r.b as isize, r.b_end as isize);
        let (dmin, dmax, fmid, bmid) = (o1 - l2, l1 - o2, o1 - o2, l1 - l2);
        let odd = (fmid - bmid) & 1 != 0;
        let (mut fmin, mut fmax, mut bmin, mut bmax) = (fmid, fmid, bmid, bmid);
        let z = self.zero;
        let (f, b) = (&mut self.ahead, &mut self.back);
        macro_rules! f { ($d:expr) => { f[($d + z) as usize] } }
        macro_rules! b { ($d:expr) => { b[($d + z) as usize] } }
        f!(fmid) = o1;
        b!(bmid) = l1;
        let mut cost = 0;
        loop {
            cost += 1;
            let mut snake = false;
            if fmin > dmin { fmin -= 1; f!(fmin - 1) = -1; } else { fmin += 1; }
            if fmax < dmax { fmax += 1; f!(fmax + 1) = -1; } else { fmax -= 1; }
            let mut d = fmax;
            while d >= fmin {
                let from = if f!(d - 1) >= f!(d + 1) { f!(d - 1) + 1 } else { f!(d + 1) };
                let mut i = from;
                while i < l1 && i - d < l2 && x[i as usize] == y[(i - d) as usize] { i += 1; }
                snake |= i - from > SNAKE;
                f!(d) = i;
                if odd && bmin <= d && d <= bmax && b!(d) <= i { return (i as usize, (i - d) as usize, true, true); }
                d -= 2;
            }
            if bmin > dmin { bmin -= 1; b!(bmin - 1) = isize::MAX; } else { bmin += 1; }
            if bmax < dmax { bmax += 1; b!(bmax + 1) = isize::MAX; } else { bmax -= 1; }
            let mut d = bmax;
            while d >= bmin {
                let from = if b!(d - 1) < b!(d + 1) { b!(d - 1) } else { b!(d + 1) - 1 };
                let mut i = from;
                while i > o1 && i - d > o2 && x[i as usize - 1] == y[(i - d) as usize - 1] { i -= 1; }
                snake |= from - i > SNAKE;
                b!(d) = i;
                if !odd && fmin <= d && d <= fmax && i <= f!(d) { return (i as usize, (i - d) as usize, true, true); }
                d -= 2;
            }
            if exact { continue; }
            // A long way for the price, ending in many equal lines, is good enough.
            if snake && cost > 256 {
                let (mut best, mut at) = (0, (0, 0));
                let mut d = fmax;
                while d >= fmin {
                    let i = f!(d);
                    let j = i - d;
                    let v = (i - o1) + (j - o2) - (d - fmid).abs();
                    if v > 4 * cost && v > best && o1 + SNAKE <= i && i < l1 && o2 + SNAKE <= j && j < l2 && (1..=SNAKE).all(|k| x[(i - k) as usize] == y[(j - k) as usize]) { best = v; at = (i, j); }
                    d -= 2;
                }
                if best > 0 { return (at.0 as usize, at.1 as usize, true, false); }
                let mut d = bmax;
                while d >= bmin {
                    let i = b!(d);
                    let j = i - d;
                    let v = (l1 - i) + (l2 - j) - (d - bmid).abs();
                    if v > 4 * cost && v > best && o1 < i && i <= l1 - SNAKE && o2 < j && j <= l2 - SNAKE && (0..SNAKE).all(|k| x[(i + k) as usize] == y[(j + k) as usize]) { best = v; at = (i, j); }
                    d -= 2;
                }
                if best > 0 { return (at.0 as usize, at.1 as usize, false, true); }
            }
            if cost >= self.most {
                let (mut fb, mut fi, mut bb, mut bi) = (-1, -1, isize::MAX, isize::MAX);
                let mut d = fmax;
                while d >= fmin { let mut i = f!(d).min(l1); let mut j = i - d; if l2 < j { i = l2 + d; j = l2; } if fb < i + j { fb = i + j; fi = i; } d -= 2; }
                let mut d = bmax;
                while d >= bmin { let mut i = b!(d).max(o1); let mut j = i - d; if j < o2 { i = o2 + d; j = o2; } if i + j < bb { bb = i + j; bi = i; } d -= 2; }
                return if (l1 + l2) - bb < fb - (o1 + o2) { (fi as usize, (fb - fi) as usize, true, false) } else { (bi as usize, (bb - bi) as usize, false, true) };
            }
        }
    }
}

// ---- where a change goes that could go in several places ----
#[derive(Clone, Copy, PartialEq)]
struct Group { start: isize, end: isize }
impl Group {
    fn first(t: &Text) -> Group { let mut g = Group { start: 0, end: 0 }; while t.is(g.end) { g.end += 1; } g }
    fn next(&mut self, t: &Text) -> bool { if self.end == t.len() as isize { return false; } self.start = self.end + 1; self.end = self.start; while t.is(self.end) { self.end += 1; } true }
    fn back(&mut self, t: &Text) { self.end = self.start - 1; self.start = self.end; while t.is(self.start - 1) { self.start -= 1; } }
    fn up(&mut self, t: &mut Text) -> bool {
        if self.start == 0 || t.same[self.start as usize - 1] != t.same[self.end as usize - 1] { return false; }
        self.start -= 1; self.end -= 1;
        t.set(self.start as usize, true); t.set(self.end as usize, false);
        while t.is(self.start - 1) { self.start -= 1; }
        true
    }
    fn down(&mut self, t: &mut Text) -> bool {
        if self.end >= t.len() as isize || t.same[self.start as usize] != t.same[self.end as usize] { return false; }
        t.set(self.start as usize, false); t.set(self.end as usize, true);
        self.start += 1; self.end += 1;
        while t.is(self.end) { self.end += 1; }
        true
    }
}
pub fn blank(c: u8) -> bool { matches!(c, b' ' | b'\t' | b'\n' | b'\r') }
/// Columns before the text of a line; -1 if there is none.
fn indent(l: &[u8]) -> i32 { let mut n = 0; for c in l { match c { b' ' => n += 1, b'\t' => n += 8 - n % 8, c if blank(*c) => {} _ => return n } if n >= 200 { return 200; } } -1 }
/// How bad it is to cut above a line: the indent, and penalties.
fn cut(t: &Text, at: usize) -> (i32, i32) {
    let end = at >= t.len();
    let own = if end { -1 } else { indent(t.line(at)) };
    let look = |v: &mut dyn Iterator<Item = usize>| { let mut n = 0; for i in v { let d = indent(t.line(i)); if d != -1 { return (n, d); } n += 1; if n == 20 { return (n, 0); } } (n, -1) };
    let (above, before) = look(&mut (0..at).rev());
    let (below, after) = look(&mut (at + 1..t.len().max(at + 1)));
    let below = if own == -1 { 1 + below } else { 0 };
    let blanks = above + below;
    let mut p = 0;
    if before == -1 && above == 0 { p += 1; }
    if end { p += 21; }
    p += -30 * blanks + 6 * below;
    let d = if own != -1 { own } else { after };
    let any = blanks != 0;
    if d == -1 || before == -1 || d == before {} else if d > before { p += if any { 10 } else { -4 }; } else if after != -1 && after > d { p += if any { 17 } else { 24 }; } else { p += if any { 17 } else { 23 }; }
    (d, p)
}
fn settle(t: &mut Text, o: &mut Text, redo: Option<usize>, by_indent: bool) {
    let (mut g, mut h) = (Group::first(t), Group::first(o));
    loop {
        if g.end != g.start {
            let was = g;
            let (mut size, mut top, mut fit);
            loop {
                size = g.end - g.start;
                fit = false;
                while g.up(t) { h.back(o); }
                top = g.end;
                if h.end > h.start { fit = true; }
                while g.down(t) { h.next(o); if h.end > h.start { fit = true; } }
                if size == g.end - g.start { break; }
            }
            if g.end == top {} else if fit { while h.end == h.start { g.up(t); h.back(o); } } else if by_indent {
                let mut s = top.max(g.end - size - 1).max(g.end - 100);
                let mut best: Option<(isize, i32, i32)> = None;
                while s <= g.end {
                    let (a, b) = (cut(t, s as usize), cut(t, (s - size) as usize));
                    let (d, p) = (a.0 + b.0, a.1 + b.1);
                    if best.map_or(true, |x| 60 * (d - x.1).signum() + p - x.2 <= 0) { best = Some((s, d, p)); }
                    s += 1;
                }
                while g.end > best.unwrap().0 { g.up(t); h.back(o); }
            }
            // Changes that met may have lines in common now.
            if let (true, Some(kinds), true) = (h.end != h.start, redo, g != was) { myers(t, o, Area { a: g.start as usize, a_end: g.end as usize, b: h.start as usize, b_end: h.end as usize }, kinds); }
        }
        if !g.next(t) { return; }
        h.next(o);
    }
}
/// Lines i.. of one text, n of them, in place of j.., m of them, of the other.
#[derive(Clone, Copy, Debug)]
pub struct Change { pub i: usize, pub n: usize, pub j: usize, pub m: usize }
#[derive(Clone, Copy, PartialEq)]
pub enum Way { Histogram, Myers, /** Myers without moving changes by their indent. */ Plain }
/// Without the end that both share, in blocks of 1024 but whole lines. Git does this where no unchanged lines are printed, which can change what it finds.
pub fn trim<'a>(a: &'a [u8], b: &'a [u8]) -> (&'a [u8], &'a [u8]) {
    let (mut n, least) = (0, a.len().min(b.len()));
    while n + 1024 <= least && a[a.len() - n - 1024..a.len() - n] == b[b.len() - n - 1024..b.len() - n] { n += 1024; }
    let keep = if n == 0 { 0 } else { rt::memchr(&a[a.len() - n..], b'\n').map_or(n, |k| k + 1) };
    (&a[..a.len() - n + keep], &b[..b.len() - n + keep])
}
pub fn compare<'a>(a: &'a [u8], b: &'a [u8], way: Way) -> (Text<'a>, Text<'a>, Vec<Change>) {
    let (mut x, mut y) = (Text::new(a), Text::new(b));
    let kinds = number(&mut x, &mut y);
    let all = Area { a: 0, a_end: x.len(), b: 0, b_end: y.len() };
    if way == Way::Histogram { histogram(&mut x, &mut y, kinds); } else { myers(&mut x, &mut y, all, kinds); }
    let redo = if way == Way::Histogram { Some(kinds) } else { None };
    settle(&mut x, &mut y, redo, way != Way::Plain);
    settle(&mut y, &mut x, redo, way != Way::Plain);
    let (mut v, mut i, mut j) = (vec![], 0, 0);
    while i < x.len() || j < y.len() {
        if x.is(i as isize) || y.is(j as isize) {
            let (i0, j0) = (i, j);
            while x.is(i as isize) { i += 1; }
            while y.is(j as isize) { j += 1; }
            v.push(Change { i: i0, n: i - i0, j: j0, m: j - j0 });
        } else { i += 1; j += 1; }
    }
    (x, y, v)
}
fn heading(l: &[u8]) -> Option<&[u8]> { if !l.first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_' || *c == b'$') { return None; } let mut l = &l[..l.len().min(80)]; while l.last().is_some_and(|c| blank(*c)) { l = &l[..l.len() - 1]; } Some(l) }
/// The patch, with n unchanged lines around changes.
pub fn hunks(x: &Text, y: &Text, v: &[Change], n: usize, o: &mut Vec<u8>) {
    let put = |o: &mut Vec<u8>, c: u8, l: &[u8]| { o.push(c); o.extend_from_slice(l); if l.last() != Some(&b'\n') { o.extend_from_slice(b"\n\\ No newline at end of file\n"); } };
    let (mut k, mut title, mut seen): (usize, &[u8], isize) = (0, b"", -1);
    while k < v.len() {
        let mut e = k;
        while e + 1 < v.len() && v[e + 1].i - (v[e].i + v[e].n) <= n.saturating_mul(2) { e += 1; }
        let (first, last) = (v[k], v[e]);
        let (s1, s2) = (first.i.saturating_sub(n), first.j.saturating_sub(n));
        let tail = n.min(x.len() - (last.i + last.n)).min(y.len() - (last.j + last.m));
        let (e1, e2) = (last.i + last.n + tail, last.j + last.m + tail);
        let mut l = s1 as isize - 1;
        while l > seen { if let Some(t) = heading(x.line(l as usize)) { title = t; break; } l -= 1; }
        seen = s1 as isize - 1;
        let range = |s: usize, c: usize| if c == 1 { format!("{}", s + 1) } else { format!("{},{}", if c == 0 { s } else { s + 1 }, c) };
        let mut h = format!("@@ -{} +{} @@", range(s1, e1 - s1), range(s2, e2 - s2)).into_bytes();
        if !title.is_empty() { h.push(b' '); h.extend_from_slice(title); }
        // Up to the first broken character.
        if let Err(e) = core::str::from_utf8(&h) { h.truncate(e.valid_up_to()); }
        o.extend(h);
        o.push(b'\n');
        let mut j = s2;
        for c in &v[k..=e] {
            while j < c.j { put(o, b' ', y.line(j)); j += 1; }
            for i in c.i..c.i + c.n { put(o, b'-', x.line(i)); }
            for i in c.j..c.j + c.m { put(o, b'+', y.line(i)); }
            j = c.j + c.m;
        }
        while j < e2 { put(o, b' ', y.line(j)); j += 1; }
        k = e + 1;
    }
}
