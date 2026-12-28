// Where a repository keeps its objects: loose files and packs, which are read in place.
use crate::{graph::{multi_index, Graph}, repo::Commit};
use bare::{prelude::*, rt, sys, thread::{self, Lock}};
use alloc::{collections::BTreeMap, sync::Arc};
use core::arch::x86_64::*;
use zip::{inflate, some};

pub type Oid = [u8; 20];
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Commit = 1, Tree, Blob, Tag }
impl Kind { pub fn name(self) -> &'static str { match self { Kind::Commit => "commit", Kind::Tree => "tree", Kind::Blob => "blob", Kind::Tag => "tag" } } }

/// A file in memory for as long as the program runs.
pub fn map(path: &[u8]) -> Option<&'static [u8]> {
    unsafe {
        let fd = sys::open(sys::cstr(path).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0);
        if fd < 0 { return None; }
        let n = sys::do_fstat(fd).map_or(0, |s| s.size as usize);
        let p = if n == 0 { 0 } else { rt::call(9, 0, n, 1, 2, fd as usize, 0) }; // mmap, PROT_READ, MAP_PRIVATE
        sys::close(fd);
        if p < 0 { return None; }
        Some(if n == 0 { &[] } else { core::slice::from_raw_parts(p as *const u8, n) })
    }
}
pub fn be32(b: &[u8]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }
pub fn hex(o: &[u8]) -> Vec<u8> { let mut v = vec![]; put_hex(&mut v, o, 2 * o.len()); v }
pub fn put_hex(v: &mut Vec<u8>, o: &[u8], digits: usize) {
    let n = digits.min(o.len() * 2);
    let end = v.len() + n;
    v.reserve(n + (n & 1));
    for &b in &o[..n.div_ceil(2)] { v.push(b"0123456789abcdef"[b as usize >> 4]); v.push(b"0123456789abcdef"[b as usize & 15]); }
    v.truncate(end);
}
static NIBBLE: [u8; 256] = { let mut t = [255; 256]; let mut i = 0; while i < 16 { t[b"0123456789abcdef"[i] as usize] = i as u8; t[b"0123456789ABCDEF"[i] as usize] = i as u8; i += 1; } t };
pub fn nibble(c: u8) -> Option<u8> { match NIBBLE[c as usize] { 255 => None, n => Some(n) } }
pub fn unhex(s: &[u8]) -> Option<Oid> { let s: &[u8; 40] = s.try_into().ok()?; let (mut o, mut bad) = ([0; 20], 0); for i in 0..20 { let (a, b) = (NIBBLE[s[2 * i] as usize], NIBBLE[s[2 * i + 1] as usize]); bad |= a | b; o[i] = a << 4 | b & 15; } if bad < 16 { Some(o) } else { None } }

