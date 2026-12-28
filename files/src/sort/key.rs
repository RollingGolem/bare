use super::*;
use bare::num::{self, Kind};
use core::ops::Range;

const LETTERS: &[u8] = b"bdfghiMnRrV";
pub(super) const BLANK: u16 = 1;
pub(super) const DICT: u16 = 2;
pub(super) const FOLD: u16 = 4;
pub(super) const GENERAL: u16 = 8;
pub(super) const HUMAN: u16 = 16;
pub(super) const IGNORE: u16 = 32;
pub(super) const MONTH: u16 = 64;
pub(super) const NUMERIC: u16 = 128;
pub(super) const RANDOM: u16 = 256;
pub(super) const REVERSE: u16 = 512;
pub(super) const VERSION: u16 = 1024;
pub(super) const END_BLANK: u16 = 2048;
pub(super) const NUMBERS: u16 = GENERAL | HUMAN | NUMERIC;
pub(super) fn flag(c: u8) -> u16 { LETTERS.iter().position(|x| *x == c).map_or(0, |i| 1 << i) }
pub(super) fn letters(f: u16) -> Vec<u8> { LETTERS.iter().enumerate().filter_map(|(i, c)| (f & (1 << i) != 0).then_some(*c)).collect() }

/// Start field and character count from zero. An end field includes the whole field unless given a character count.
#[derive(Clone, Copy)]
pub(super) struct Key {
    pub first: usize, pub skip: usize, pub last: usize, pub take: usize,
    pub flags: u16, pub old: bool,
}
impl Key {
    pub fn whole() -> Self { Self { first: 0, skip: 0, last: usize::MAX, take: 0, flags: 0, old: false } }
    pub fn parse(arg: Arg) -> Self {
        let mut k = Self::whole();
        let mut s = arg;
        let legacy = s.starts_with(b"\0");
        if legacy { k.old = true; s = &s[2..]; }
        let bad = |m: &[u8]| -> ! { die(2, &[m, b": invalid field specification ", &quoted(arg)]) };
        let num = |s: &mut &[u8], place: &[u8]| digits(s).unwrap_or_else(|| die(2, &[b"invalid number ", place, b": invalid count at start of ", &quoted(s)]));
        for end in [false, true] {
            if end {
                if s.is_empty() { break; }
                if legacy { s = &s[2..]; } else if s[0] == b',' { s = &s[1..]; } else { bad(b"stray character in field spec"); }
            }
            let f = num(&mut s, if end { b"after ','" } else { b"at field start" });
            if !legacy && f == 0 { bad(b"field number is zero"); }
            let c = if s.first() == Some(&b'.') { s = &s[1..]; num(&mut s, b"after '.'") } else { (!end && !legacy) as usize };
            if end {
                k.last = f.saturating_add((legacy && c != 0) as usize);
                k.take = c;
            } else {
                if !legacy && c == 0 { bad(b"character offset is zero"); }
                k.first = f - (!legacy) as usize;
                k.skip = c - (!legacy) as usize;
            }
            while let Some(&c) = s.first() {
                let f = flag(c);
                if f == 0 { break; }
                k.flags |= if end && f == BLANK { END_BLANK } else { f };
                s = &s[1..];
            }
        }
        if !s.is_empty() {
            if legacy { die(2, &[b"stray character in field spec: invalid field specification ", &quoted(arg.split(|c| *c == b' ').next_back().unwrap())]); }
            bad(b"stray character in field spec");
        }
        k
    }
    pub fn range(&self, s: &[u8], o: &Sort) -> Range<usize> {
        let field = |mut n: usize, mut i: usize| {
            if let Some(t) = o.tab {
                while n != 0 && i < s.len() {
                    let Some(k) = sys::find(&s[i..], t) else { return s.len() };
                    i += k + t.len();
                    n -= 1;
                }
                i
            } else { i + lines::fields(&s[i..], n, o.utf8) }
        };
        let pos = |i: usize, b: u16, n: usize| {
            let i = if self.flags & b != 0 { blanks(s, i, o.utf8) } else { i };
            i + lines::chars(&s[i..], n, o.utf8)
        };
        let base = if self.first == 0 { 0 } else { field(self.first, 0) };
        let j = if self.last == usize::MAX { s.len() } else if self.last == 0 { 0 } else {
            let start = if self.last <= self.first { field(self.last - 1, 0) } else { field(self.last - self.first - 1, base) };
            if self.take != 0 { pos(start, END_BLANK, self.take) }
            else if let Some(t) = o.tab { sys::find(&s[start..], t).map_or(s.len(), |n| start + n) }
            else { field(1, start) }
        };
        // An unqualified start skips blanks only up to the key end, even if the separator is a blank.
        let i = if self.first == 0 && self.skip == 0 && self.flags & BLANK != 0 { blanks(&s[..j], 0, o.utf8) }
            else { pos(base, BLANK, self.skip) };
        i..j
    }
    fn text<'a>(&self, s: &'a [u8], o: &Sort, buf: &'a mut Vec<u8>) -> (&'a [u8], bool) {
        let r = self.range(s, o);
        let backwards = o.utf8 && r.start > r.end;
        let s = &s[r.start..r.end.max(r.start)];
        let f = self.flags;
        if f & (DICT | FOLD | IGNORE) == 0 || f & NUMBERS != 0 { return (s, backwards); }
        buf.clear();
        let mut i = 0;
        while i < s.len() {
            let (c, n) = loc::decode(s, i, o.utf8);
            let keep = if f & DICT != 0 { loc::is(loc::ALNUM, c) || loc::is(6, c) || c == 10 && !o.utf8 }
                else { f & IGNORE == 0 || loc::is(8, c) && (c < 128 || o.utf8) };
            if keep && (c < 128 || o.utf8 || f & (DICT | IGNORE) == 0) {
                let d = if f & FOLD != 0 && (c < 128 || o.utf8) { loc::upper(c) } else { c };
                if d == c { buf.extend_from_slice(&s[i..i + n]); } else { loc::push_utf8(buf, d); }
            }
            i += n;
        }
        (buf, backwards)
    }
}

