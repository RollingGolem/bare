// Finds the lines of a text that a regular expression matches, without looking at lines one by one.
// First a vector search for short byte sequences that every match must contain, 32 positions at a time. Then, on the
// lines it turns up, or on everything if no sequence is rare enough, a DFA over bytes that runs across line ends.
use crate::prelude::*;
use crate::simd;
use crate::locale::{self as loc, decode, Coll};
use crate::regex::{El, Mat, Mode, Node, Regex, Sub, Syn, Whole, A, I, INF};
use crate::rt::{align, has, memchr, memrchr, pair, Rare};
use alloc::collections::BTreeMap;
use core::arch::x86_64::*;

// ---- what every match contains ----
#[derive(Clone, Copy)]
struct Bytes([u64; 4]);
impl Bytes {
    fn of(b: &[u8]) -> Self { let mut s = Bytes([0; 4]); for &b in b { s.0[b as usize / 64] |= 1 << (b % 64); } s }
    #[inline]
    fn has(&self, b: u8) -> bool { self.0[b as usize / 64] >> (b % 64) & 1 != 0 }
    /// How many of a million bytes of source code and prose belong to it.
    fn weight(&self) -> u64 { (0..=255).filter(|&b| self.has(b)).map(|b| { let r = RARE[b as usize] as u64; ((1 << 20) >> (r / 10)) * (20 - r % 10) / 20 }).sum::<u64>().min(1 << 20) }
}
/// -10 log2 of each byte's frequency, one row per 16.
#[rustfmt::skip]
static RARE: [u8; 256] = [
    95, 108, 109, 109, 108, 110, 109, 109, 105, 92, 53, 110, 109, 109, 109, 109,
    105, 108, 109, 109, 108, 110, 110, 109, 108, 109, 108, 110, 109, 110, 109, 109,
    25, 100, 77, 84, 107, 105, 92, 78, 68, 68, 77, 102, 67, 80, 70, 77,
    82, 84, 88, 90, 92, 98, 97, 103, 99, 102, 71, 78, 81, 79, 78, 106,
    103, 78, 89, 78, 82, 75, 85, 79, 93, 78, 105, 98, 75, 86, 80, 80,
    79, 77, 78, 76, 75, 90, 92, 94, 98, 98, 105, 96, 97, 96, 109, 60,
    102, 50, 71, 58, 57, 41, 62, 67, 67, 48, 96, 82, 55, 63, 49, 50,
    61, 92, 49, 51, 45, 60, 73, 79, 78, 72, 90, 90, 103, 90, 107, 109,
    100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100,
    100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100,
    100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100,
    100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100,
    109, 109, 83, 86, 109, 108, 109, 109, 108, 108, 93, 102, 98, 108, 110, 109,
    100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100,
    108, 104, 80, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100,
    100, 109, 109, 109, 108, 109, 109, 109, 108, 109, 109, 109, 108, 109, 109, 109,
];
type Seq = Vec<Bytes>;
/// Every match contains one of these; true if containing it is matching.
#[derive(Clone)]
pub(crate) struct Need { seqs: Vec<(Seq, bool)> }
impl Need {
    pub fn plain(&self) -> Option<Vec<u8>> { let [(s, true)] = &self.seqs[..] else { return None }; s.iter().map(|b| { let mut m = (0..=255u8).filter(|c| b.has(*c)); let c = m.next()?; if m.next().is_some() { None } else { Some(c) } }).collect() }
}
struct Finder<'a> { mats: &'a [Mat], o: Mode, sure: bool, /** Ignoring case brought in a non-ASCII s, i or k. */ odd: bool }
const MANY: usize = 64;
/// The best three-byte window of a sequence, and how many positions in a million would match it.
fn window(s: &Seq) -> (usize, u64) {
    let w: Vec<u64> = s.iter().map(|b| b.weight()).collect();
    (0..=s.len().saturating_sub(3)).map(|i| (i, w[i..].iter().take(3).fold(1 << 20, |p, w| p * w >> 20))).min_by_key(|x| x.1).unwrap()
}
type Seqs = Option<Vec<Seq>>;
fn cost(v: &[Seq]) -> u64 { v.iter().map(|s| window(s).1.max(1)).sum() }
fn better(a: Seqs, b: Seqs) -> Seqs { match (a, b) { (Some(a), Some(b)) => Some(if cost(&b) < cost(&a) { b } else { a }), (a, b) => a.or(b) } }
impl Finder<'_> {
    /// The bytes of one character, if few enough to be worth looking for.
    fn mat(&mut self, m: &Mat) -> Option<Seq> {
        match m {
            Mat::Ch(c) if *c < 128 => {
                let c = *c as u8;
                if !self.o.icase { return Some(vec![Bytes::of(&[c])]); }
                self.odd |= self.o.utf8 && matches!(c, b'S' | b'I');
                Some(vec![Bytes::of(&[c, c.to_ascii_lowercase()])])
            }
            Mat::Ch(c) if !self.o.utf8 || (0xDC80..0xDD00).contains(c) => Some(vec![Bytes::of(&[*c as u8])]),
            Mat::Ch(c) if !self.o.icase => { let mut b = vec![]; loc::push_utf8(&mut b, *c); Some(b.iter().map(|&b| Bytes::of(&[b])).collect()) }
            Mat::Set(s) if !s.neg && s.ascii != 0 => {
                for e in &s.els {
                    match e {
                        El::R(a, b) if self.o.coll == Coll::Code && *b < 128 => { if self.o.icase && self.o.utf8 && s.ascii & (1 << b'S' | 1 << b'I') != 0 { self.odd = true; } let _ = a; }
                        El::R(0x17F | 0x212A, 0x17F | 0x212A) if self.o.coll == Coll::Code => self.odd = true,
                        // Elsewhere only single characters are certain not to bring others along.
                        El::R(a, b) if a == b && (0..128).any(|c| loc::rank(c, self.o.coll) == Some(*a)) => if self.o.icase && s.ascii & (1 << b'S' | 1 << b'I') != 0 { self.odd = true; },
                        El::Class(k) if *k == loc::DIGIT => {}
                        _ => return None,
                    }
                }
                Some(vec![Bytes([s.ascii as u64, (s.ascii >> 64) as u64, 0, 0])])
            }
            _ => None,
        }
    }
    /// All the sequences a part can be, if few, and otherwise the best ones it must contain.
    fn walk(&mut self, n: &Node) -> (Seqs, Seqs) {
        match n {
            Node::Mat(k) => { let m = self.mats; (self.mat(&m[*k as usize]).map(|s| vec![s]), None) }
            Node::Empty => (Some(vec![vec![]]), None),
            Node::At(_) | Node::Keep | Node::Sub(Sub::Ahead(_) | Sub::Behind(..), _) => { self.sure = false; (Some(vec![vec![]]), None) }
            Node::Sub(_, a) => { self.sure = false; self.walk(a) }
            Node::Group(_, a) => self.walk(a),
            Node::Back(..) => (None, None),
            Node::Cat(v) => self.cat(&v.iter().collect::<Vec<_>>()),
            Node::Rep(a, lo, hi, _) if lo == hi && *lo <= 16 => self.cat(&vec![&**a; *lo as usize]),
            Node::Rep(a, 0, 1, _) => (self.walk(a).0.filter(|x| x.len() < 8).map(|mut x| { x.push(vec![]); x }), None),
            Node::Rep(_, 0, ..) => (None, None),
            Node::Rep(..) => self.cat(&[n]),
            Node::Alt(v) => {
                let (mut all, mut whole) = (vec![], true);
                for n in v {
                    let (x, m) = self.walk(n);
                    whole &= x.is_some();
                    match x.or(m) { Some(x) if all.len() + x.len() <= MANY => all.extend(x), _ => return (None, None) }
                }
                if whole { (Some(all), None) } else { (None, Some(all)) }
            }
        }
    }
    fn cat(&mut self, v: &[&Node]) -> (Seqs, Seqs) {
        let (mut cur, mut must, mut whole): (Vec<Seq>, Seqs, bool) = (vec![vec![]], None, true);
        for n in v {
            // What a repeat matches varies, but it begins and ends with one pass.
            let (a, varies) = match n { Node::Rep(a, 1..=INF, hi, _) if *hi == INF || *hi > 16 || matches!(n, Node::Rep(_, lo, hi, _) if lo != hi) => (&**a, true), n => (*n, false) };
            let (x, m) = self.walk(a);
            must = better(must, m);
            let Some(x) = x else { must = better(must, Some(core::mem::replace(&mut cur, vec![vec![]]))); whole = false; continue };
            if cur.len() * x.len() > MANY { must = better(must, Some(core::mem::replace(&mut cur, vec![vec![]]))); whole = false; }
            cur = cur.iter().flat_map(|p| x.iter().map(move |q| [&p[..], &q[..]].concat())).collect();
            if varies { must = better(must, Some(core::mem::replace(&mut cur, x))); whole = false; }
        }
        if whole { (Some(cur), must) } else { (None, better(must, Some(cur))) }
    }
}
pub(crate) fn need(n: &Node, mats: &[Mat], o: Mode) -> Option<Need> {
    let mut f = Finder { mats, o, sure: true, odd: false };
    let (whole, must) = f.walk(n);
    f.sure &= whole.is_some();
    let seqs = whole.or(must)?;
    if seqs.iter().any(|s| s.is_empty()) || !f.sure && cost(&seqs) > (1 << 20) / 24 { return None; }
    let mut seqs: Vec<(Seq, bool)> = seqs.into_iter().map(|s| (s, f.sure)).collect();
    if f.odd { for s in [&b"\xC5\xBF"[..], b"\xC4\xB1", b"\xE2\x84\xAA"] { seqs.push((s.iter().map(|&b| Bytes::of(&[b])).collect(), false)); } }
    Some(Need { seqs })
}

