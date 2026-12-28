use crate::*;
use bare::{cli::{Long, Options}, locale};
use core::arch::x86_64::*;
use cut::quoted;

const HELP: &[u8] = br"Usage: tr [OPTION]... STRING1 [STRING2]
Translate bytes on standard input from STRING1 to STRING2.

  -c, -C, --complement       use all bytes outside STRING1 in ascending order
  -d, --delete               delete STRING1 instead of translating
  -s, --squeeze-repeats      keep one of each run of bytes from the last STRING
  -t, --truncate-set1        do not extend STRING2 by repeating its last byte

Strings accept ranges (a-z), octal escapes (\NNN), \\ \a \b \f \n \r \t \v,
classes ([:digit:]), [=c=] and repetitions [c*n]. In STRING2, [c*] fills
the array to the length of STRING1. Use [:lower:] [:upper:] for upper case.
";

fn unescape(mut s: &[u8]) -> (Vec<u8>, Vec<bool>) {
    let mut bytes = Vec::with_capacity(s.len());
    let mut escaped = Vec::with_capacity(s.len());
    while let Some((&c, rest)) = s.split_first() {
        s = rest;
        escaped.push(c == b'\\');
        if c != b'\\' { bytes.push(c); continue; }
        let Some((&c, rest)) = s.split_first() else {
            say(&[b"warning: an unescaped backslash at end of string is not portable"]);
            bytes.push(b'\\');
            break;
        };
        let mut b = match c {
            b'a' => 7, b'b' => 8, b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9, b'v' => 11,
            b'0'..=b'7' => c - b'0', _ => c,
        };
        let start = s;
        s = rest;
        if (b'0'..=b'7').contains(&c) {
            for _ in 0..2 {
                let Some(&d @ b'0'..=b'7') = s.first() else { break };
                if b >= 32 {
                    say(&[b"warning: the ambiguous octal escape \\", &start[..3], b" is being\n\tinterpreted as the 2-byte sequence \\0", &start[..2], b", ", &[d]]);
                    break;
                }
                b = b * 8 + (d - b'0');
                s = &s[1..];
            }
        }
        bytes.push(b);
    }
    (bytes, escaped)
}

fn display(s: &[u8], range: bool) -> Vec<u8> {
    let mut v = vec![];
    for &c in s {
        if (32..127).contains(&c) { v.push(c); }
        else if !range && (7..=13).contains(&c) { v.extend([b'\\', b"abtnvfr"[c as usize - 7]]); }
        else { v.extend([b'\\', b'0' + (c >> 6), b'0' + (c >> 3 & 7), b'0' + (c & 7)]); }
    }
    v
}

fn repeat(s: &[u8]) -> usize {
    if s.is_empty() { return 0; }
    let radix = if s[0] == b'0' { 8 } else { 10 };
    let t = &s[s.iter().take_while(|&&c| matches!(c, 9..=13 | b' ')).count()..];
    if !t.starts_with(b"-") {
        if let Some(n) = core::str::from_utf8(t).ok().and_then(|s| usize::from_str_radix(s, radix).ok()) {
            if n != usize::MAX { return n; }
        }
    }
    die(1, &[b"invalid repeat count ", &quoted(&display(s, false)), b" in [c*n] construct"])
}