/// Convert the old +FIELD [-END] pair to one key before getopt sees -END.
pub(super) fn legacy(args: &[Arg]) -> Option<Vec<Arg>> {
    if !args.iter().any(|x| matches!(x, [b'+', b'0'..=b'9', ..] | [b'-', .., b'y'])) { return None; }
    let old = lines::old();
    let strict = rt::getenv(b"POSIXLY_CORRECT").is_some();
    let mut out = vec![args[0]];
    let mut i = 1;
    while i < args.len() {
        let a = args[i];
        if a == b"--" { out.extend_from_slice(&args[i..]); break; }
        i += 1;
        if a.starts_with(b"-") && a.len() > 1 {
            let val = lines::following(a, b"koStTy", LONG);
            if val && !a.starts_with(b"--") && a.ends_with(b"y") && i < args.len() && !args[i].iter().all(u8::is_ascii_digit) {
                if a.len() > 2 { out.push(&a[..a.len() - 1]); }
                continue;
            }
            out.push(a);
            if val && i < args.len() { out.push(args[i]); i += 1; }
            continue;
        }
        let paired = matches!(args.get(i).copied(), Some([b'-', b'0'..=b'9', ..]));
        if a.starts_with(b"+") && (old || paired && !strict) {
            let mut rest = &a[1..];
            if digits(&mut rest).is_some() && (!rest.starts_with(b".") || { rest = &rest[1..]; digits(&mut rest).is_some() }) && rest.iter().all(|c| flag(*c) != 0) {
                let end = if paired { i += 1; args[i - 1] } else { b"" };
                out.push(b"-k");
                out.push([&b"\0"[..], a, if paired { b" " } else { b"" }, end].concat().leak());
                continue;
            }
        }
        out.push(a);
        if strict { out.extend_from_slice(&args[i..]); break; }
    }
    Some(out)
}

pub(super) fn blanks(s: &[u8], mut i: usize, utf8: bool) -> usize {
    while i < s.len() { let (b, n) = lines::blank(s, i, utf8); if !b { break; } i += n; }
    i
}
pub(super) fn month(s: &[u8]) -> u64 {
    const MONTHS: &[u8] = b"JANFEBMARAPRMAYJUNJULAUGSEPOCTNOVDEC";
    if s.len() < 3 { return 0; }
    MONTHS.chunks_exact(3).position(|name| s[..3].eq_ignore_ascii_case(name)).map_or(0, |i| i as u64 + 1)
}
pub(super) fn suffix(c: u8) -> u64 {
    if c == b'k' { return 1; }
    b"KMGTPEZYRQ".iter().position(|x| *x == c).map_or(0, |i| i as u64 + 1)
}