// ---- searching for the sequences ----
/// Eight groups of sequences, each known by up to three neighbouring bytes, by half-bytes: a position is a candidate for
/// a group if all of its halves occur in the group.
#[derive(Clone)]
struct Vectors { lo: [[u8; 16]; 3], hi: [[u8; 16]; 3], /** By the low 7 bits of the byte, for AVX-512. */ low: [[u8; 128]; 3], pair: Option<[Rare; 2]>, direct: bool, groups: [Vec<(Seq, usize, bool)>; 8] }
/// The two rarest bytes of a sequence.
fn rarest(s: &Seq) -> Option<[Rare; 2]> {
    let mut v: Vec<(u64, Rare)> = s.iter().enumerate().filter_map(|(at, b)| {
        let mut m = (0..=255u8).filter(|&c| b.has(c));
        let (x, y) = (m.next()?, m.next());
        if m.next().is_some() || y.map_or(false, |y| x ^ y != 32) { return None; }
        Some((b.weight(), Rare { at, byte: y.unwrap_or(x), fold: if y.is_some() { 32 } else { 0 } }))
    }).collect();
    v.sort_by_key(|x| x.0);
    if v.len() < 2 { None } else { Some([v[0].1, v[1].1]) }
}
#[cold]
fn padded<const N: usize>(s: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    out[..s.len()].copy_from_slice(s);
    out
}