/// One ascending range or a repetition. Even very large counts take constant space.
#[derive(Clone, Copy)]
struct Run { byte: u8, len: usize, ascending: bool, case: bool }
impl Run {
    fn at(self, n: usize) -> u8 { if self.ascending { self.byte + n as u8 } else { self.byte } }
}
#[derive(Default)]
struct Set { runs: Vec<Run>, class: bool, other: bool, equiv: bool }
impl Set {
    fn range(&mut self, a: u8, b: u8, case: bool) {
        if b < a { die(1, &[b"range-endpoints of '", &display(&[a], true), b"-", &display(&[b], true), b"' are in reverse collating sequence order"]); }
        self.runs.push(Run { byte: a, len: b as usize + 1 - a as usize, ascending: true, case });
    }
    fn class(&mut self, name: &[u8]) {
        if name.is_empty() { die(1, &[b"missing character class name '[::]'"]); }
        let Some(k) = locale::class(name) else { die(1, &[b"invalid character class ", &quoted(&display(name, false))]); };
        self.class = true;
        let case = matches!(k, locale::UPPER | locale::LOWER);
        self.other |= !case;
        let mut c = 0;
        while c < 128 {
            if !locale::is(k, c) { c += 1; continue; }
            let a = c;
            while c < 127 && locale::is(k, c + 1) { c += 1; }
            self.range(a as u8, c as u8, case);
            c += 1;
        }
    }
    fn parse(text: &[u8]) -> Self {
        let (s, escaped) = unescape(text);
        let is = |i: usize, c| s.get(i) == Some(&c) && !escaped[i];
        let mut set = Self::default();
        let mut i = 0;
        // Avoid rescanning a long malformed array for each unmatched '['.
        let (mut close, mut repeat_end) = ([0; 2], 0);
        while i < s.len() {
            if is(i, b'[') && i + 3 < s.len() {
                let tag = s[i + 1];
                let k = (tag == b'=') as usize;
                let rep = if is(i + 2, b'*') {
                    if repeat_end < i + 3 {
                        repeat_end = (i + 3..s.len()).find(|&j| escaped[j] || s[j] == b']').unwrap_or(s.len());
                    }
                    (repeat_end < s.len() && !escaped[repeat_end]).then_some(repeat_end)
                } else { None };
                if matches!(tag, b':' | b'=') && !escaped[i + 1] {
                    if close[k] < i + 2 {
                        close[k] = (i + 2..s.len() - 1).find(|&j| is(j, tag) && is(j + 1, b']')).unwrap_or(s.len());
                    }
                    let j = close[k];
                    if j < s.len() && rep.is_none_or(|r| j < r) {
                        let name = &s[i + 2..j];
                        if tag == b':' { set.class(name); }
                        else {
                            if name.is_empty() { die(1, &[b"missing equivalence class character '[==]'"]); }
                            if name.len() > 1 { die(1, &[&display(name, false), b": equivalence class operand must be a single character"]); }
                            set.equiv = true;
                            set.range(name[0], name[0], false);
                        }
                        i = j + 2;
                        continue;
                    }
                }
                if let Some(j) = rep {
                    set.runs.push(Run { byte: tag, len: repeat(&s[i + 3..j]), ascending: false, case: false });
                    i = j + 1;
                    continue;
                }
            }
            let end = if i + 2 < s.len() && is(i + 1, b'-') { i + 2 } else { i };
            set.range(s[i], s[end], false);
            i = end + 1;
        }
        if set.len() == usize::MAX { die(1, &[b"too many characters in set"]); }
        set
    }
    fn len(&self) -> usize { self.runs.iter().fold(0usize, |n, r| n.saturating_add(r.len)) }
    fn members(&self, complement: bool) -> [u8; 256] {
        let mut m = [if complement { 255 } else { 0 }; 256];
        for &r in &self.runs {
            if r.len > 0 { m[r.byte as usize..=r.at(r.len - 1) as usize].fill(if complement { 0 } else { 255 }); }
        }
        m
    }
    fn complement(&mut self) {
        let m = self.members(true);
        self.runs.clear();
        for (i, &b) in m.iter().enumerate() { if b != 0 { self.range(i as u8, i as u8, false); } }
    }
}

fn translate(a: &Set, b: &mut Set, complement: bool, truncate: bool) -> [u8; 256] {
    if b.equiv { die(1, &[b"[=c=] expressions may not appear in string2 when translating"]); }
    if b.other { die(1, &[b"when translating, the only character classes that may appear in\nstring2 are 'upper' and 'lower'"]); }
    let len = a.len();
    let extra = len.saturating_sub(b.len());
    if let Some(r) = b.runs.iter_mut().find(|r| r.len == 0) { r.len = extra; }
    b.runs.retain(|r| r.len != 0);
    let mut map = core::array::from_fn(|i| i as u8);
    let (mut i, mut offset) = (0, 0);
    for &to in &b.runs {
        if to.case && !complement && (offset != 0 || !a.runs.get(i).is_some_and(|r| r.case)) {
            die(1, &[b"misaligned [:upper:] and/or [:lower:] construct"]);
        }
        let mut j = 0;
        while j < to.len && i < a.runs.len() {
            let from = a.runs[i];
            let n = (from.len - offset).min(to.len - j);
            // GNU consumes an aligned case pair as one entry. Only opposite cases convert the whole class.
            if to.case && from.case && to.byte == from.byte { map[from.byte as usize] = to.byte; }
            else if from.ascending {
                for k in 0..n { map[from.at(offset + k) as usize] = to.at(j + k); }
            } else { map[from.byte as usize] = to.at(j + n - 1); }
            j += n;
            offset += n;
            if offset == from.len { i += 1; offset = 0; }
        }
        if j < to.len { break; }
    }
    if !truncate && i < a.runs.len() {
        let Some(&last) = b.runs.last() else { die(1, &[b"when not truncating set1, string2 must be non-empty"]); };
        if last.case { die(1, &[b"when translating with string1 longer than string2,\nthe latter string must not end with a character class"]); }
        let fill = last.at(last.len - 1);
        for &r in &a.runs[i..] {
            map[r.at(offset) as usize..=r.at(r.len - 1) as usize].fill(fill);
            offset = 0;
        }
    }
    if complement && a.class && (len == 0 || b.len() > len || truncate && b.len() != len || b.members(false).iter().filter(|&&x| x != 0).count() != 1) {
        die(1, &[b"when translating with complemented character classes,\nstring2 must map all characters in the domain to one"]);
    }
    map
}

