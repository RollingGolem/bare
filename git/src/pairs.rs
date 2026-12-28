// Which files differ: between two trees, a tree and the index, or either and the files on disk. And which of them were renamed.
use crate::{other, repo::*, store::*};
use alloc::{collections::BTreeMap, sync::Arc};
use bare::{prelude::*, rt, sys::{self, Stat}, thread};
use core::{cmp::Ordering::*, sync::atomic::Ordering::Relaxed};

/// One side of a comparison; mode 0 is no file.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Side { pub mode: u32, pub oid: Oid, /** What is on disk; its id isn't known. */ pub disk: bool }
pub const NIL: Side = Side { mode: 0, oid: [0; 20], disk: false };
#[derive(Clone, Debug)]
pub struct Pair { pub old: Side, pub new: Side, /** The old name. */ pub from: Vec<u8>, pub path: Vec<u8>, /** A, D, M, R, T or U. */ pub status: u8, /** Of 60000. */ pub score: u32 }
impl Pair {
    pub fn new(path: Vec<u8>, old: Side, new: Side) -> Pair { let status = if old.mode == 0 { b'A' } else if new.mode == 0 { b'D' } else if (old.mode ^ new.mode) & 0o170000 != 0 { b'T' } else { b'M' }; Pair { old, new, from: path.clone(), path, status, score: 0 } }
}
/// Paths that were asked for; empty is all.
pub type Paths = Vec<Vec<u8>>;
pub fn wanted(p: &Paths, f: &[u8]) -> bool { p.is_empty() || p.iter().any(|p| p.is_empty() || f == &p[..] || f.len() > p.len() && f[p.len()] == b'/' && f.starts_with(p)) }
/// Whether something in this folder may be wanted.
pub fn inside(p: &Paths, d: &[u8]) -> bool { wanted(p, d) || p.iter().any(|p| p.len() > d.len() && p[d.len()] == b'/' && p.starts_with(d)) }

