// Locale behaviour of glibc's C, C.UTF-8 and en_US.UTF-8: character classes, case mapping and collation.
// Other language_TERRITORY locales behave like en_US.
#![forbid(unsafe_code)]
use crate::prelude::*;
use crate::tables as t;
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, PartialEq)]
pub enum Coll { Code, Iso }
#[derive(Clone, Copy, PartialEq)]
pub struct Loc { pub utf8: bool, pub iso: bool }
/// Current locale per category: ctype, collate, time.
static CUR: [AtomicU8; 3] = [const { AtomicU8::new(0) }; 3];
pub fn cur(k: usize) -> Loc { let b = CUR[k].load(Relaxed); Loc { utf8: b & 1 != 0, iso: b & 2 != 0 } }

fn parse(n: &[u8]) -> Option<Loc> {
    if n == b"C" || n == b"POSIX" { return Some(Loc { utf8: false, iso: false }); }
    if matches!(n, b"C.UTF-8" | b"C.utf8" | b"en_US.UTF-8" | b"en_US.utf8") { return Some(Loc { utf8: true, iso: n[0] != b'C' }); }
    let base = &n[..n.iter().position(|&c| c == b'@').unwrap_or(n.len())];
    let (lang, set) = match base.iter().position(|&c| c == b'.') { Some(k) => (&base[..k], &base[k + 1..]), None => (base, &b""[..]) };
    let low: Vec<u8> = set.iter().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect();
    let utf8 = low == b"utf8";
    if lang == b"C" { return if utf8 { Some(Loc { utf8, iso: false }) } else { None }; }
    let k = lang.iter().position(|&c| c == b'_')?;
    if !(2..=3).contains(&k) || lang.len() != k + 3 || !lang[..k].iter().all(|c| c.is_ascii_lowercase()) || !lang[k + 1..].iter().all(|c| c.is_ascii_uppercase()) { return None; }
    if !utf8 && !set.is_empty() && !low.starts_with(b"iso8859") { return None; }
    Some(Loc { utf8, iso: true })
}
/// Selects a locale for 0 ctype, 1 collate or 2 time. False, changing nothing, if there is no such locale.
pub fn set(k: usize, n: &[u8]) -> bool { match parse(n) { Some(l) => { CUR[k].store(l.utf8 as u8 | ((l.iso as u8) << 1), Relaxed); true } None => false } }

/// Decodes one character; undecodable bytes map to a private value so they match only themselves.
pub fn decode(s: &[u8], i: usize, utf8: bool) -> (u32, usize) {
    let c = s[i];
    if c < 0x80 || !utf8 { return (c as u32, 1); }
    let n = match c { 0xC2..=0xDF => 2, 0xE0..=0xEF => 3, 0xF0..=0xF4 => 4, _ => return (0xDC00 + c as u32, 1) };
    if i + n > s.len() { return (0xDC00 + c as u32, 1); }
    match core::str::from_utf8(&s[i..i + n]) { Ok(t) => (t.chars().next().unwrap() as u32, n), _ => (0xDC00 + c as u32, 1) }
}
pub fn push_utf8(o: &mut Vec<u8>, c: u32) {
    match char::from_u32(c) { Some(c) => { let mut b = [0; 4]; o.extend_from_slice(c.encode_utf8(&mut b).as_bytes()); } None => o.push(b'?') }
}