#[derive(Clone, Copy, PartialEq)]
enum Op { Map, Delete, Squeeze, DeleteSqueeze }

/// Two 128-entry shuffles and the sign bit index the entire byte alphabet.
#[target_feature(enable = "avx512f,avx512bw,avx512vbmi,avx512vbmi2,popcnt")]
unsafe fn wide(s: &mut [u8], table: &[u8; 256], op: Op, prev: u16) -> usize {
    let load = |p: *const u8| _mm512_loadu_si512(p.cast());
    let p = table.as_ptr();
    let (a, b, c, d) = (load(p), load(p.add(64)), load(p.add(128)), load(p.add(192)));
    let mut last = _mm512_set1_epi8(if prev == 256 { !s[0] } else { prev as u8 } as i8);
    let before = load(core::array::from_fn::<u8, 64, _>(|i| (i + 63) as u8).as_ptr());
    let mut n = 0;
    let p = s.as_mut_ptr();
    for i in (0..s.len()).step_by(64) {
        let x = load(p.add(i));
        let y = _mm512_mask_blend_epi8(_mm512_movepi8_mask(x), _mm512_permutex2var_epi8(a, x, b), _mm512_permutex2var_epi8(c, x, d));
        if op == Op::Map { _mm512_storeu_si512(p.add(i).cast(), y); n += 64; }
        else {
            let mut drop = _mm512_movepi8_mask(y);
            if op == Op::Squeeze {
                drop &= _mm512_cmpeq_epi8_mask(x, _mm512_permutex2var_epi8(last, before, x));
                last = x;
            }
            // Output never overtakes unread input.
            _mm512_storeu_si512(p.add(n).cast(), _mm512_maskz_compress_epi8(!drop, x));
            n += (!drop).count_ones() as usize;
        }
    }
    n
}

/// The scalar path can delete and squeeze together. Deleted bytes do not interrupt a run.
#[inline(always)]
fn compact(s: &mut [u8], k: usize, mut n: usize, table: &[u8; 256], op: Op, prev: &mut u16) -> usize {
    debug_assert!(n <= k);
    let mut last = if n == 0 { *prev } else { s[n - 1] as u16 };
    for i in k..s.len() {
        let c = s[i];
        let mode = table[c as usize];
        // At most i earlier bytes survived.
        unsafe { *s.get_unchecked_mut(n) = c; }
        if op == Op::Delete { n += (mode == 0) as usize; }
        else if op == Op::DeleteSqueeze {
            n += (mode <= (last != c as u16) as u8) as usize;
            if mode < 2 { last = c as u16; }
        } else {
            n += ((mode == 0) | (last != c as u16)) as usize;
            last = c as u16;
        }
    }
    if op != Op::Delete { *prev = last; }
    n
}

fn apply(s: &mut [u8], table: &[u8; 256], op: Op, prev: &mut u16) -> usize {
    if op == Op::DeleteSqueeze { return compact(s, 0, 0, table, Op::DeleteSqueeze, prev); }
    let k = if rt::has(2) { s.len() & !63 } else { 0 };
    let n = if k > 0 { unsafe { wide(&mut s[..k], table, op, *prev) } } else { 0 };
    if op == Op::Map {
        let get = |c: u8| table[c as usize];
        let (quads, tail) = s[k..].as_chunks_mut::<4>();
        for b in quads { *b = [get(b[0]), get(b[1]), get(b[2]), get(b[3])]; }
        for c in tail { *c = get(*c); }
        return s.len();
    }
    if op == Op::Squeeze { compact(s, k, n, table, Op::Squeeze, prev) }
    else { compact(s, k, n, table, Op::Delete, prev) }
}