const DIR: u32 = 0o40000;
/// Trees sort folders as if their names ended in a slash.
fn order(a: &[u8], ad: bool, b: &[u8], bd: bool) -> core::cmp::Ordering { let n = a.len().min(b.len()); a[..n].cmp(&b[..n]).then_with(|| { let c = |x: &[u8], d: bool| x.get(n).copied().unwrap_or(if d { b'/' } else { 0 }); c(a, ad).cmp(&c(b, bd)) }) }
fn load(r: &Repo, o: Option<Oid>) -> Data { match o { Some(o) => match r.store.read(&o) { Some((Kind::Tree, d)) => d, _ => other() }, None => Arc::new(vec![]) } }
pub fn trees(r: &Repo, a: Option<Oid>, b: Option<Oid>, base: &[u8], want: &Paths, out: &mut Vec<Pair>) {
    if a == b { return; }
    if base.len() > 4000 { other() }
    let (da, db) = (load(r, a), load(r, b));
    let (mut x, mut y) = (entries(&da).peekable(), entries(&db).peekable());
    let side = |e: &Entry| Side { mode: e.mode, oid: *e.oid, disk: false };
    loop {
        let o = match (x.peek(), y.peek()) { (None, None) => return, (Some(_), None) => Less, (None, Some(_)) => Greater, (Some(p), Some(q)) => order(p.name, p.mode == DIR, q.name, q.mode == DIR) };
        let p = if o != Greater { x.next() } else { None };
        let q = if o != Less { y.next() } else { None };
        if let (Some(p), Some(q)) = (&p, &q) { if p.oid == q.oid && p.mode == q.mode { continue; } }
        let n = p.as_ref().or(q.as_ref()).unwrap();
        let path = [base, n.name].concat();
        if n.mode == DIR {
            if !inside(want, &path) { continue; }
            trees(r, p.map(|p| *p.oid), q.map(|q| *q.oid), &[&path[..], b"/"].concat(), want, out);
        } else if wanted(want, &path) { out.push(Pair::new(path, p.as_ref().map_or(NIL, side), q.as_ref().map_or(NIL, side))); }
    }
}
/// A tree against the index.
pub fn staged(r: &Repo, tree: Option<Oid>, ix: &Index, want: &Paths) -> Vec<Pair> {
    let mut out = vec![];
    against(r, tree, ix, (0, ix.files.len()), &[], ix.root.as_ref(), want, &mut out);
    out
}
fn against(r: &Repo, tree: Option<Oid>, ix: &Index, (mut i, end): (usize, usize), base: &[u8], known: Option<&Known>, want: &Paths, out: &mut Vec<Pair>) {
    if let (Some(t), Some(k)) = (&tree, known.and_then(|k| k.oid)) { if t == k { return; } }
    let d = load(r, tree);
    let mut x = entries(&d).peekable();
    loop {
        // The next name here in the index: a file, or a folder with all that is in it.
        let f = if i < end { let p = &ix.files[i].path[base.len()..]; Some(match sys::find_byte(p, b'/') { Some(k) => (&p[..k], true), None => (p, false) }) } else { None };
        let o = match (x.peek(), &f) { (None, None) => return, (Some(_), None) => Less, (None, Some(_)) => Greater, (Some(p), Some(q)) => order(p.name, p.mode == DIR, q.0, q.1) };
        let p = if o != Greater { x.next() } else { None };
        let path = [base, p.as_ref().map_or_else(|| f.unwrap().0, |p| p.name)].concat();
        let old = p.as_ref().map_or(NIL, |e| Side { mode: e.mode, oid: *e.oid, disk: false });
        if o == Less {
            if old.mode == DIR { if inside(want, &path) { trees(r, Some(old.oid), None, &[&path[..], b"/"].concat(), want, out); } } else if wanted(want, &path) { out.push(Pair::new(path, old, NIL)); }
            continue;
        }
        if f.unwrap().1 {
            let sub = [&path[..], b"/"].concat();
            let k = known.and_then(|k| k.child(&path[base.len()..]));
            let n = match k {
                Some(k) if k.oid.is_some() => {
                    let next = i + k.files;
                    if next > end || !ix.files[next - 1].path.starts_with(&sub) || next < end && ix.files[next].path.starts_with(&sub) { other() }
                    k.files
                }
                _ => ix.files[i..end].partition_point(|f| f.path.starts_with(&sub)),
            };
            if inside(want, &path) { against(r, p.map(|p| *p.oid), ix, (i, i + n), &sub, k, want, out); }
            i += n;
            continue;
        }
        let e = &ix.files[i];
        i += 1;
        if e.stage > 0 { while i < end && ix.files[i].path == e.path { i += 1; } if wanted(want, &path) { let mut q = Pair::new(path, NIL, NIL); q.status = b'U'; out.push(q); } continue; }
        let new = Side { mode: e.mode, oid: *e.oid, disk: false };
        if old != new && wanted(want, &path) { out.push(Pair::new(path, old, new)); }
    }
}
/// A file's text on disk, or where a link leads.
pub fn on_disk(r: &Repo, path: &[u8], mode: u32) -> Option<Vec<u8>> {
    let p = [&r.root[..], b"/", path].concat();
    if mode & 0o170000 == 0o120000 && r.is("core.symlinks", true) {
        let mut b = vec![0u8; 4096];
        let n = unsafe { rt::call(89, sys::cstr(&p).as_ptr() as usize, b.as_mut_ptr() as usize, 4096, 0, 0, 0) }; // readlink
        if n < 0 { return None; }
        b.truncate(n as usize);
        return Some(b);
    }
    let t = sys::read_file(&p).ok()?;
    if r.text.load(Relaxed) && sys::find(&t, b"\r\n").is_some() { other() }
    Some(t)
}
/// Files of the index that are different on disk: their place, and the new mode, or 0 if they're gone.
/// The second is how many had been touched, though they're the same.
pub fn changed(r: &Repo, ix: &Index, want: &Paths) -> (Vec<(usize, u32)>, usize) {
    if ix.files.iter().any(|f| f.mode & 0o170000 == 0o160000) { other() } // submodules
    let (exec, links) = (r.is("core.filemode", true), r.is("core.symlinks", true));
    let root = unsafe { sys::open(sys::cstr(&r.root).as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) };
    // Folders that have become links hold none of our files.
    let (mut last, mut away): (&[u8], Vec<&[u8]>) = (b"", vec![]);
    for f in &ix.files {
        let d = &f.path[..rt::memrchr(f.path, b'/').unwrap_or(0)];
        if d == last || d.is_empty() || last.len() > d.len() && last[d.len()] == b'/' && last.starts_with(d) { continue; }
        last = d;
        let mut k = 0;
        while k <= d.len() { k += sys::find_byte(&d[k..], b'/').unwrap_or(d.len() - k); if k > 0 && !away.contains(&&d[..k]) && sys::stat_at(root, &sys::cstr(&d[..k]), false).is_ok_and(|s| s.mode & 0o170000 == 0o120000) { away.push(&d[..k]); } k += 1; }
    }
    let one = |i: usize| -> (u32, bool, bool) {
        let f = &ix.files[i];
        // Mode, different, touched.
        if f.stage > 0 || f.fixed || !wanted(want, f.path) { return (f.mode, false, false); }
        if away.iter().any(|a| f.path.len() > a.len() && f.path[a.len()] == b'/' && f.path.starts_with(a)) { return (0, true, false); }
        let s: Stat = match sys::stat_at(root, &sys::cstr(f.path), false) { Ok(s) => s, Err(sys::ENOENT | 20) => return (0, true, false), Err(_) => other() };
        let kind = s.mode & 0o170000;
        if kind == DIR { if sys::do_stat(&[&r.root[..], b"/", f.path, b"/.git"].concat(), false).is_some() { other() } return (0, true, false); }
        let was = f.mode & 0o170000;
        let mode = if kind == 0o120000 { 0o120000 } else if kind != sys::S_IFREG { return (0, true, false) } else if !links && was == 0o120000 { f.mode } else if !exec { if was == sys::S_IFREG { f.mode } else { 0o100644 } } else if s.mode & 0o100 != 0 { 0o100755 } else { 0o100644 };
        if mode != f.mode { return (mode, true, false); }
        let n = |k: usize| be32(&f.stat[k * 4..]);
        let same = n(0) == s.ctime as u32 && n(2) == s.mtime as u32 && n(5) == s.ino as u32 && n(7) == s.uid && n(8) == s.gid && n(9) == s.size as u32;
        // Written in the same second as the index, it may have changed since without a trace.
        let sure = ix.time.0 > s.mtime as u32 && (s.size != 0 || *f.oid == EMPTY);
        if same && sure { return (mode, false, false); }
        if n(9) != s.size as u32 && n(9) != 0 && !r.text.load(Relaxed) { return (mode, true, false); }
        let t = on_disk(r, f.path, mode).unwrap_or_else(|| other());
        if hash(Kind::Blob, &t) == *f.oid { (mode, false, !same) } else { (mode, true, false) }
    };
    let mut v: Vec<(usize, (u32, bool, bool))> = (0..ix.files.len()).map(|i| (i, (0, false, false))).collect();
    thread::each(&mut v, 800, &|x| x.1 = one(x.0));
    unsafe { sys::close(root) };
    (v.iter().filter(|x| x.1.1).map(|x| (x.0, x.1.0)).collect(), v.iter().filter(|x| x.1.2).count())
}
const EMPTY: Oid = [0xe6, 0x9d, 0xe2, 0x9b, 0xb2, 0xd1, 0xd6, 0x43, 0x4b, 0x8b, 0x29, 0xae, 0x77, 0x5a, 0xd8, 0xc2, 0xe4, 0x8c, 0x53, 0x91];
fn disk(mode: u32) -> Side { if mode == 0 { NIL } else { Side { mode, oid: [0; 20], disk: true } } }
/// The index, or a tree, against what is on disk.
pub fn unstaged(r: &Repo, ix: &Index, tree: Option<Option<Oid>>, want: &Paths) -> Vec<Pair> {
    let (c, touched) = changed(r, ix, want);
    // Then the original goes over them once and writes the new times down, which spares everyone reading them again.
    if touched > 0 { other() }
    let side = |f: &File| Side { mode: f.mode, oid: *f.oid, disk: false };
    let Some(tree) = tree else { return c.iter().map(|&(i, m)| Pair::new(ix.files[i].path.to_vec(), side(&ix.files[i]), disk(m))).collect(); };
    let mut all: BTreeMap<Vec<u8>, Pair> = staged(r, tree, ix, want).into_iter().map(|p| (p.path.clone(), p)).collect();
    for (i, m) in c {
        let f = &ix.files[i];
        let old = all.get(f.path).map_or(side(f), |p| p.old);
        all.remove(f.path);
        if old.mode == 0 && m == 0 { continue; }
        // Back to what the tree has.
        if m == old.mode && on_disk(r, f.path, m).is_some_and(|t| hash(Kind::Blob, &t) == old.oid) { continue; }
        all.insert(f.path.to_vec(), Pair::new(f.path.to_vec(), old, disk(m)));
    }
    all.into_values().collect()
}
pub fn text(r: &Repo, s: &Side, path: &[u8]) -> Data {
    if s.mode == 0 { return Arc::new(vec![]); }
    if s.mode & 0o170000 == 0o160000 { return Arc::new([b"Subproject commit ", &hex(&s.oid)[..], b"\n"].concat()); }
    if s.disk { return Arc::new(on_disk(r, path, s.mode).unwrap_or_else(|| other())); }
    r.store.read(&s.oid).unwrap_or_else(|| other()).1
}
pub fn binary(t: &[u8]) -> bool { rt::memchr(&t[..t.len().min(8000)], 0).is_some() }