/// Sign, unit, integer length and 13 digits. An odd tag has more digits, so a tie needs the full comparison.
struct Decimal<'a> { tag: u64, whole: &'a [u8], len: usize, fraction: &'a [u8] }
impl<'a> Decimal<'a> {
    fn new(s: &'a [u8], comma: bool, human: bool) -> Self {
        const SCALE: [u64; 14] = [10000000000000, 1000000000000, 100000000000, 10000000000, 1000000000, 100000000, 10000000, 1000000, 100000, 10000, 1000, 100, 10, 1];
        let neg = s.first() == Some(&b'-');
        let mut i = neg as usize;
        let (mut len, mut head, mut valid) = (0, 0u64, true);
        let mut start = i;
        while let Some(&c) = s.get(i) {
            if c.is_ascii_digit() {
                if len != 0 || c != b'0' {
                    if len == 0 { start = i; }
                    if len < 13 { head = head * 10 + (c - b'0') as u64; }
                    len += 1;
                }
            } else if comma && c == b',' {
                valid &= i > neg as usize && s.get(i + 1).is_some_and(u8::is_ascii_digit);
            } else { break; }
            i += 1;
        }
        let whole = if len == 0 { &s[..0] } else { &s[start..i] };
        let mut fraction = &s[..0];
        let mut used = len.min(13);
        if s.get(i) == Some(&b'.') {
            i += 1;
            let j = i;
            let mut end = j;
            while let Some(c @ b'0'..=b'9') = s.get(i) {
                if used < 13 { head = head * 10 + (c - b'0') as u64; used += 1; }
                i += 1;
                if *c != b'0' { end = i; }
            }
            fraction = &s[j..end];
        }
        let unit = if human && valid && i < s.len() { suffix(s[i]) } else { 0 };
        let mag = if len == 0 && fraction.is_empty() { 0 } else {
            let value = if len >= 16383 { 0 } else { head * SCALE[used] };
            let prefix = (unit << 58) + ((len.min(16383) as u64) << 44) + value + 1;
            (prefix << 1) | (len + fraction.len() > 13) as u64
        };
        let tag = if neg { (1 << 63) - mag } else { (1 << 63) + mag };
        Self { tag, whole, len, fraction }
    }
    fn cmp(&self, b: &Self) -> Ordering {
        self.tag.cmp(&b.tag).then_with(|| {
            let digits = |c: &&u8| **c != b',';
            let c = self.len.cmp(&b.len)
                .then_with(|| self.whole.iter().filter(digits).cmp(b.whole.iter().filter(digits)))
                .then_with(|| self.fraction.cmp(b.fraction));
            if self.tag < 1 << 63 { c.reverse() } else { c }
        })
    }
}

/// Keep all 64 significand bits of strtold. Non-numbers come before both signs of NaN.
fn general(s: &[u8]) -> u128 {
    let (v, n) = num::parse(s);
    if n == 0 { return 0; }
    let sign = 1u128 << 80;
    match v.kind {
        Kind::Nan => if v.neg { 1 } else { 2 },
        Kind::Inf => if v.neg { 3 } else { sign * 2 },
        Kind::Num if v.m == 0 => sign,
        Kind::Num => {
            let value = ((v.e + 16445) as u128) << 64 | v.m as u128;
            if v.neg { sign - value } else { sign + value }
        }
    }
}
fn first8(s: &[u8]) -> u64 {
    if let Some(b) = s.first_chunk() { u64::from_be_bytes(*b) }
    else { let mut b = [0; 8]; b[..s.len()].copy_from_slice(s); u64::from_be_bytes(b) }
}

// Encode a prefix of ls's version order. Stop at an all-zero run, which can tie the end of a stem.
fn version_prefix(s: &[u8]) -> u64 {
    let mut p = [0; 8];
    let mut j = 0;
    match s {
        b"" => return 0, b"." => return 1, b".." => return 2,
        [b'.', ..] => { p[0] = 3; j = 1; }
        _ => {}
    }
    let mut s = &s[j..ls::version_stem(s)];
    while j < p.len() {
        let Some((&c, tail)) = s.split_first() else { p[j] = 5; break; };
        if c.is_ascii_digit() {
            while s.first() == Some(&b'0') { s = &s[1..]; }
            let n = s.iter().take_while(|b| b.is_ascii_digit()).count();
            p[j] = 5 + n.min(59) as u8;
            if n == 0 || n >= 59 { break; }
            j += 1;
            let m = n.min(p.len() - j);
            p[j..j + m].copy_from_slice(&s[..m]);
            j += m;
            s = &s[n..];
        } else {
            p[j] = if c == b'~' { 4 } else if c.is_ascii_alphabetic() { c } else { c.saturating_add(128) };
            if p[j] == 255 { break; }
            j += 1;
            s = tail;
        }
    }
    u64::from_be_bytes(p)
}