impl Vectors {
    fn new(n: Need, eol: u8) -> Self {
        // A single sequence is quicker to find by its two rarest bytes.
        let pair = if n.seqs.len() == 1 { rarest(&n.seqs[0].0) } else { None };
        let mut v = Vectors { lo: [[0; 16]; 3], hi: [[0; 16]; 3], low: [[0; 128]; 3], pair, direct: pair.is_some() && !n.seqs[0].1, groups: Default::default() };
        let k = n.seqs.len();
        for (i, (mut s, sure)) in n.seqs.into_iter().enumerate() {
            for b in &mut s { b.0[eol as usize / 64] &= !(1 << (eol % 64)); }
            let (off, g) = (window(&s).0, if k <= 8 { i } else { i * 8 / k });
            for p in 0..if pair.is_some() { 0 } else { 3 } {
                for b in 0..=255u8 { if s.get(off + p).map_or(true, |x| x.has(b)) { v.lo[p][b as usize & 15] |= 1 << g; v.hi[p][b as usize >> 4] |= 1 << g; v.low[p][b as usize & 127] |= 1 << g; } }
            }
            v.groups[g].push((s, if pair.is_some() { 0 } else { off }, sure));
        }
        v
    }
    /// The first sequence at or after `from`, where s[low..] is what may belong to it, and whether that is a match.
    #[inline]
    #[target_feature(enable = "avx2")]
    #[expect(unsafe_code, reason = "the wide tail only exists when AVX-512 is enabled")]
    fn next(&self, s: &[u8], low: usize) -> Option<(usize, bool)> {
        let mut from = low;
        // Most are near, and the wide loop takes a while to start.
        let near = if has(2) { s.len().min(from + 256) } else { s.len() };
        loop {
            let (i, g) = if let Some(r) = &self.pair {
                (if r[0].fold | r[1].fold != 0 { pair::<true>(r, s, from) } else { pair::<false>(r, s, from) }?, 1)
            } else if let Some(x) = self.next_any(s, from, near) { x } else if near < s.len() { return unsafe { self.next_any64(s, low, near) } } else { return None };
            // Let the DFA verify an inexact pair until the first false positive.
            if self.direct { return Some((i, false)); }
            if let Some(sure) = self.check(&s[low..], i - low, g) { return Some((i, sure)); }
            from = i + 1;
        }
    }
    #[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vbmi2")]
    fn next_any64(&self, s: &[u8], low: usize, mut i: usize) -> Option<(usize, bool)> {
        while i < s.len() {
            // Loaded again after each check, so that they stay in registers while there is nothing to check.
            let t = |k: usize| (simd::load64(self.low[k].first_chunk().unwrap()), simd::load64(self.low[k].last_chunk().unwrap()));
            let (a, b, c) = (t(0), t(1), t(2));
            align();
            let (g, mut m) = loop {
                let tail = &s[i..];
                let small;
                let p = if let Some(p) = tail.first_chunk::<72>() { p } else {
                    small = padded(tail);
                    &small
                };
                // The next two bytes of each position are shifted in: loads at p + 1 and p + 2 would both cross a cache line and take twice as long.
                let (x, y) = (simd::load64(p.first_chunk().unwrap()), simd::load64(p.last_chunk().unwrap()));
                let x = (_mm512_permutex2var_epi8(a.0, x, a.1), _mm512_permutex2var_epi8(b.0, _mm512_shrdi_epi64::<8>(x, y), b.1), _mm512_permutex2var_epi8(c.0, _mm512_shrdi_epi64::<16>(x, y), c.1));
                let g = _mm512_and_si512(x.0, x.1);
                let m = _mm512_test_epi8_mask(g, x.2);
                if m != 0 { break (_mm512_and_si512(g, x.2), m); }
                i += 64 - (tail.as_ptr().addr() & 63);
                if i >= s.len() { return None; }
            };
            let g = simd::bytes64(g);
            while m != 0 {
                let k = m.trailing_zeros() as usize;
                if i + k >= s.len() { return None; }
                if let Some(sure) = self.check(&s[low..], i + k - low, g[k & 63]) { return Some((i + k, sure)); }
                m &= m - 1;
            }
            i += 64 - (s.as_ptr() as usize + i & 63);
        }
        None
    }
    #[target_feature(enable = "avx2")]
    fn next_any(&self, s: &[u8], from: usize, to: usize) -> Option<(usize, u8)> {
        let t = |x: &[u8; 16]| _mm256_broadcastsi128_si256(simd::load16(x));
        let (l0, l1, l2, h0, h1, h2) = (t(&self.lo[0]), t(&self.lo[1]), t(&self.lo[2]), t(&self.hi[0]), t(&self.hi[1]), t(&self.hi[2]));
        let f = _mm256_set1_epi8(15);
        let look = |p: &[u8; 34]| {
            let at = |k: usize, l, h| { let x = simd::load32(p[k..].first_chunk().unwrap()); _mm256_and_si256(_mm256_shuffle_epi8(l, _mm256_and_si256(x, f)), _mm256_shuffle_epi8(h, _mm256_and_si256(_mm256_srli_epi16(x, 4), f))) };
            _mm256_and_si256(_mm256_and_si256(at(0, l0, h0), at(1, l1, h1)), at(2, l2, h2))
        };
        let mut i = from;
        while i < to {
            let tail = &s[i..];
            let a = if let Some(part) = tail.first_chunk() { look(part) } else { look(&padded(tail)) };
            if _mm256_testz_si256(a, a) != 0 { i += 32; continue; }
            let m = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(a, _mm256_setzero_si256())) as u32);
            let k = m.trailing_zeros() as usize;
            if i + k >= to { return None; }
            return Some((i + k, simd::bytes32(a)[k]));
        }
        None
    }
    /// Whether one of the groups' sequences really is around position i, and whether that is a match.
    #[inline(always)]
    fn check(&self, s: &[u8], i: usize, mut g: u8) -> Option<bool> {
        let mut any = None;
        while g != 0 {
            for (q, off, sure) in &self.groups[g.trailing_zeros() as usize] {
                if i >= *off && i - off + q.len() <= s.len() && q.iter().zip(&s[i - off..]).all(|(x, b)| x.has(*b)) { if *sure { return Some(true); } any = Some(false); }
            }
            g &= g - 1;
        }
        any
    }
}

