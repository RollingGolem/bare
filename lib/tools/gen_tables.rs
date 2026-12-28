//! Sample the host glibc once. The tools use only the generated data.
use std::{collections::BTreeMap, ffi::{c_char, CStr}, fmt::Write, fs};

unsafe extern "C" {
    fn setlocale(category: i32, name: *const c_char) -> *const c_char;
    fn strxfrm(out: *mut c_char, s: *const c_char, len: usize) -> usize;
    fn strerror(e: i32) -> *const c_char;
    fn wcwidth(c: u32) -> i32;
    fn towupper(c: u32) -> u32;
    fn towlower(c: u32) -> u32;
    fn iswalpha(c: u32) -> i32;
    fn iswupper(c: u32) -> i32;
    fn iswlower(c: u32) -> i32;
    fn iswpunct(c: u32) -> i32;
    fn iswprint(c: u32) -> i32;
    fn iswgraph(c: u32) -> i32;
    fn iswspace(c: u32) -> i32;
    fn iswblank(c: u32) -> i32;
    fn iswcntrl(c: u32) -> i32;
}

fn varint(buf: &mut Vec<u8>, mut n: u32) {
    while n >= 128 { buf.push(n as u8 | 128); n >>= 7; }
    buf.push(n as u8);
}
fn zig(n: i32) -> u32 { ((n << 1) ^ (n >> 31)) as u32 }
fn codes() -> impl Iterator<Item = u32> { (1..=0x10ffff).filter(|n| !(0xd800..0xe000).contains(n)) }

#[derive(Default)]
struct Tables { src: String, blob: Vec<u8> }
impl Tables {
    fn add(&mut self, name: &str, bytes: &[u8]) {
        writeln!(self.src, "pub const {name}: usize = {};", self.blob.len()).unwrap();
        self.blob.extend_from_slice(bytes);
    }
    fn blocks(&mut self, name: &str, data: &[u8], size: usize) -> Vec<u8> {
        let mut unique = BTreeMap::new();
        let mut blocks = Vec::new();
        let index = data.chunks_exact(size).map(|block| *unique.entry(block).or_insert_with(|| {
            let id = u8::try_from(blocks.len() / size).unwrap();
            blocks.extend_from_slice(block);
            id
        })).collect::<Vec<u8>>();
        assert_eq!(index.len() * size, data.len());
        self.add(name, &blocks);
        index
    }
    fn edges(&mut self, name: &str, f: unsafe extern "C" fn(u32) -> i32) {
        let mut index = Vec::new();
        let (mut n, mut last) = (0, 0);
        for c in codes() {
            if (unsafe { f(c) } != 0) == (n % 2 != 0) { continue; }
            if n % 64 == 0 { index.push((c,self.blob.len())); last = c; }
            varint(&mut self.blob, c - last);
            last = c;
            n += 1;
        }
        writeln!(self.src, "pub static {name}: Edges = Edges {{ n: {n}, idx: &{index:?} }};").unwrap();
    }
    fn cases(&mut self, name: &str, f: unsafe extern "C" fn(u32) -> u32) {
        let mut runs: Vec<(u32, u32, u32, i32)> = vec![];
        for c in codes() {
            let d = unsafe { f(c) } as i32 - c as i32;
            if d == 0 { continue; }
            if let Some((s, n, step, prev)) = runs.last_mut() {
                if *prev == d && (if *n == 1 { c - *s <= 2 } else { c - *s == *n * *step }) {
                    if *n == 1 { *step = c - *s; }
                    *n += 1;
                    continue;
                }
            }
            runs.push((c,1,1,d));
        }
        writeln!(self.src, "pub static {name}: &[(u32, u16, u8, i32)] = &{runs:?};").unwrap();
    }
}

// glibc encodes weights like UTF-8, including surrogate values.
fn weights(mut s: &[u8]) -> Vec<u16> {
    let mut v = Vec::new();
    while !s.is_empty() {
        let n = s[0].leading_ones().max(1) as usize;
        let mut w = if n == 1 { s[0] } else { s[0] & (127 >> n) } as u32;
        for &b in &s[1..n] { w = w * 64 + (b & 63) as u32; }
        v.push(u16::try_from(w).unwrap());
        s = &s[n..];
    }
    v
}