fn before_nul(s: &[u8]) -> &[u8] { &s[..rt::memchr(s, 0).unwrap_or(s.len())] }
impl Sort {
    // GNU random order hashes the collation transform, with a NUL after each segment.
    fn shuffle(&self, mut s: &[u8]) -> [u8; 16] {
        let l = loc::cur(1);
        if !l.utf8 { return checksum::md5_pair(&self.seed, s); }
        let mut key = Vec::with_capacity(s.len() + 1);
        while !s.is_empty() {
            let part = before_nul(s);
            loc::xfrm(part, l, &mut key);
            key.push(0);
            s = &s[(part.len() + 1).min(s.len())..];
        }
        checksum::md5_pair(&self.seed, &key)
    }
    pub(super) fn month_key(&self, s: &[u8]) -> u64 {
        let s = before_nul(&s[blanks(s, 0, self.utf8)..]);
        if self.utf8 && core::str::from_utf8(s).is_err() { die(2, &[b"Invalid multibyte input ", &quoted(s), b"."]); }
        month(s)
    }
    pub(super) fn tag(&self, line: &[u8], ascii: bool, buf: &mut Vec<u8>) -> u64 {
        let k = &self.keys[0];
        let (s, _) = k.text(line, self, buf);
        let f = k.flags;
        let x = if f & (NUMERIC | HUMAN) != 0 {
            Decimal::new(&s[blanks(s, 0, self.utf8)..], self.comma, f & HUMAN != 0).tag
        } else if f & GENERAL != 0 {
            let v = general(s);
            ((v >> 19) as u64) << 1 | (v & ((1 << 19) - 1) != 0) as u64
        }
        else if f & MONTH != 0 { self.month_key(s) }
        else if f & RANDOM != 0 { first8(&self.shuffle(s)) }
        else if f & VERSION != 0 { version_prefix(if self.utf8 { before_nul(s) } else { s }) }
        else if !self.iso { first8(s) }
        else if ascii { (loc::head(before_nul(s)) >> 64) as u64 }
        else {
            let mut key = vec![];
            loc::key(before_nul(s), loc::cur(1), &mut key);
            first8(&key)
        };
        if f & REVERSE != 0 { !x } else { x }
    }
    fn lexical(&self, a: &[u8], b: &[u8]) -> Ordering {
        if self.iso { lines::compare(a, b) } else { a.cmp(b) }
    }
    pub(super) fn may_go_backwards(&self) -> bool {
        let k = &self.keys[0];
        self.utf8 && (k.first != 0 || k.skip != 0) && k.last != usize::MAX && (k.last <= k.first || k.skip != 0 ||
            k.flags & BLANK != 0 && (k.take != 0 || self.tab.is_some()))
    }
    // A stream can mix ASCII and multibyte records, so it cannot switch collation encodings by batch.
    pub(super) fn cache_stream(&self) -> bool {
        let f = self.keys[0].flags;
        !self.may_go_backwards() && f & MONTH == 0 && (f & (NUMBERS | RANDOM | VERSION) != 0 ||
            !self.iso && (self.explicit || f & !REVERSE != 0))
    }
    /// Compare lines after a tie in their cached first key, or from scratch when tag is None.
    pub(super) fn compare(&self, a: &[u8], b: &[u8], tag: Option<u64>) -> Ordering {
        if !self.explicit && self.global & !REVERSE == 0 {
            let c = self.lexical(a, b);
            return if self.global & REVERSE == 0 { c } else { c.reverse() };
        }
        let f = self.keys[0].flags;
        let exact = tag.is_some_and(|t| f & MONTH != 0 || f & NUMBERS != 0 && t & 1 == (f & REVERSE != 0) as u64);
        let mut x = vec![];
        let mut y = vec![];
        for (i, k) in self.keys.iter().enumerate().skip(exact as usize) {
            let f = k.flags;
            let (a, backwards) = k.text(a, self, &mut x);
            if i == 0 && backwards { break; }
            let (b, _) = k.text(b, self, &mut y);
            let c = if f & (NUMERIC | HUMAN) != 0 {
                let n = |s| Decimal::new(&s[blanks(s, 0, self.utf8)..], self.comma, f & HUMAN != 0);
                n(a).cmp(&n(b))
            } else if f & GENERAL != 0 { general(a).cmp(&general(b)) }
            else if f & MONTH != 0 {
                let m = |s: &[u8]| self.month_key(s);
                m(a).cmp(&m(b))
            } else if f & RANDOM != 0 { self.shuffle(a).cmp(&self.shuffle(b)) }
            else if f & VERSION != 0 {
                if self.utf8 { ls::version(before_nul(a), before_nul(b)) } else { ls::version(a, b) }
            }
            else { self.lexical(a, b) };
            if !c.is_eq() { return if f & REVERSE != 0 { c.reverse() } else { c }; }
        }
        if self.stable { return Ordering::Equal; }
        let c = if self.fold { a.cmp(b) } else { self.lexical(a, b) };
        if self.global & REVERSE != 0 { c.reverse() } else { c }
    }
}