// ---- SHA-1 ----
pub struct Sha { h: [u32; 5], buf: [u8; 64], n: u64 }
impl Sha {
    pub fn new() -> Sha { Sha { h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0], buf: [0; 64], n: 0 } }
    pub fn add(&mut self, mut b: &[u8]) {
        let k = (self.n % 64) as usize;
        self.n += b.len() as u64;
        if k > 0 { let t = b.len().min(64 - k); self.buf[k..k + t].copy_from_slice(&b[..t]); b = &b[t..]; if k + t < 64 { return; } let x = self.buf; blocks(&mut self.h, &x); }
        let full = b.len() & !63;
        blocks(&mut self.h, &b[..full]);
        self.buf[..b.len() - full].copy_from_slice(&b[full..]);
    }
    pub fn end(mut self) -> Oid {
        let n = self.n;
        let mut pad = [0u8; 72];
        pad[0] = 0x80;
        let k = 1 + (119 - (n % 64) as usize) % 64;
        pad[k..k + 8].copy_from_slice(&(n * 8).to_be_bytes());
        self.add(&pad[..k + 8]);
        let mut o = [0; 20];
        for (i, w) in self.h.iter().enumerate() { o[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes()); }
        o
    }
}
fn blocks(h: &mut [u32; 5], b: &[u8]) {
    if b.is_empty() { return; }
    if rt::cpu().sha() { unsafe { blocks_ni(h, b) } } else { for c in b.chunks_exact(64) { block(h, c); } }
}
fn block(h: &mut [u32; 5], c: &[u8]) {
    let mut w = [0u32; 80];
    for i in 0..16 { w[i] = be32(&c[i * 4..]); }
    for i in 16..80 { w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1); }
    let [mut a, mut b, mut c, mut d, mut e] = *h;
    for (i, w) in w.iter().enumerate() {
        let (f, k) = match i / 20 { 0 => (b & c | !b & d, 0x5A827999), 1 => (b ^ c ^ d, 0x6ED9EBA1), 2 => (b & c | b & d | c & d, 0x8F1BBCDC), _ => (b ^ c ^ d, 0xCA62C1D6u32) };
        let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
    }
    for (x, y) in h.iter_mut().zip([a, b, c, d, e]) { *x = x.wrapping_add(y); }
}
#[target_feature(enable = "sha,sse4.1,ssse3")]
unsafe fn blocks_ni(h: &mut [u32; 5], b: &[u8]) {
    let mask = _mm_set_epi64x(0x0001020304050607, 0x08090a0b0c0d0e0f);
    let mut abcd = _mm_shuffle_epi32(_mm_loadu_si128(h.as_ptr() as *const __m128i), 0x1B);
    let mut e = _mm_set_epi32(h[4] as i32, 0, 0, 0);
    for c in b.chunks_exact(64) {
        let (a0, e0) = (abcd, e);
        let mut m = [_mm_setzero_si128(); 4];
        for i in 0..4 { m[i] = _mm_shuffle_epi8(_mm_loadu_si128(c.as_ptr().add(i * 16) as *const __m128i), mask); }
        let mut e1 = _mm_add_epi32(e, m[0]);
        // Four rounds at a time, twenty groups.
        for i in 0..20usize {
            if i >= 4 { let k = i % 4; m[k] = _mm_sha1msg2_epu32(_mm_xor_si128(_mm_sha1msg1_epu32(m[k], m[(k + 1) % 4]), m[(k + 2) % 4]), m[(k + 3) % 4]); }
            if i > 0 { e1 = _mm_sha1nexte_epu32(e, m[i % 4]); }
            e = abcd;
            abcd = match i / 5 { 0 => _mm_sha1rnds4_epu32(abcd, e1, 0), 1 => _mm_sha1rnds4_epu32(abcd, e1, 1), 2 => _mm_sha1rnds4_epu32(abcd, e1, 2), _ => _mm_sha1rnds4_epu32(abcd, e1, 3) };
        }
        e = _mm_sha1nexte_epu32(e, e0);
        abcd = _mm_add_epi32(abcd, a0);
    }
    _mm_storeu_si128(h.as_mut_ptr() as *mut __m128i, _mm_shuffle_epi32(abcd, 0x1B));
    h[4] = _mm_extract_epi32(e, 3) as u32;
}
pub fn hash(kind: Kind, b: &[u8]) -> Oid { let mut s = Sha::new(); s.add(format!("{} {}\0", kind.name(), b.len()).as_bytes()); s.add(b); s.end() }