// ---- the DFA ----
const NEW: u32 = u32::MAX;
const HIT: u32 = u32::MAX - 1;
/// Nothing more can match on this line.
const LOST: u32 = u32::MAX - 2;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
struct Word { inner: bool, outer: bool }
/// Instructions that wait for the next character, whether the line starts here or a word character came before, and the start of an unfinished one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct State { pcs: Vec<u32>, start: bool, word: Word, part: ([u8; 3], u8) }
#[derive(Clone)]
pub struct Scan {
    pub re: Regex, exact: Vec<Regex>, eol: u8, vec: Option<Vectors>, /** Bytes read by the DFA and in all, while vec narrows things down. */ work: (usize, usize),
    class: [u8; 256], byte: Vec<u8>, trans: Vec<u32>, states: Vec<State>, index: BTreeMap<State, u32>, held: usize,
    words: bool, anchored: bool, /** Every line matches. */ all: bool, /** Hits need the real engine. */ confirm: bool,
}
impl Scan {
    pub fn grep(pats: &[&[u8]], o: Mode, syn: Syn, whole: Whole, details: bool, eol: u8) -> Result<Scan, Vec<(usize, &'static str)>> {
        let (r, exact, check) = Regex::grep(pats, o, syn, whole, details, eol == 0)?;
        let mut scan = Self::new(r, eol);
        scan.exact = exact;
        scan.confirm |= check;
        Ok(scan)
    }
    pub fn span(&mut self, s: &[u8], from: usize) -> Option<(usize, usize)> {
        if self.exact.is_empty() { return self.re.find(s, from); }
        self.exact.iter_mut().filter_map(|r| r.find(s, from)).min_by_key(|&(a, b)| (a, core::cmp::Reverse(b)))
    }
    pub fn new(mut re: Regex, eol: u8) -> Scan {
        let vec = re.need.take().filter(|_| has(1)).map(|n| Vectors::new(n, eol));
        let words = re.p.iter().any(|i| matches!(i, I::At(a) if !matches!(a, A::Bol | A::Eol | A::Start | A::End)));
        let confirm = re.p.iter().any(|i| matches!(i, I::Back(..) | I::Sub(..)));
        let mut class = [0; 256];
        let mut byte = vec![eol];
        // ASCII bytes that no part of the pattern tells apart share a class.
        let mut kinds: Vec<(u16, bool)> = vec![(0, false)];
        for b in 0..=255u8 {
            if b == eol { continue; }
            let kind = if b < 128 { (re.ascii[b as usize], words && re.is_word(b as u32)) } else if re.o.utf8 { (u16::MAX, false) } else { (re.classify(b as u32), false) };
            let k = if kind.0 == u16::MAX { None } else { (1..kinds.len()).find(|&k| kinds[k] == kind) };
            class[b as usize] = k.unwrap_or_else(|| { kinds.push(kind); byte.push(b); byte.len() - 1 }) as u8;
        }
        let mut s = Scan { re, exact: vec![], eol, vec, work: (0, 0), class, byte, trans: vec![], states: vec![], index: BTreeMap::new(), held: 0, words, anchored: false, all: false, confirm };
        let mut v = vec![];
        let words = [Word::default(), Word { inner: true, outer: true }, Word { inner: true, outer: false }];
        s.anchored = words.into_iter().all(|w| { s.re.bump(); !s.close(0, (false, w), None, &mut v) && v.is_empty() });
        s.reset();
        s
    }
    fn reset(&mut self) {
        self.trans.clear(); self.states.clear(); self.index.clear(); self.held = 0;
        let mut pcs = vec![];
        self.re.bump();
        self.all = self.close(0, (true, Word::default()), None, &mut pcs);
        pcs.sort_unstable();
        self.add(State { pcs, start: true, word: Word::default(), part: ([0; 3], 0) });
    }
    fn add(&mut self, s: State) -> u32 {
        let k = self.trans.len() as u32;
        self.held += s.pcs.len() * 8 + self.byte.len() * 4 + 128;
        self.trans.resize(self.trans.len() + self.byte.len(), NEW);
        self.states.push(s.clone());
        self.index.insert(s, k);
        k
    }
    /// Adds what's reachable from pc without a character. Assertions about the next one wait, unless it's known, as
    /// (line end, word character). True if that is a match.
    fn close(&mut self, pc: u32, before: (bool, Word), next: Option<(bool, Word)>, out: &mut Vec<u32>) -> bool {
        let mut st = vec![pc];
        while let Some(pc) = st.pop() {
            if self.re.mark[pc as usize] == self.re.gen { continue; }
            self.re.mark[pc as usize] = self.re.gen;
            match self.re.p[pc as usize] {
                I::Mat(_) => out.push(pc),
                // Could be anything, so it's a repeat of any character.
                I::Back(..) => { out.push(pc); st.push(pc + 1); }
                I::Split(a, b) => { st.push(b); st.push(a); }
                I::Jmp(a) | I::Sub(Sub::Ahead(_) | Sub::Behind(..), a) => st.push(a),
                I::Match => return true,
                I::At(A::Bol | A::Start) => if before.0 { st.push(pc + 1) },
                I::At(A::Wl) => if !before.1.outer { st.push(pc + 1) },
                I::At(a) => match next {
                    None => if !(a == A::Ws && before.1.inner || a == A::We && !before.1.inner) { out.push(pc) },
                    Some((end, w)) => if match a { A::Eol | A::End => end, A::Wb => before.1.inner != w.inner, A::Nwb => before.1.inner == w.inner, A::Ws => !before.1.inner && w.inner, A::We => before.1.inner && !w.inner, _ => !w.outer } { st.push(pc + 1) },
                },
                _ => st.push(pc + 1),
            }
        }
        false
    }
    /// Settles what waited for the next character. None if that is a match.
    fn settle(&mut self, s: &State, next: (bool, Word)) -> Option<Vec<u32>> {
        let mut v = vec![];
        self.re.bump();
        for &pc in &s.pcs { if let I::At(_) = self.re.p[pc as usize] { if self.close(pc, (s.start, s.word), Some(next), &mut v) { return None; } } else { v.push(pc); } }
        Some(v)
    }
    fn step(&mut self, s: &State, c: u32) -> Option<State> {
        let outer = self.words && self.re.is_word(c);
        let word = Word { outer, inner: outer || self.words && (0xDC80..0xDD00).contains(&c) && self.re.boundary_word(c) };
        let v = self.settle(s, (false, word))?;
        let mut pcs = vec![];
        self.re.bump();
        for pc in v {
            let next = match self.re.p[pc as usize] { I::Mat(m) => if self.re.hits(m as usize, c) { pc + 1 } else { continue }, _ => pc };
            if self.close(next, (false, word), None, &mut pcs) { return None; }
        }
        // A match can start here too.
        if self.close(0, (false, word), None, &mut pcs) { return None; }
        pcs.sort_unstable();
        Some(State { pcs, start: false, word, part: ([0; 3], 0) })
    }
    /// The state after one more byte.
    fn feed(&mut self, s: &State, b: u8) -> u32 {
        if s.start && s.part.1 == 0 && self.re.skip_byte(b) { return 0; }
        let mut s = s.clone();
        let mut q = s.part.0[..s.part.1 as usize].to_vec();
        q.push(b);
        s.part = ([0; 3], 0);
        while !q.is_empty() {
            if q[0] == self.eol { return if self.settle(&s, (true, Word::default())).is_none() { HIT } else { 0 }; }
            let want = match q[0] { 0xC2..=0xDF => 2, 0xE0..=0xEF => 3, 0xF0..=0xF4 => 4, _ => 1 };
            if self.re.o.utf8 && q.len() < want && q[1..].iter().all(|b| b & 0xC0 == 0x80) {
                s.part.1 = q.len() as u8;
                s.part.0[..q.len()].copy_from_slice(&q);
                break;
            }
            let (c, n) = decode(&q, 0, self.re.o.utf8);
            match self.step(&s, c) { Some(t) => s = t, None => return HIT }
            q.drain(..n);
        }
        if self.anchored && s.pcs.is_empty() && s.part.1 == 0 { return LOST; }
        if let Some(&k) = self.index.get(&s) { return k; }
        if self.held > 8 << 20 { self.reset(); }
        self.add(s)
    }
    #[cold]
    #[inline(never)]
    fn learn(&mut self, from: u32, class: u8) -> u32 {
        let s = self.states[from as usize / self.byte.len()].clone();
        let to = self.feed(&s, self.byte[class as usize]);
        // Not after a reset.
        if self.states.get(from as usize / self.byte.len()) == Some(&s) { self.trans[from as usize + class as usize] = to; }
        to
    }
    /// Where the first match in s[from..] becomes certain: at the latest at the end of its line.
    fn dfa(&mut self, s: &[u8], from: usize) -> Option<usize> {
        let mut i = from;
        let mut q = 0u32;
        'all: while i < s.len() {
            let mut t;
            let step = |q: u32, c: u8| self.trans[q as usize + self.class[c as usize] as usize];
            loop {
                if let Some(&[a,b,c,d]) = s[i..].first_chunk() {
                    t = step(q, a); if t >= LOST { break; }
                    let u = step(t, b); if u >= LOST { q = t; t = u; i += 1; break; }
                    let v = step(u, c); if v >= LOST { q = u; t = v; i += 2; break; }
                    t = step(v, d); if t >= LOST { q = v; i += 3; break; }
                    q = t; i += 4;
                } else {
                    if i == s.len() { break 'all; }
                    t = step(q, s[i]); if t >= LOST { break; }
                    q = t; i += 1;
                }
            }
            if t == NEW { t = self.learn(q, self.class[s[i] as usize]); }
            match t { HIT => return Some(i), LOST => { i += memchr(&s[i..], self.eol)?; q = 0; } t => q = t }
            i += 1;
        }
        None
    }
    /// First matching line in s[from..]. The range starts and ends at line boundaries.
    pub fn find(&mut self, s: &[u8], mut from: usize) -> Option<(usize, usize)> {
        while from < s.len() {
            let (i, sure) = if self.all { (from, true) } else if let Some(v) = &self.vec {
                #[expect(unsafe_code, reason = "Scan::new only constructs Vectors on AVX2")]
                unsafe { v.next(s, from) }?
            } else { (self.dfa(s, from)?, true) };
            let (a, b) = self.line(s, from, i);
            if !sure {
                self.work = (self.work.0 + b - a + 32, self.work.1 + b - from);
                // The sequences are too common to save anything.
                if self.work.0 > 1 << 16 && self.work.0 > self.work.1 / 4 * 3 { self.vec = None; }
                if self.dfa(&s[..=b], a).is_none() {
                    if let Some(v) = &mut self.vec { v.direct = false; }
                    from = b + 1;
                    continue;
                }
            }
            if !self.confirm && !self.re.skip_byte(s[a]) || self.span(&s[a..b], 0).is_some() { return Some((a, b)); }
            from = b + 1;
        }
        None
    }
    #[inline]
    fn line(&self, s: &[u8], from: usize, i: usize) -> (usize, usize) { (memrchr(&s[from..i], self.eol).map_or(from, |k| from + k + 1), memchr(&s[i..], self.eol).map_or(s.len(), |k| i + k)) }
}