// ---- renames: Git's rules, as the result has to be the same ----
const FULL: u32 = 60000;
fn base(p: &[u8]) -> &[u8] { &p[rt::memrchr(p, b'/').map_or(0, |k| k + 1)..] }
/// How much of a text falls to each hash of its lines, or of 64 bytes.
fn weights(t: &[u8]) -> Vec<(u32, u32)> {
    let words = !binary(t);
    let mut v: Vec<(u32, u32)> = Vec::with_capacity(t.len() / 24 + 1);
    let (mut a, mut b, mut n) = (0u32, 0u32, 0u32);
    for (i, c) in t.iter().enumerate() {
        if words && *c == b'\r' && t.get(i + 1) == Some(&b'\n') { continue; }
        let old = a;
        a = (a << 7 ^ b >> 25).wrapping_add(*c as u32);
        b = b << 7 ^ old >> 25;
        n += 1;
        if n < 64 && *c != b'\n' { continue; }
        v.push((a.wrapping_add(b.wrapping_mul(0x61)) % 107927, n));
        (a, b, n) = (0, 0, 0);
    }
    if n > 0 { v.push((a.wrapping_add(b.wrapping_mul(0x61)) % 107927, n)); }
    v.sort_unstable();
    v.dedup_by(|x, y| x.0 == y.0 && { y.1 += x.1; true });
    v
}
struct Side2 { at: usize, size: usize, weights: Option<Vec<(u32, u32)>> }
pub fn renames(r: &Repo, v: Vec<Pair>) -> Vec<Pair> {
    let file = |s: &Side| s.mode & 0o170000 == sys::S_IFREG;
    let mut v = v;
    if !v.iter().any(|p| p.status == b'A') || !v.iter().any(|p| p.status == b'D') { return v; }
    // What is on disk needs an id for this.
    for p in v.iter_mut() { if p.status == b'A' && p.new.disk { p.new.oid = hash(Kind::Blob, &text(r, &p.new, &p.path)); } }
    let src: Vec<usize> = (0..v.len()).filter(|i| v[*i].status == b'D').collect();
    let dst: Vec<usize> = (0..v.len()).filter(|i| v[*i].status == b'A').collect();
    let mut used = vec![false; v.len()];
    let mut to: Vec<Option<(usize, u32)>> = vec![None; v.len()];
    // The same content. One with the same name is best.
    let mut by: BTreeMap<Oid, Vec<usize>> = BTreeMap::new();
    for &s in &src { by.entry(v[s].old.oid).or_default().push(s); }
    for &d in &dst {
        let Some(l) = by.get(&v[d].new.oid) else { continue };
        let mut best: Option<(usize, bool)> = None;
        for &s in l.iter() {
            if used[s] || (!file(&v[s].old) || !file(&v[d].new)) && v[s].old.mode != v[d].new.mode { continue; }
            let same = base(&v[s].path) == base(&v[d].path);
            if best.map_or(true, |b| same && !b.1) { best = Some((s, same)); }
            if same { break; }
        }
        if let Some((s, _)) = best { used[s] = true; to[d] = Some((s, FULL)); }
    }
    let size = |i: usize, new: bool| { let s = if new { &v[i].new } else { &v[i].old }; if s.disk { text(r, s, &v[i].path).len() } else { r.store.stat(&s.oid).unwrap_or_else(|| other()).1 } };
    let mut a: Vec<Side2> = src.iter().filter(|s| !used[**s]).map(|&at| Side2 { at, size: size(at, false), weights: None }).collect();
    let mut b: Vec<Side2> = dst.iter().filter(|d| to[**d].is_none()).map(|&at| Side2 { at, size: size(at, true), weights: None }).collect();
    // With many, what to compare them by is worked out for all at once.
    if a.len() * b.len() > 8 {
        thread::each(&mut a, 2, &|x| if file(&v[x.at].old) { x.weights = Some(weights(&text(r, &v[x.at].old, &v[x.at].path))); });
        thread::each(&mut b, 2, &|x| if file(&v[x.at].new) { x.weights = Some(weights(&text(r, &v[x.at].new, &v[x.at].path))); });
    }
    let weigh = |x: &mut Side2, new: bool| if x.weights.is_none() { x.weights = Some(weights(&text(r, if new { &v[x.at].new } else { &v[x.at].old }, &v[x.at].path))); };
    let far = |x: &Side2, y: &Side2, least: u32| { let (max, min) = (x.size.max(y.size) as u64, x.size.min(y.size) as u64); !file(&v[x.at].old) || !file(&v[y.at].new) || max * ((FULL - least) as u64) < (max - min) * FULL as u64 || y.size == 0 };
    let score = |x: &Side2, y: &Side2| -> u32 {
        let (p, q) = (x.weights.as_ref().unwrap(), y.weights.as_ref().unwrap());
        let (mut i, mut j, mut sum) = (0, 0, 0u64);
        while i < p.len() && j < q.len() { match p[i].0.cmp(&q[j].0) { Less => i += 1, Greater => j += 1, _ => { sum += p[i].1.min(q[j].1) as u64; i += 1; j += 1; } } }
        (sum * FULL as u64 / x.size.max(y.size) as u64) as u32
    };
    // Names that are there once on each side go together if they are fairly alike.
    let (mut na, mut nb): (BTreeMap<&[u8], Option<usize>>, BTreeMap<&[u8], Option<usize>>) = Default::default();
    for (i, x) in a.iter().enumerate() { na.entry(base(&v[x.at].path)).and_modify(|e| *e = None).or_insert(Some(i)); }
    for (i, x) in b.iter().enumerate() { nb.entry(base(&v[x.at].path)).and_modify(|e| *e = None).or_insert(Some(i)); }
    for i in 0..a.len() {
        let n = base(&v[a[i].at].path);
        if let (Some(Some(_)), Some(Some(j))) = (na.get(n), nb.get(n)) { if far(&a[i], &b[*j], 45000) { continue; } weigh(&mut a[i], false); weigh(&mut b[*j], true); let s = score(&a[i], &b[*j]); if s >= 45000 { used[a[i].at] = true; to[b[*j].at] = Some((a[i].at, s)); } }
    }
    a.retain(|x| !used[x.at]);
    b.retain(|x| to[x.at].is_none());
    if a.len() * b.len() > 1_000_000 { other() }
    // Of all others, the four best for each file; then the best of all first.
    let worse = |x: &(u32, bool, usize, usize), y: &(u32, bool, usize, usize)| y.0.cmp(&x.0).then(y.1.cmp(&x.1));
    if a.len() * b.len() <= 8 { for x in a.iter_mut() { weigh(x, false); } for y in b.iter_mut() { weigh(y, true); } }
    type Four = [Option<(u32, bool, usize, usize)>; 4];
    let mut best: Vec<(&Side2, Four)> = b.iter().map(|y| (y, [None; 4])).collect();
    thread::each(&mut best, (4000 / a.len().max(1)).max(1), &|(y, m)| {
        let after = |x: &Option<_>, y: &Option<_>| match (x, y) { (None, y) => y.is_some(), (_, None) => false, (Some(x), Some(y)) => worse(x, y) == Greater };
        for x in &a {
            let o = Some((if far(x, y, 30000) { 0 } else { score(x, y) }, base(&v[x.at].path) == base(&v[y.at].path), x.at, y.at));
            let mut w = 0;
            for i in 1..4 { if after(&m[i], &m[w]) { w = i; } }
            if after(&m[w], &o) { m[w] = o; }
        }
    });
    let mut all: Vec<_> = best.into_iter().flat_map(|x| x.1).flatten().collect();
    all.sort_by(worse);
    for (s, _, x, y) in all { if s < 30000 { break; } if to[y].is_none() && !used[x] { used[x] = true; to[y] = Some((x, s)); } }
    let from: Vec<Option<(Side, Vec<u8>, u32)>> = to.iter().map(|t| t.map(|(s, n)| (v[s].old, v[s].path.clone(), n))).collect();
    v.into_iter().zip(from).enumerate().filter(|(i, _)| !used[*i]).map(|(_, (mut p, f))| { if let Some((old, name, n)) = f { p.old = old; p.from = name; p.score = n; p.status = b'R'; } p }).collect()
}