// ---- packs ----
struct Pack { idx: &'static [u8], n: usize, path: Vec<u8>, data: Lock<Option<&'static [u8]>>, rev: Lock<Option<&'static [[u8; 4]]>> }
impl Pack {
    fn fan(&self, b: usize) -> usize { be32(&self.idx[8 + b * 4..]) as usize }
    fn oid(&self, i: usize) -> &'static Oid { let at = 1032 + i * 20; self.idx[at..at + 20].try_into().unwrap() }
    /// Where an id is, or would be.
    fn place(&self, o: &[u8]) -> Result<usize, usize> {
        let (mut a, mut b) = (if o[0] == 0 { 0 } else { self.fan(o[0] as usize - 1) }, self.fan(o[0] as usize));
        let key = be32(o);
        while a < b {
            let m = (a + b) / 2;
            let x = self.oid(m);
            match be32(x).cmp(&key).then_with(|| x[4..].cmp(&o[4..])) { core::cmp::Ordering::Less => a = m + 1, core::cmp::Ordering::Greater => b = m, _ => return Ok(m) }
        }
        Err(a)
    }
    fn offset(&self, i: usize) -> usize {
        let small = 1032 + self.n * 24;
        let o = be32(&self.idx[small + i * 4..]);
        if o >> 31 == 0 { return o as usize; }
        let at = small + self.n * 4 + (o & 0x7FFF_FFFF) as usize * 8;
        // Beyond any pack if it's damaged.
        self.idx.get(at..at + 8).map_or(usize::MAX >> 1, |b| (be32(b) as usize) << 32 | be32(&b[4..]) as usize)
    }
    fn data(&self) -> &'static [u8] { self.data.with(|d| *d.get_or_insert_with(|| map(&self.path).filter(|d| d.len() > 32 && &d[..4] == b"PACK" && be32(&d[8..]) as usize == self.n).unwrap_or(&[]))) }
    fn reverse(&self) -> &'static [[u8; 4]] {
        self.rev.with(|d| *d.get_or_insert_with(|| {
            let name = [&self.path[..self.path.len() - 4], b"rev"].concat();
            map(&name).filter(|r| r.len() == 52 + self.n * 4 && r.starts_with(b"RIDX\0\0\0\x01\0\0\0\x01")
                && r[r.len() - 40..r.len() - 20] == self.idx[self.idx.len() - 40..self.idx.len() - 20])
                .map_or(&[], |r| r[12..12 + self.n * 4].as_chunks().0)
        }))
    }
}
/// What an entry of a pack starts with: its type, its size, and where its data is.
enum Base { None(Kind), At(usize), Of(Oid) }
fn entry(d: &[u8], mut at: usize) -> Option<(Base, usize, usize)> {
    let mut c = *d.get(at)?;
    at += 1;
    let t = c >> 4 & 7;
    let (mut size, mut s) = ((c & 15) as usize, 4);
    while c & 128 != 0 { c = *d.get(at)?; at += 1; if s > 60 || s == 60 && c > 15 { return None; } size |= ((c & 127) as usize) << s; s += 7; }
    let base = match t {
        1 => Base::None(Kind::Commit), 2 => Base::None(Kind::Tree), 3 => Base::None(Kind::Blob), 4 => Base::None(Kind::Tag),
        6 => { let mut c = *d.get(at)?; at += 1; let mut o = (c & 127) as usize; while c & 128 != 0 { c = *d.get(at)?; at += 1; o = (o + 1) << 7 | (c & 127) as usize; } if o == 0 { return None; } Base::At(o) }
        7 => { let o = d.get(at..at + 20)?.try_into().ok()?; at += 20; Base::Of(o) }
        _ => return None,
    };
    Some((base, size, at))
}
fn varint(d: &[u8], i: &mut usize) -> Option<usize> { let (mut n, mut s) = (0, 0); loop { let c = *d.get(*i)?; *i += 1; n |= ((c & 127) as usize) << s; if c & 128 == 0 { return Some(n); } s += 7; } }
/// One step of a change: where in the base to copy from, or None for the bytes just read; and how many.
fn step(d: &[u8], i: &mut usize) -> Option<(Option<usize>, usize)> {
    let c = d[*i];
    *i += 1;
    if c & 128 == 0 { *i += c as usize; return if c == 0 || *i > d.len() { None } else { Some((None, c as usize)) }; }
    let (mut at, mut n) = (0, 0);
    for k in 0..4 { if c >> k & 1 != 0 { at |= (*d.get(*i)? as usize) << (8 * k); *i += 1; } }
    for k in 0..3 { if c >> (4 + k) & 1 != 0 { n |= (*d.get(*i)? as usize) << (8 * k); *i += 1; } }
    Some((Some(at), if n == 0 { 0x10000 } else { n }))
}
fn patch(base: &[u8], d: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0;
    if varint(d, &mut i)? != base.len() { return None; }
    let size = varint(d, &mut i)?;
    let mut o = Vec::with_capacity(size);
    while i < d.len() { match step(d, &mut i)? { (Some(s), n) => o.extend_from_slice(base.get(s..s + n)?), (None, n) => o.extend_from_slice(&d[i - n..i]) } }
    if o.len() == size { Some(o) } else { None }
}
pub type Data = Arc<Vec<u8>>;
// Nearby commits can be inflated independently. The walk still chooses each by its full ID.
const WINDOW: usize = 256 << 10;
const JOBS: usize = 4096;
struct Read { id: &'static Oid, row: u32, at: usize, size: usize, commit: Option<Box<Commit>> }
#[derive(Default)]
pub struct Ahead {
    pack: Option<usize>, rev: &'static [[u8; 4]], groups: Vec<Vec<u32>>,
    group: Option<usize>, jobs: Vec<Read>, slots: Vec<u16>, used: usize, wait: usize,
}
impl Ahead {
    fn open(&mut self, k: usize, p: &Pack, d: &[u8]) {
        self.pack = Some(k);
        self.group = None;
        self.groups.clear();
        self.rev = p.reverse();
        // Some writers don't leave a reverse index. Group offsets once for modest packs.
        if self.rev.is_empty() && p.n <= 2 << 20 && d.len() <= 16 << 30 {
            self.groups.resize_with(d.len().div_ceil(WINDOW), Vec::new);
            for i in 0..p.n {
                if let Some(g) = self.groups.get_mut(p.offset(i) / WINDOW) { g.push(i as u32); }
            }
        }
    }
    fn slot(&self, o: &Oid) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = be32(o) as usize & mask;
        while self.slots[i] != u16::MAX && self.jobs[self.slots[i] as usize].id != o { i = (i + 1) & mask; }
        i
    }
    fn take(&mut self, o: &Oid) -> Option<Box<Commit>> {
        if self.jobs.is_empty() { return None; }
        let i = self.slots[self.slot(o)] as usize;
        let c = self.jobs.get_mut(i)?.commit.take()?;
        self.used += 1;
        Some(c)
    }
    pub fn read(&mut self, s: &Store, o: &Oid) -> Option<Box<Commit>> {
        if let Some(d) = self.take(o) { return Some(d); }
        if self.wait > 0 { self.wait -= 1; return None; }
        let (k, at) = s.find(o)?;
        let p = &s.packs[k];
        let d = p.data();
        let group = at / WINDOW;
        if self.pack == Some(k) && self.group == Some(group) { return None; }
        if self.used * 4 < self.jobs.len() {
            self.wait = 128;
            self.used = self.jobs.len();
            return None;
        }
        if self.pack != Some(k) { self.open(k, p, d); }
        self.group = Some(group);
        self.jobs.clear();
        self.used = 0;
        self.slots.resize(JOBS * 2, u16::MAX);
        self.slots.fill(u16::MAX);
        let mut bytes = 0;
        let mut add = |a: &mut Ahead, i: usize, at: usize| {
            if d.get(at).is_none_or(|b| b & 0x70 != 0x10) { return; }
            if let Some((Base::None(Kind::Commit), size, at)) = entry(d, at) {
                if size > 16384 || a.jobs.len() >= JOBS || bytes >= 2 << 20 { return; }
                bytes += size;
                let id = p.oid(i);
                let slot = a.slot(id);
                a.slots[slot] = a.jobs.len() as u16;
                a.jobs.push(Read { id, row: i as u32, at, size, commit: None });
            }
        };
        if self.rev.is_empty() {
            for j in 0..self.groups.get(group)?.len() { let i = self.groups[group][j] as usize; add(self, i, p.offset(i)); }
        } else {
            let start = self.rev.partition_point(|x| { let i = be32(x) as usize; i < p.n && p.offset(i) / WINDOW < group });
            for x in &self.rev[start..] {
                let i = be32(x) as usize;
                if i >= p.n { break; }
                let off = p.offset(i);
                if off / WINDOW != group { break; }
                add(self, i, off);
            }
        }
        let min = (self.jobs.len() / 4).max(64);
        thread::each(&mut self.jobs, min, &|j| {
            let Some(data) = inflate(&d[j.at..], j.size) else { return };
            if let Some(mut c) = Commit::new(*j.id, Arc::new(data)) {
                if k == 0 { c.row = j.row; }
                j.commit = Some(Box::new(c));
            }
        });
        self.take(o)
    }
}
const SLOTS: usize = 256;
fn slot(at: usize) -> usize { (at.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) % SLOTS }
pub struct Store {
    pub graph: Graph,
    dirs: Vec<Vec<u8>>, packs: Vec<Pack>, /** Objects of all packs, about. */ count: usize,
    /** Loose objects by their first byte, listed when asked for. */ loose: Lock<Vec<Option<Vec<Oid>>>>, /** Loose commits and trees, which are often needed again. */ opened: Lock<BTreeMap<Oid, (Kind, Data)>>,
    /** Unpacked objects that others may be made of. */ cache: Lock<(Vec<Option<(usize, usize, Kind, Data)>>, usize)>,
}
impl Store {
    pub fn open(dir: Vec<u8>, graph: bool) -> Option<Store> {
        let mut dirs = vec![dir];
        let mut k = 0;
        while k < dirs.len() {
            if let Ok(t) = sys::read_file(&[&dirs[k][..], b"/info/alternates"].concat()) {
                for l in t.split(|c| *c == b'\n') { if l.is_empty() || l[0] == b'#' { continue; } if l[0] == b'"' { return None; } let d = if l[0] == b'/' { l.to_vec() } else { [&dirs[k][..], b"/", l].concat() }; if !dirs.contains(&d) { dirs.push(d); } }
            }
            k += 1;
        }
        let graph = if graph { Graph::open(&dirs)? } else { Graph::default() };
        let (mut packs, mut count) = (vec![], 0);
        for d in &dirs {
            let p = [&d[..], b"/pack"].concat();
            let fd = unsafe { sys::open(sys::cstr(&p).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) };
            if fd < 0 { continue; }
            let list = sys::list(fd).ok()?;
            unsafe { sys::close(fd) };
            let (mut names, mut matched) = (vec![], 0);
            for (_, _, n) in sys::entries(&list) {
                if n == b"multi-pack-index.d\0" { return None; }
                if n == b"multi-pack-index\0" {
                    let (objects, files) = multi_index(map(&[&p[..], b"/multi-pack-index"].concat())?)?;
                    count += objects;
                    names = files;
                }
            }
            for (_, _, n) in sys::entries(&list) {
                let Some(s) = n.strip_suffix(b".idx\0") else { continue };
                let idx = map(&[&p[..], b"/", &n[..n.len() - 1]].concat())?;
                if idx.len() < 1072 || idx[..8] != [255, b't', b'O', b'c', 0, 0, 0, 2] { return None; }
                let k = be32(&idx[1028..]) as usize;
                if idx.len() < 1072 + k * 28 || !idx[8..1032].as_chunks::<4>().0.is_sorted() { return None; }
                if names.binary_search(&&n[..n.len() - 1]).is_ok() { matched += 1; } else { count += k; }
                packs.push(Pack { idx, n: k, path: [&p[..], b"/", s, b".pack"].concat(), data: Lock::new(None), rev: Lock::new(None) });
            }
            if matched != names.len() { return None; }
        }
        packs.sort_by_key(|p| core::cmp::Reverse(p.n));
        Some(Store { graph, dirs, packs, count, loose: Lock::new((0..256).map(|_| None).collect()), opened: Lock::new(BTreeMap::new()), cache: Lock::new(((0..SLOTS).map(|_| None).collect(), 0)) })
    }
    fn find(&self, o: &[u8]) -> Option<(usize, usize)> { self.packs.iter().enumerate().find_map(|(k, p)| p.place(o).ok().map(|i| (k, p.offset(i)))) }
    fn loose_file(&self, o: &[u8]) -> Option<Vec<u8>> { let h = hex(o); self.dirs.iter().find_map(|d| sys::read_file(&[&d[..], b"/", &h[..2], b"/", &h[2..]].concat()).ok()) }
    pub fn has(&self, o: &[u8]) -> bool { self.find(o).is_some() || self.loose_file(o).is_some() }
    pub fn read(&self, o: &Oid) -> Option<(Kind, Data)> {
        if let Some((k, at)) = self.find(o) { return self.unpack(k, at, 0); }
        if let Some(x) = self.opened.with(|m| m.get(o).cloned()) { return Some(x); }
        let f = self.loose_file(o)?;
        // Most are small, and then this is all of it.
        let (mut d, all) = some(&f, f.len() * 6 + 64)?;
        let (kind, size, n) = title(&d)?;
        if !all { d = inflate(&f, n + size)?; }
        if d.len() != n + size { return None; }
        d.drain(..n);
        let d = Arc::new(d);
        if kind != Kind::Blob { self.opened.with(|m| m.insert(*o, (kind, d.clone()))); }
        Some((kind, d))
    }
    /// The start of an object, and its size. More of it where that is no extra work.
    pub fn start(&self, o: &Oid, n: usize) -> Option<(Data, usize)> {
        if let Some((k, at)) = self.find(o) { return self.part(k, at, n, 0); }
        self.read(o).map(|x| { let n = x.1.len(); (x.1, n) })
    }
    fn part(&self, k: usize, at: usize, n: usize, depth: usize) -> Option<(Data, usize)> {
        let d = self.packs[k].data();
        if let Some(x) = self.cache.with(|c| c.0[slot(at)].as_ref().filter(|x| (x.0, x.1) == (k, at)).map(|x| x.3.clone())) { let n = x.len(); return Some((x, n)); }
        let (b, size, data) = entry(d, at)?;
        let up = match b { Base::None(_) => return Some((Arc::new(if n < size { some(&d[data..], n)?.0 } else { inflate(&d[data..], size)? }), size)),
            Base::At(o) => (k, at.checked_sub(o)?), Base::Of(o) => self.find(&o)? };
        if depth > 500 { return None; }
        // How far into the base the start of this one reaches.
        let c = inflate(&d[data..], size)?;
        let (mut i, mut have, mut far) = (0, 0, 0);
        varint(&c, &mut i)?;
        let whole = varint(&c, &mut i)?;
        let from = i;
        while have < n && i < c.len() { let (s, l) = step(&c, &mut i)?; let l = l.min(n - have); if let Some(s) = s { far = far.max(s + l); } have += l; }
        // If that is far, all of it is unpacked, and kept for the next one.
        if far > 100_000 { return self.unpack(k, at, 0).map(|x| { let n = x.1.len(); (x.1, n) }); }
        let base = self.part(up.0, up.1, far, depth + 1)?.0;
        let mut o = Vec::with_capacity(have);
        i = from;
        while o.len() < n && i < c.len() { match step(&c, &mut i)? { (Some(s), l) => { let l = l.min(n - o.len()); o.extend_from_slice(base.get(s..s + l)?) } (None, l) => o.extend_from_slice(&c[i - l..i]) } }
        Some((Arc::new(o), whole))
    }
    /// Type and size, without unpacking more than that takes.
    pub fn stat(&self, o: &Oid) -> Option<(Kind, usize)> {
        let Some((k, mut at)) = self.find(o) else { if let Some(x) = self.opened.with(|m| m.get(o).map(|x| (x.0, x.1.len()))) { return Some(x); } let f = self.loose_file(o)?; let (k, n, _) = head(&f)?; return Some((k, n)); };
        let d = self.packs[k].data();
        let mut size = None;
        for _ in 0..10_000 {
            let (b, n, data) = entry(d, at)?;
            if size.is_none() { size = Some(if let Base::None(_) = b { n } else { let h = some(&d[data..], n.min(20))?.0; let mut i = 0; varint(&h, &mut i)?; varint(&h, &mut i)? }); }
            match b { Base::None(t) => return Some((t, size?)), Base::At(o) => at = at.checked_sub(o)?, Base::Of(o) => match self.find(&o)? { (j, x) if j == k => at = x, _ => return self.stat(&o).map(|s| (s.0, size.unwrap())) } }
        }
        None
    }
    fn unpack(&self, k: usize, at: usize, depth: usize) -> Option<(Kind, Data)> {
        let d = self.packs[k].data();
        // From the one asked for down to one that is whole or known.
        let (mut chain, mut at) = (vec![], at);
        let (kind, mut base) = loop {
            // Damaged ones can lead in circles.
            if chain.len() > 10_000 { return None; }
            if let Some(x) = self.cache.with(|c| c.0[slot(at)].as_ref().filter(|x| (x.0, x.1) == (k, at)).map(|x| (x.2, x.3.clone()))) { break x; }
            let (b, n, data) = entry(d, at)?;
            match b {
                Base::None(t) => { let v = Arc::new(inflate(&d[data..], n)?); self.keep(slot(at), k, at, t, &v, !chain.is_empty()); break (t, v); }
                Base::At(o) => { chain.push((at, data, n)); at = at.checked_sub(o)?; }
                Base::Of(o) => { if depth > 50 { return None; } chain.push((at, data, n)); let (j, x) = self.find(&o)?; if j == k { at = x; } else { break self.unpack(j, x, depth + 1)?; } }
            }
        };
        while let Some((at, data, n)) = chain.pop() {
            base = Arc::new(patch(&base, &inflate(&d[data..], n)?)?);
            self.keep(slot(at), k, at, kind, &base, true);
        }
        Some((kind, base))
    }
    /// Bases are worth keeping, and so are trees, as the next commit's are made of them, and what took long.
    fn keep(&self, s: usize, k: usize, at: usize, kind: Kind, v: &Data, base: bool) {
        if v.len() > 6 << 20 || !base && kind != Kind::Tree && v.len() < 100_000 { return; }
        let old = self.cache.with(|c| {
            if c.1 > 10 << 20 { c.1 = 0; for x in c.0.iter_mut() { *x = None; } }
            let old = c.0[s].replace((k, at, kind, v.clone()));
            c.1 = c.1 + v.len() - old.as_ref().map_or(0, |o| o.3.len()).min(c.1);
            old
        });
        drop(old);
    }
    fn in_loose<R>(&self, b: u8, f: impl FnOnce(&[Oid]) -> R) -> R {
        self.loose.with(|l| f(l[b as usize].get_or_insert_with(|| {
            let mut v = vec![];
            for d in &self.dirs {
                let fd = unsafe { sys::open(sys::cstr(&[&d[..], b"/", &hex(&[b])].concat()).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) };
                if fd < 0 { continue; }
                if let Ok(l) = sys::list(fd) { for (_, _, n) in sys::entries(&l) { if let Some(o) = unhex(&[&hex(&[b]), &n[..n.len() - 1]].concat()) { v.push(o); } } }
                unsafe { sys::close(fd) };
            }
            v
        })))
    }
    /// The id in short: as long as it takes to tell it from all others, and at least as long as usual for so many objects.
    pub fn short(&self, o: &[u8], min: Option<usize>) -> Vec<u8> {
        let mut h = vec![];
        self.abbrev(&mut h, o, min, u32::MAX);
        h
    }
    pub fn abbrev(&self, h: &mut Vec<u8>, o: &[u8], min: Option<usize>, row: u32) {
        let mut n = min.unwrap_or_else(|| ((usize::BITS - self.count.leading_zeros()) as usize).div_ceil(2).max(7));
        let same = |x: &[u8]| { let k = x.iter().zip(o).take_while(|(a, b)| a == b).count(); if k == 20 { 0 } else { k * 2 + (x[k] >> 4 == o[k] >> 4) as usize + 1 } };
        for (k, p) in self.packs.iter().enumerate() {
            let place = if k == 0 && row != u32::MAX { Ok(row as usize) } else { p.place(o) };
            let (i, hit) = match place { Ok(i) => (i, 1), Err(i) => (i, 0) };
            if i > 0 { n = n.max(same(p.oid(i - 1))); }
            if i + hit < p.n { n = n.max(same(p.oid(i + hit))); }
        }
        n = n.max(self.in_loose(o[0], |l| l.iter().map(|x| same(x)).max().unwrap_or(0)));
        put_hex(h, o, n);
    }
    /// The only object whose id starts like this. Err if there are several.
    pub fn starting(&self, s: &[u8]) -> Result<Option<Oid>, ()> {
        let mut full = [b'0'; 40];
        full[..s.len()].copy_from_slice(s);
        let low = unhex(&full).ok_or(())?;
        let fits = |x: &[u8]| hex(x)[..s.len()].eq_ignore_ascii_case(s);
        let mut hit: Option<Oid> = None;
        let mut add = |x: &[u8]| { if hit.is_some_and(|h| h != x) { return Err(()); } hit = x.try_into().ok(); Ok(()) };
        for p in &self.packs { let mut i = p.place(&low).unwrap_or_else(|i| i); while i < p.n && fits(p.oid(i)) { add(p.oid(i))?; i += 1; } }
        for x in self.in_loose(low[0], |l| l.iter().filter(|x| fits(&x[..])).copied().collect::<Vec<_>>()) { add(&x)?; }
        Ok(hit)
    }
}
/// The start of a loose object: type, size, and how long that text is.
fn head(f: &[u8]) -> Option<(Kind, usize, usize)> {
    title(&some(f, 32)?.0)
}
fn title(h: &[u8]) -> Option<(Kind, usize, usize)> {
    let z = sys::find_byte(h, 0)?;
    let sp = sys::find_byte(&h[..z], b' ')?;
    let k = match &h[..sp] { b"commit" => Kind::Commit, b"tree" => Kind::Tree, b"blob" => Kind::Blob, b"tag" => Kind::Tag, _ => return None };
    Some((k, core::str::from_utf8(&h[sp + 1..z]).ok()?.parse().ok()?, z + 1))
}