static BLOB: &[u8] = include_bytes!("locale.bin");
/// Terminal columns of a decoded character. Controls and undecodable bytes take none.
pub fn width(c: u32) -> usize {
    if c < 128 { return (32..127).contains(&c) as usize; }
    if c >= 0x110000 { return 0; }
    let c = c as usize;
    let page = BLOB[t::PLANES + (c >> 11)] as usize;
    let block = BLOB[t::PAGES + 16 * page + (c >> 7 & 15)] as usize;
    (BLOB[t::WIDTHS + 32 * block + (c >> 2 & 31)] >> (2 * (c & 3)) & 3) as usize
}
fn varint(i: &mut usize) -> u32 { let (mut n, mut s) = (0, 0); loop { let b = BLOB[*i]; *i += 1; n |= ((b & 127) as u32) << s; if b < 128 { return n; } s += 7; } }
fn unzig(n: u32) -> i32 { (n >> 1) as i32 ^ -((n & 1) as i32) }
/// A set of characters as the points where membership flips, with every 64th point indexed.
pub struct Edges { pub n: usize, pub idx: &'static [(u32, usize)] }
impl Edges {
    fn has(&self, c: u32) -> bool {
        let k = self.idx.partition_point(|e| e.0 <= c);
        if k == 0 { return false; }
        let mut i = self.idx[k - 1].1;
        let mut at = self.idx[k - 1].0;
        let mut m = (k - 1) * 64;
        varint(&mut i);
        loop {
            m += 1;
            if m >= self.n || m % 64 == 0 { break; }
            at += varint(&mut i);
            if at > c { break; }
        }
        m % 2 == 1
    }
}
/// Every character that differs from this one only in case, and itself.
pub fn folds(c: u32) -> Vec<u32> {
    let mut v = vec![c];
    let mut i = 0;
    while i < v.len() {
        let x = v[i];
        i += 1;
        let mut add = |y: u32| if !v.contains(&y) { v.push(y); };
        add(upper(x));
        add(lower(x));
        // Those whose case leads here.
        for e in t::TO_UPPER.iter().chain(t::TO_LOWER) { let y = x as i64 - e.3 as i64; let d = y - e.0 as i64; if d >= 0 && d % e.2 as i64 == 0 && d / (e.2 as i64) < e.1 as i64 { add(y as u32); } }
    }
    v
}
/// Adds to a set everything that differs only in case from something in it.
pub fn fold_set(s: &mut Vec<(u32, u32)>) {
    let ascii: Vec<u32> = s.iter().flat_map(|r| r.0..=r.1.min(127)).filter(|c| (*c as u8).is_ascii_alphabetic()).collect();
    if s.iter().all(|r| r.1 < 128) { for c in ascii { for f in folds(c) { s.push((f, f)); } } return; }
    // Two steps reach everything: to the one form and back.
    for _ in 0..2 {
        let mut old = s.clone();
        old.sort_unstable();
        let has = |c: u32| { let k = old.partition_point(|r| r.0 <= c); old[..k].iter().rev().take(4).any(|r| c <= r.1) };
        for e in t::TO_UPPER.iter().chain(t::TO_LOWER) { for k in 0..e.1 as u32 { let a = e.0 + k * e.2 as u32; let b = (a as i32 + e.3) as u32; if has(a) != has(b) { s.push((a, a)); s.push((b, b)); } } }
    }
}
fn case(tab: &[(u32, u16, u8, i32)], c: u32) -> u32 {
    let k = tab.partition_point(|e| e.0 <= c);
    // Runs with a stride can interleave with single entries, so look back a little.
    for e in tab[..k].iter().rev().take(4) {
        let d = c - e.0;
        if d % e.2 as u32 == 0 && d / (e.2 as u32) < e.1 as u32 { return (c as i32 + e.3) as u32; }
    }
    c
}
pub fn upper(c: u32) -> u32 { if c < 128 { (c as u8).to_ascii_uppercase() as u32 } else { case(t::TO_UPPER, c) } }
pub fn lower(c: u32) -> u32 { if c < 128 { (c as u8).to_ascii_lowercase() as u32 } else { case(t::TO_LOWER, c) } }

const NAMES: [&[u8]; 12] = [b"alpha", b"digit", b"alnum", b"upper", b"lower", b"space", b"blank", b"punct", b"print", b"graph", b"cntrl", b"xdigit"];
pub const ALPHA: u8 = 0;
pub const DIGIT: u8 = 1;
pub const ALNUM: u8 = 2;
pub const UPPER: u8 = 3;
pub const LOWER: u8 = 4;
pub fn class(n: &[u8]) -> Option<u8> { NAMES.iter().position(|x| *x == n).map(|k| k as u8) }
pub fn is(k: u8, c: u32) -> bool {
    if c < 128 {
        let b = c as u8;
        return match k {
            0 => b.is_ascii_alphabetic(), 1 => b.is_ascii_digit(), 2 => b.is_ascii_alphanumeric(), 3 => b.is_ascii_uppercase(), 4 => b.is_ascii_lowercase(),
            5 => b.is_ascii_whitespace() || b == 11, 6 => b == b' ' || b == b'\t', 7 => b.is_ascii_punctuation(), 8 => (32..127).contains(&b), 9 => (33..127).contains(&b),
            10 => b.is_ascii_control(), _ => b.is_ascii_hexdigit(),
        };
    }
    match k { 0 | 2 => &t::ALPHA, 3 => &t::UPPER, 4 => &t::LOWER, 5 => &t::SPACE, 6 => &t::BLANK, 7 => &t::PUNCT, 8 => &t::PRINT, 9 => &t::GRAPH, 10 => &t::CNTRL, _ => return false }.has(c)
}

// ---- collation ----
#[derive(Clone, Copy, Default)]
struct Weight { first: u16, rank: u16, pattern: u16 }
impl Weight {
    fn parts(self) -> (&'static [u8], &'static [u8], &'static [u8]) {
        let i = t::COLL + self.pattern as usize;
        let (primary, other) = BLOB[i+1..].split_at((BLOB[i] >> 4) as usize * 2);
        let len = (BLOB[i] & 15) as usize;
        (primary, &other[..len], &other[len..len*2])
    }
}

type Page = [AtomicU64; 256];
#[cold]
fn unpack(k: usize, slots: &Page) {
    let mut page = [Weight::default(); 256];
    let mut i = t::WEIGHTS + t::STARTS[k] as usize;
    let (mut pos, mut w1, mut w4) = (0usize, 0i32, 0i32);
    while i < t::WEIGHTS + t::STARTS[k+1] as usize {
        let b = BLOB[i];
        i += 1;
        let dc = if b & 1 != 0 { 1 } else { varint(&mut i) as usize };
        let code = b >> 1 & 3;
        let d1 = match code { 2 => unzig(varint(&mut i)), 3 => 0, x => x as i32 };
        let p = match b >> 3 & 7 { 7 => varint(&mut i) as u16, x => t::COMMON[x as usize] };
        let d4 = if b & 64 != 0 { unzig(varint(&mut i)) } else { 1 };
        let run = if b & 128 != 0 { varint(&mut i) } else { 1 };
        for _ in 0..run {
            pos += dc;
            w1 += d1;
            w4 += d4;
            let first = if code == 3 { 0 } else { w1 as u16 };
            page[pos-1] = Weight { first, rank: w4 as u16, pattern: p };
        }
    }
    // Each word is self-contained. Racing decoders publish identical values.
    for (slot, w) in slots.iter().zip(page) {
        slot.store(1 << 63 | w.first as u64 | (w.rank as u64) << 16 | (w.pattern as u64) << 32, Relaxed);
    }
}
fn entry(c: u32) -> Option<Weight> {
    static PAGES: [Page; t::STARTS.len()-1] = [const { [const { AtomicU64::new(0) }; 256] }; t::STARTS.len()-1];
    if c >= 0x110000 { return None; }
    let c = c as usize;
    let top = BLOB[t::COLL_TOP + (c >> 12)] as usize;
    let k = (BLOB[t::COLL_PAGES + 16 * top + (c >> 8 & 15)] as usize).checked_sub(1)?;
    let page = &PAGES[k];
    let slot = &page[c & 255];
    let mut w = slot.load(Relaxed);
    if w == 0 {
        unpack(k, page);
        w = slot.load(Relaxed);
    }
    let rank = (w >> 16) as u16;
    (rank != 0).then_some(Weight { first: w as u16, rank, pattern: (w >> 32) as u16 })
}
/// Position in the order that regex ranges use; None if the locale doesn't place the character.
pub fn rank(c: u32, o: Coll) -> Option<u32> {
    if o == Coll::Code { return Some(c); }
    if c < 128 { return Some(t::ASCII[c as usize].2 as u32); }
    if (0x4E00..=0x9FA5).contains(&c) { return Some(c + (1 << 20)); }
    entry(c).map(|e| e.rank as u32)
}
pub fn same_primary(a: u32, b: u32, o: Coll) -> bool {
    if a == b { return true; }
    if o == Coll::Code { return false; }
    let primary = |c: u32| -> Option<(u16, &[u8])> {
        if c < 128 { return Some((t::ASCII[c as usize].0, &[])); }
        let w = entry(c)?;
        Some((w.first, w.parts().0))
    };
    primary(a).is_some_and(|x| x.0 != 0 && Some(x) == primary(b))
}
/// Order-preserving variable-length encoding (UTF-8's, extended to any value used here).
fn put(o: &mut Vec<u8>, c: u32) {
    if c < 0x80 { o.push(c as u8); } else if c < 0x800 { o.extend([0xC0 | (c >> 6) as u8, 0x80 | (c & 63) as u8]); }
    else if c < 0x10000 { o.extend([0xE0 | (c >> 12) as u8, 0x80 | (c >> 6 & 63) as u8, 0x80 | (c & 63) as u8]); }
    else { o.extend([0xF0 | (c >> 18) as u8, 0x80 | (c >> 12 & 63) as u8, 0x80 | (c >> 6 & 63) as u8, 0x80 | (c & 63) as u8]); }
}
/// A Thai or Lao vowel written before its consonant sorts after it.
fn swaps(a: u32, b: u32) -> bool { (0xE40..=0xE44).contains(&a) && (0xE01..=0xE2E).contains(&b) || (0xEC0..=0xEC4).contains(&a) && (0xE81..=0xEAE).contains(&b) && entry(b).is_some() }
/// Level 2, where runs of digits, punctuation and marks (everything that sorts before letters) go backwards.
/// glibc's strcoll loses the last but one of a run when a letter follows, and that is the order everybody knows.
struct Second { o: Vec<u8>, back: Vec<&'static [u8]>, coll: bool, skipped: usize }
impl Second {
    fn add(&mut self, first: u32, w: &'static [u8]) {
        if first < 0x51 { self.back.push(w); return; }
        self.next();
        for &x in w { put(&mut self.o, x as u32); }
    }
    fn ideograph(&mut self) {
        if self.back.is_empty() { self.skipped += 1; } else { self.next(); }
    }
    fn next(&mut self) { self.turn(true); }
    fn turn(&mut self, followed: bool) {
        // strcoll walks back from the previous weight, including any intervening weightless ideographs.
        if let Some(last) = self.back.pop() {
            for &x in last { put(&mut self.o, x as u32); }
            if self.coll { self.back.truncate(self.back.len().saturating_sub(self.skipped + followed as usize)); }
            while let Some(w) = self.back.pop() { for &x in w { put(&mut self.o, x as u32); } }
        }
        self.skipped = 0;
    }
}
/// Sort key: comparing keys as bytes orders strings as strcoll does.
pub fn key(s: &[u8], l: Loc, o: &mut Vec<u8>) { transform(s, l, o, true); }
/// The bytes of strxfrm, used directly by sort -R.
pub fn xfrm(s: &[u8], l: Loc, o: &mut Vec<u8>) { transform(s, l, o, false); }
fn transform(s: &[u8], l: Loc, o: &mut Vec<u8>, coll: bool) {
    if !l.iso { o.extend_from_slice(s); return; }
    let (mut l2, mut l3, mut l4) = (Second { o: vec![], back: vec![], coll, skipped: 0 }, vec![], vec![]);
    let mut gap = 1;
    let mut i = 0;
    let one = |c: u32, o: &mut Vec<u8>, l2: &mut Second, l3: &mut Vec<u8>| {
        if c < 128 { let w = t::ASCII[c as usize]; if w.0 != 0 { put(o, w.0 as u32); l2.add(w.0 as u32, &[2]); l3.push(w.1); } else { l2.add(0, &[]); } return w.2 as u32; }
        let Some(e) = entry(c) else { return 0 };
        let (more, second, third) = e.parts();
        if e.first != 0 {
            put(o, e.first as u32);
            for d in more.chunks_exact(2) { put(o, e.first.wrapping_add_signed(i16::from_le_bytes([d[0], d[1]])) as u32); }
        }
        l2.add(e.first as u32, second);
        l3.extend_from_slice(third);
        e.rank as u32
    };
    while i < s.len() {
        let (c, n) = if s[i] < 128 { (s[i] as u32, 1) } else { decode(s, i, l.utf8) };
        i += n;
        if (0x4E00..=0x9FA5).contains(&c) { l2.ideograph(); put(o, c - 0x4E00 + 0x3A7D); gap += 1; continue; }
        if (0xE40..0xEC5).contains(&c) && i < s.len() {
            let (d, m) = decode(s, i, l.utf8);
            if swaps(c, d) {
                i += m;
                let a = one(d, o, &mut l2, &mut l3);
                let b = one(c, o, &mut l2, &mut l3);
                put(&mut l4, gap); put(&mut l4, a); put(&mut l4, b);
                gap = 1;
                continue;
            }
        }
        let w = one(c, o, &mut l2, &mut l3);
        if w == 0 {
            // strcoll counts each unassigned byte in its reversed secondary run.
            for _ in 0..n {
                if coll && c >= 128 { l2.add(0, &[]); }
                put(&mut l4, gap); l4.push(3); gap = 1;
            }
            continue;
        }
        put(&mut l4, gap);
        put(&mut l4, w);
        gap = 1;
    }
    if s.is_empty() { return; }
    o.push(1);
    l2.turn(false);
    o.append(&mut l2.o);
    o.push(1);
    o.append(&mut l3);
    if !l4.is_empty() { o.push(1); o.append(&mut l4); }
}
/// First-level weights of ASCII characters, ranked to fit a byte. 0 is ignored.
static RANK: [u8; 128] = {
    let mut r = [0; 128];
    let mut i = 0;
    while i < 128 {
        let mut j = 0;
        // Counting characters rather than distinct weights leaves gaps, which don't matter.
        while j < 128 { if t::ASCII[i].0 != 0 && t::ASCII[j].0 <= t::ASCII[i].0 { r[i] += 1; } j += 1; }
        i += 1;
    }
    r
};
/// The first 16 first-level weights of an ASCII string: where these differ, they order as the whole keys do.
pub fn head(s: &[u8]) -> u128 {
    let (mut h, mut n) = (0u128, 0);
    for &c in s { let w = RANK[c as usize]; if w != 0 { h = h << 8 | w as u128; n += 1; if n == 16 { return h; } } }
    if n == 0 { 0 } else { h << (128 - n * 8) }
}
pub fn compare(a: &[u8], b: &[u8], l: Loc) -> core::cmp::Ordering {
    let (mut x, mut y) = (vec![], vec![]);
    key(a, l, &mut x);
    key(b, l, &mut y);
    x.cmp(&y)
}