fn collation(t: &mut Tables) {
    let mut ascii = [(0,0,0);128];
    let mut counts = BTreeMap::new();
    let mut entries = Vec::new();
    let mut buf = [0u8;256];
    for c in codes() {
        let mut s = [0;5];
        char::from_u32(c).unwrap().encode_utf8(&mut s);
        let n = unsafe { strxfrm(buf.as_mut_ptr().cast(), s.as_ptr().cast(), buf.len()) };
        let mut fields = buf[..n].split(|&b| b == 1);
        if (0x4e00..=0x9fa5).contains(&c) {
            assert_eq!(weights(fields.next().unwrap()), [(0x3a7d+c-0x4e00) as u16]);
            assert!(fields.eq([&[][..], &[][..]]));
            continue;
        }
        let (Some(a), Some(b), Some(d), Some(_), Some(w)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next()) else { continue };
        if w == [3] { continue; }
        assert!(fields.next().is_none());
        let (a, b, d, w) = (weights(a), weights(b), weights(d), weights(w));
        assert_eq!(w.len(),1);
        let first = a.first().copied().unwrap_or_default();
        if c < 128 {
            assert!(a.len() < 2 && (a.is_empty() || b == [2]));
            ascii[c as usize] = (first, d.first().copied().unwrap_or_default(), w[0]);
            continue;
        }
        assert!(a.len() <= 16 && b.len() <= 15 && b.len() == d.len() && d.iter().all(|&w| w < 128));
        let mut p = vec![(a.len().saturating_sub(1) * 16 + b.len()) as u8];
        for &x in a.iter().skip(1) { p.extend(i16::try_from(x as i32 - first as i32).unwrap().to_le_bytes()); }
        p.extend(b.iter().chain(&d).map(|&x| u8::try_from(x).unwrap()));
        *counts.entry(p.clone()).or_insert(0) += 1;
        entries.push((c, first, w[0], p));
    }
    let mut patterns: Vec<_> = counts.into_iter().collect();
    patterns.sort_by_key(|(_,n)| std::cmp::Reverse(*n));
    let mut offsets = BTreeMap::new();
    let mut common = Vec::new();
    let base = t.blob.len();
    t.add("COLL", &[]);
    for (p,_) in patterns {
        let offset = t.blob.len() - base;
        if common.len() < 7 { common.push(offset); }
        offsets.insert(p.clone(), u16::try_from(offset).unwrap());
        t.blob.extend(p);
    }
    writeln!(t.src, "pub static COMMON: [u16; 7] = {common:?};").unwrap();

    // A page starts with zero weights, then runs of equal deltas.
    let mut pages = vec![0; 0x1100];
    let mut starts = vec![];
    let start = t.blob.len();
    t.add("WEIGHTS", &[]);
    for page in entries.chunk_by(|a,b| a.0 >> 8 == b.0 >> 8) {
        starts.push(u16::try_from(t.blob.len() - start).unwrap());
        pages[(page[0].0 >> 8) as usize] = u8::try_from(starts.len()).unwrap();
        let (mut pos, mut w1, mut w4) = (0,0,0);
        let deltas: Vec<_> = page.iter().map(|&(c,a,w,ref p)| {
            let at = (c & 255) + 1;
            let d1 = if a == 0 { 0 } else { a as i32 - w1 };
            let item = (at - pos, d1, a == 0, offsets[p] as usize, w as i32 - w4);
            pos = at;
            w1 += d1;
            w4 = w as i32;
            item
        }).collect();
        for run in deltas.chunk_by(|a,b| a == b) {
            let (dc, d1, ignored, p, d4) = run[0];
            let code = common.iter().position(|&v| v == p).unwrap_or(7) as u8;
            let small = if ignored { 3 } else if matches!(d1,0|1) { d1 as u8 } else { 2 };
            t.blob.push((dc == 1) as u8 | small << 1 | code << 3 | ((d4 != 1) as u8) << 6 | ((run.len() > 1) as u8) << 7);
            if dc != 1 { varint(&mut t.blob, dc); }
            if small == 2 { varint(&mut t.blob, zig(d1)); }
            if code == 7 { varint(&mut t.blob, p as u32); }
            if d4 != 1 { varint(&mut t.blob, zig(d4)); }
            if run.len() > 1 { varint(&mut t.blob, run.len() as u32); }
        }
    }
    starts.push(u16::try_from(t.blob.len() - start).unwrap());
    writeln!(t.src, "pub static STARTS: [u16; {}] = {starts:?};", starts.len()).unwrap();
    let top = t.blocks("COLL_PAGES", &pages, 16);
    t.add("COLL_TOP", &top);
    writeln!(t.src, "/// Level 1, level 3 and level 4 weights; level 2 is always 2.\npub static ASCII: [(u16, u8, u16); 128] = {ascii:?};").unwrap();
}

fn main() {
    assert!(!unsafe { setlocale(6,c"en_US.UTF-8".as_ptr()) }.is_null());
    let mut t = Tables::default();
    t.src.push_str("// Generated by tools/gen_tables.rs. Do not edit.\nuse crate::locale::Edges;\n");
    for (name, f) in [("ALPHA",iswalpha as unsafe extern "C" fn(u32)->i32), ("UPPER",iswupper), ("LOWER",iswlower),
        ("PUNCT",iswpunct), ("PRINT",iswprint), ("GRAPH",iswgraph), ("SPACE",iswspace), ("BLANK",iswblank), ("CNTRL",iswcntrl)] {
        t.edges(name,f);
    }
    t.cases("TO_UPPER",towupper);
    t.cases("TO_LOWER",towlower);
    collation(&mut t);
    let errors: Vec<_> = (0..134).map(|i| {
        let msg = unsafe { CStr::from_ptr(strerror(i)) }.to_str().unwrap();
        if msg.starts_with("Unknown") { "" } else { msg }
    }).collect();
    writeln!(t.src, "pub static ERRORS: [&str; 134] = {errors:?};").unwrap();
    let width = (0..0x110000).step_by(4).map(|c| {
        (0..4).map(|i| {
            let w = unsafe { wcwidth(c+i) }.max(0);
            assert!(w < 4);
            (w as u8) << (i*2)
        }).sum::<u8>()
    }).collect::<Vec<_>>();
    let index = t.blocks("WIDTHS", &width, 32);
    let top = t.blocks("PAGES", &index, 16);
    t.add("PLANES", &top);
    fs::write("src/tables.rs",t.src).unwrap();
    fs::write("src/locale.bin",t.blob).unwrap();
}