/// Serial paste replaces or removes each record separator except the last one.
pub(super) fn replace(s: &mut [u8], from: u8, to: Option<u8>) -> usize {
    if to == Some(from) { return s.len(); }
    let mut table = if to.is_some() { core::array::from_fn(|i| i as u8) } else { [0; 256] };
    table[from as usize] = to.unwrap_or(255);
    apply(s, &table, if to.is_some() { Op::Map } else { Op::Delete }, &mut 256)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    cut::check_locale(args, true);
    let mut o = Options::new(args, b"", b"", &[Long("complement", b'c' as u32, 0), Long("delete", b'd' as u32, 0),
        Long("squeeze-repeats", b's' as u32, 0), Long("truncate-set1", b't' as u32, 0),
        Long("help", 256, 0), Long("version", 257, 0)], usage1);
    o.strict = true;
    let (mut complement, mut delete, mut squeeze, mut truncate) = (false, false, false, false);
    while let Some((c, _)) = o.next() {
        if c == 256 { cli::write(HELP); return 0; }
        if c == 257 { return about(); }
        match c as u8 {
            b'A' => { locale::set(0, b"C"); }
            b'c' | b'C' => complement = true, b'd' => delete = true, b's' => squeeze = true,
            b't' => truncate = true, _ => o.invalid(c),
        }
    }
    let words = o.free;
    if words.is_empty() { say(&[b"missing operand"]); usage1(); }
    if words.len() == 1 && delete == squeeze {
        say(&[b"missing operand after ", &quoted(words[0]), b"\nTwo strings must be given when ",
            if delete { b"both deleting and squeezing repeats." } else { b"translating." }]);
        usage1();
    }
    let max = if delete && !squeeze { 1 } else { 2 };
    if words.len() > max {
        say(&[b"extra operand ", &quoted(words[max]), if words.len() == 2 { b"\nOnly one string may be given when deleting without squeezing repeats." } else { b"" }]);
        usage1();
    }
    // GNU tr's arrays contain bytes, even in UTF-8 locales.
    let mut a = Set::parse(words[0]);
    let mut b = words.get(1).map_or_else(Set::default, |s| Set::parse(s));
    if a.runs.iter().any(|r| r.len == 0) { die(1, &[b"the [c*] repeat construct may not appear in string1"]); }
    let repeats = b.runs.iter().filter(|r| r.len == 0).count();
    if repeats > 1 { die(1, &[b"only one [c*] repeat construct may appear in string2"]); }
    if delete && repeats > 0 { die(1, &[b"the [c*] construct may appear in string2 only when translating"]); }
    let mut map = if delete { Some((Op::Delete, a.members(complement))) }
        else if words.len() == 2 {
            if complement { a.complement(); }
            Some((Op::Map, translate(&a, &mut b, complement, truncate)))
        } else { None };
    let mut sq = squeeze.then(|| if words.len() == 2 { b.members(false) } else { a.members(complement) });
    if let (Some((op, d)), Some(t)) = (&mut map, &sq) {
        if *op == Op::Delete && !rt::has(2) {
            // 0 always passes, 1 only on a change, 2 never.
            for (x, y) in d.iter_mut().zip(t) { *x = if *x != 0 { 2 } else { y & 1 }; }
            *op = Op::DeleteSqueeze;
            sq = None;
        }
    }
    let mut buf = Buf::new(64 << 10);
    let mut prev = 256;
    loop {
        let mut n = match buf.fill(0, usize::MAX) {
            Ok([]) => break, Ok(b) => b.len(), Err(e) => die(1, &[b"read error: ", &sys::strerr(e)]),
        };
        if let Some((op, table)) = &map { n = apply(&mut buf.0, table, *op, &mut prev); }
        if let Some(table) = &sq { n = apply(&mut buf.0[..n], table, Op::Squeeze, &mut prev); }
        if n != 0 { cli::write(&buf.0[..n]); }
    }
    0
}
