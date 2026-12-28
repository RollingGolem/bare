// Searches one file at a time: reading, choosing lines, and writing them the way GNU grep does.
use crate::show::{Encoding, Rg};
use bare::{prelude::*, rt::{self, memchr, memrchr}, scan::{Scan, PAD}, sys};

#[derive(Clone, Copy, PartialEq)]
pub enum List { No, With, Without }
/// Files with a 0 byte or broken characters: say that they match, print them, or skip them.
#[derive(Clone, Copy, PartialEq)]
pub enum Bin { Report, Text, Skip }
pub struct Opts {
    pub invert: bool, pub count: bool, pub list: List, pub quiet: bool, pub only: bool, pub match_eol: bool, pub names: Option<bool>, pub nums: bool, pub bytes: bool, pub null: bool, pub tab: bool,
    pub before: Option<usize>, pub after: Option<usize>, pub max: usize, pub sep: Option<Vec<u8>>, pub color: Option<Colors>, pub bin: Bin, pub eol: u8, pub flush: bool, pub silent: bool,
    pub label: &'static [u8], pub utf8: bool, /** What only ripgrep has; then its output rather than grep's. */ pub rg: Option<Rg>, /** One match per file is enough. */ pub stop: bool, /** Device and inode of a file that output goes to. */ pub stdout: Option<(u64, u64)>,
}
/// Colours from $GREP_COLORS: matches in selected and context lines, names, line and byte numbers, separators.
pub struct Colors { ms: Vec<u8>, mc: Vec<u8>, name: Vec<u8>, line: Vec<u8>, byte: Vec<u8>, sep: Vec<u8>, erase: bool }
impl Colors {
    pub fn new() -> Colors {
        let v = |s: &[u8]| s.to_vec();
        let mut c = Colors { ms: v(b"01;31"), mc: v(b"01;31"), name: v(b"35"), line: v(b"32"), byte: v(b"32"), sep: v(b"36"), erase: true };
        for f in rt::getenv(b"GREP_COLORS").unwrap_or(b"").split(|&c| c == b':') {
            let (k, x) = match sys::find_byte(f, b'=') { Some(n) => (&f[..n], v(&f[n + 1..])), None => (f, vec![]) };
            match k { b"mt" => { c.ms = x.clone(); c.mc = x; } b"ms" => c.ms = x, b"mc" => c.mc = x, b"fn" => c.name = x, b"ln" => c.line = x, b"bn" => c.byte = x, b"se" => c.sep = x, b"ne" => c.erase = false, _ => {} }
        }
        c
    }
}
impl Colors { pub fn sep_len(&self, s: &[u8]) -> usize { let mut v = vec![]; paint(&mut v, self, &self.sep, s); v.len() } }
const FIRST: usize = 32 << 10;
const CHUNK: usize = 96 << 10;
const NONE: usize = usize::MAX;

/// What to read. `stdin` may be left at the last match. `split`: stop at a big file's start, and say how big it is.
/// `part`: only the lines that start in this range; their numbers are left out of `out` and listed in `marks`.
pub struct Source { pub fd: i32, pub stdin: bool, pub regular: bool, pub split: bool, pub part: Option<(usize, usize)>, pub bin: Bin, /** Past the file's start, look for 0 bytes in matching lines only. */ pub lazy: bool }
/// From this size on a file is worth several threads.
const BIG: usize = 4 << 20;
/// What came out of it.
#[derive(Default)]
pub struct Found { /** Selected. */ pub lines: usize, /** If there was a 0 byte, how many lines were selected before it. */ pub nul: Option<usize>, /** Lines with broken characters were left out. */ pub broken: bool, pub error: i32, /** All lines of a part, if they are numbered. */ pub total: usize, pub big: usize, /** Where the 0 byte is. */ pub zero: Option<usize>, pub hits: usize, pub read: usize, /** Its 0 byte ended the search. */ pub skip: bool }
/// One searcher per thread; its buffers live on from file to file.
pub struct Searcher {
    pub scan: Scan, buf: Vec<u8>, /** Finished text. */ pub out: Vec<u8>, /** Where out starts its first group of lines, if groups are separated. */ pub group: Option<usize>, /** Messages for stderr and where in out they belong. */ pub notes: Vec<(usize, Vec<u8>)>,
    /** Places in out that need a line number, and the number within the part. */ pub marks: Vec<(usize, usize)>, pub part: bool,
    // The current file. Places are counted from its start; buf[0] is at `base`.
    base: usize, counted: usize, pub line: usize, pub last: usize, pub pending: usize, pub left: usize, pub found: usize, pub quiet: bool, broken: bool, wide: usize,
    /** Something was written about it, from here in out. */ pub began: bool, pub from: usize, /** The place of a line end that isn't in the file. */ pub tail: Option<usize>, /** Matches, if they are counted. */ pub hits: usize, /** A matching line had a 0 byte. */ pub cut: bool, zero: usize, /** What was written before out was emptied. */ pub printed: usize, /** Lines beyond those found that --stats counts. */ pub more: usize, /** What file() was given to empty out, for lines whose output is long. */ spill: Option<*mut dyn FnMut(&mut Searcher, bool)>,
}
impl Clone for Searcher { fn clone(&self) -> Self { Searcher::new(self.scan.clone()) } }
impl Searcher {
    pub fn new(scan: Scan) -> Searcher { Searcher { scan, buf: vec![], out: vec![], group: None, notes: vec![], marks: vec![], part: false, base: 0, counted: 0, line: 0, last: NONE, pending: 0, left: 0, found: 0, quiet: false, broken: false, wide: 0, began: false, from: 0, tail: None, hits: 0, cut: false, zero: 0, printed: 0, more: 0, spill: None } }

    /// Reads fd to its end or until the answer is known. `flush` empties `out` when it grows or before waiting for input.
    pub fn file(&mut self, o: &Opts, name: &[u8], src: &Source, flush: &mut dyn FnMut(&mut Searcher, bool)) -> Found {
        // Only used until this returns, or reset by the next call.
        self.spill = Some(unsafe { core::mem::transmute::<*mut dyn FnMut(&mut Searcher, bool), *mut dyn FnMut(&mut Searcher, bool)>(flush as *mut _) });
        let mut buf = core::mem::take(&mut self.buf);
        (self.base, self.counted, self.line, self.last, self.pending, self.left, self.found, self.broken, self.wide) = (0, 0, 0, NONE, 0, o.max, 0, false, 0);
        let Source { fd, stdin, regular, split, part, bin, lazy } = *src;
        self.part = part.is_some();
        (self.began, self.from, self.tail, self.hits, self.cut, self.printed, self.more) = (false, self.out.len(), None, 0, false, 0, 0);
        let chunk = if o.rg.is_some() { 64 << 10 } else { CHUNK };
        // A part begins after the first line end from the byte before it on, and ends after the first from its last byte on.
        let (mut skip, stop_at) = part.map_or((false, NONE), |p| (p.0 > 0, p.1));
        if let Some(p) = part { self.base = p.0.saturating_sub(1); self.counted = self.base; }
        let read = |b: &mut Vec<u8>, base: usize, at: usize, n: usize| if part.is_some() { let n = if base + at < stop_at { n.min(stop_at - base - at) } else { n.min(4 << 10) }; unsafe { rt::call(17, fd as usize, b.as_mut_ptr() as usize + at, n, base + at, 0, 0) } } else { read(fd, b, at, n) }; // pread64
        self.quiet = o.stop || o.count || o.quiet;
        let mut stop = if o.stop { Some(0) } else { None };
        let start = if stdin && o.max < NONE { unsafe { sys::lseek(fd, 0, 1) } } else { -1 };
        if o.tab && (o.nums || o.bytes) {
            let size = sys::do_fstat(fd).filter(|_| regular).map_or(i64::MAX, |s| s.size);
            self.wide = size.saturating_add(o.nums as i64).max(1).ilog10() as usize + 1;
        }
        let (mut from, mut end, mut first, mut binary) = (0, 0, part.is_none(), false);
        let mut r = Found::default();
        // What a read past the end of the last chunk returned.
        let mut ahead: Option<isize> = None;
        if let Some(g) = &o.rg {
            if g.pass && !o.stop && !o.count && !o.quiet { self.last = 0; self.pending = NONE; }
            // Matches across lines and other encodings need all of the text.
            if g.multi || matches!(g.encoding, Encoding::Utf16(_)) { r = self.held(o, name, src, vec![], stop); self.buf = buf; return r; }
        }
        while self.left > 0 || self.pending > 0 {
            let want = if first && end < FIRST { FIRST - end } else if first { chunk - end } else { chunk };
            if buf.capacity() < end + want + PAD { buf.reserve_exact((end + want + PAD).max(if first { 0 } else { buf.capacity() * 2 }) - buf.len()); }
            if !self.out.is_empty() { flush(self, o.flush || !regular && !ready(fd)); }
            let n = ahead.take().unwrap_or_else(|| read(&mut buf, self.base, end, want));
            if n < 0 { r.error = -n as i32; break; }
            let mut n = n as usize;
            // Bytes up to end + PAD may be uninitialised, but they are readable, and nothing depends on them.
            let text = unsafe { core::slice::from_raw_parts_mut(buf.as_mut_ptr(), end + n + 1) };
            if o.rg.is_some() && n > 1 && end == 0 && self.base == 0 && self.wants(o, text) { let t = text[..n].to_vec(); r = self.held(o, name, src, t, stop); self.buf = buf; return r; }
            if n > 0 && !binary && bin != Bin::Text && o.eol != 0 && !(lazy && self.base + end >= 64 << 10) && memchr(&text[end..end + n], 0).is_some() {
                r.nul = Some(self.found);
                r.zero = memchr(&text[end..end + n], 0).map(|k| self.base + end + k);
                if bin == Bin::Skip { break; }
                binary = true;
                if o.rg.is_some() { self.pending = 0; }
                if !o.count { self.quiet = true; stop = Some(self.found); }
            }
            // In a binary file, 0 bytes end lines too.
            if binary && !lazy { for c in &mut text[end..end + n] { if *c == 0 { *c = b'\n'; } } }
            let old = end;
            end += n;
            if first && n == want && end < chunk { continue; }
            if first && split && end == chunk && !binary { let size = sys::do_fstat(fd).map_or(0, |s| s.size as usize); if size >= BIG { r.big = size; self.buf = buf; return r; } }
            if core::mem::replace(&mut first, false) && o.rg.as_ref().map_or(false, |g| g.encoding == Encoding::Auto) && end > 2 && text.starts_with(b"\xef\xbb\xbf") { text.copy_within(3..end, 0); end -= 3; if end == 0 { break; } }
            if skip {
                let Some(k) = memchr(&text[..end], o.eol) else { if n == 0 || self.base + end >= stop_at { break; } continue };
                if self.base + k + 1 >= stop_at { break; }
                skip = false;
                from = k + 1;
                self.counted = self.base + from;
            }
            // The last line of a part may reach past its end.
            let last = n > 0 && self.base + end >= stop_at;
            if last {
                let low = (stop_at - 1 - self.base).max(from);
                match memchr(&text[low..end], o.eol) { Some(k) => end = low + k + 1, None => continue }
                n = 1;
            }
            let stops = if n == 0 {
                if from == end { break; }
                text[end] = o.eol;
                self.tail = Some(self.base + end);
                end + 1
            } else if last { end } else if let Some(k) = memrchr(&text[old..end], o.eol) { old + k + 1 } else { continue };
            self.lines(o, name, &text[..stops], from, stop);
            if n == 0 || last || stop.map_or(false, |n| self.found > n) || self.cut { if self.part && o.nums { self.count_to(o, &text[..stops], stops); } break; }
            // Most files end here, and then their lines needn't be counted.
            if regular && !self.part && n < want {
                if buf.capacity() < end + chunk + PAD { buf.reserve(end + chunk + PAD - buf.len()); }
                let m = read(&mut buf, self.base, end, chunk);
                if m == 0 && stops == end { break; }
                ahead = Some(m);
            }
            let more = ahead.map_or(0, |m| m.max(0) as usize);
            let text = unsafe { core::slice::from_raw_parts_mut(buf.as_mut_ptr(), end + more) };
            // Keep what's left over, and lines that may turn out to be context.
            let mut keep = stops;
            for _ in 0..o.before.unwrap_or(0) { if keep == 0 || self.last != NONE && self.base + keep <= self.last { break; } keep = memrchr(&text[..keep - 1], o.eol).map_or(0, |k| k + 1); }
            if o.nums && self.counted < self.base + keep { self.count_to(o, text, keep); }
            text.copy_within(keep.., 0);
            self.base += keep;
            from = stops - keep;
            end -= keep;
        }
        // What wasn't used is left for the next program.
        if start >= 0 && self.left == 0 && self.last != NONE { unsafe { sys::lseek(fd, start + self.last as i64, 0) }; }
        self.buf = buf;
        r.lines = self.found;
        r.broken = self.broken;
        r.total = self.line;
        r.read = self.base + end;
        r.hits = self.hits;
        if self.cut { r.nul = Some(self.found - 1); r.zero = Some(self.zero); }
        r
    }
    /// Whether a file's start says that it's UTF-16.
    fn wants(&self, o: &Opts, t: &[u8]) -> bool { !self.part && o.rg.as_ref().map_or(false, |g| g.encoding == Encoding::Auto) && (t.starts_with(b"\xff\xfe") || t.starts_with(b"\xfe\xff")) }
    /// Searches a text that has to be in memory as a whole, of which t has been read already.
    fn held(&mut self, o: &Opts, name: &[u8], src: &Source, mut t: Vec<u8>, mut stop: Option<usize>) -> Found {
        let g = o.rg.as_ref().unwrap();
        let mut r = Found::default();
        if let Err(e) = sys::read_all(src.fd, &mut t) { r.error = e; }
        r.read = t.len();
        let big = match &g.encoding { Encoding::Utf16(b) => Some(if t.starts_with(b"\xff\xfe") { false } else { *b || t.starts_with(b"\xfe\xff") }), _ if self.wants(o, &t) => Some(t[0] == 0xfe), _ => None };
        if let Some(big) = big {
            let u = t.chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).skip_while(|c| *c == 0xfeff);
            t = char::decode_utf16(u).map(|c| c.unwrap_or('\u{fffd}')).collect::<String>().into_bytes();
            r.read = t.len();
        } else if g.encoding == Encoding::Auto && t.starts_with(b"\xef\xbb\xbf") { t.drain(..3); }
        let mut binary = false;
        if src.bin != Bin::Text { if let Some(z) = memchr(&t[..t.len().min(64 << 10)], 0) { (r.zero, r.nul) = (Some(z), Some(0)); if src.bin == Bin::Skip { return r; } binary = true; } }
        if g.multi { self.whole(o, name, &t, binary, &mut r); } else if !t.is_empty() {
            if binary && !src.lazy { for c in &mut t { if *c == 0 { *c = b'\n'; } } if !o.count { self.quiet = true; stop = Some(0); } }
            if t.last() != Some(&o.eol) { self.tail = Some(t.len()); t.push(o.eol); }
            t.reserve(PAD);
            self.lines(o, name, &t, 0, stop);
        }
        if self.cut { r.nul = Some(self.found - 1); }
        (r.lines, r.hits, r.total) = (self.found, self.hits, self.line);
        r
    }
    /// Empties out if it has grown much.
    pub fn spill(&mut self) { if self.out.len() > 4 << 20 { if let Some(f) = self.spill { unsafe { (*f)(self, false) } } } }
    /// Counts lines up to t[i..].
    pub fn count_to(&mut self, o: &Opts, t: &[u8], i: usize) { let from = self.counted - self.base; self.line += rt::count(&t[from..i], o.eol); self.counted = self.base + i; }
    /// Goes through the whole lines t[from..].
    fn lines(&mut self, o: &Opts, name: &[u8], t: &[u8], from: usize, stop: Option<usize>) {
        let mut i = from;
        while i < t.len() && self.left > 0 {
            let hit = self.scan.find(t, i);
            let (a, b) = hit.unwrap_or((t.len(), t.len()));
            if !o.invert {
                if hit.is_none() { break; }
                self.found += 1;
                self.left -= 1;
                if let Some(g) = &o.rg {
                    // The rest of a binary file isn't shown.
                    if !self.quiet && memchr(&t[a..b], 0).is_some() && o.bin != Bin::Text { self.cut = true; self.zero = self.base + a + memchr(&t[a..b], 0).unwrap(); self.left = 0; self.pending = 0; return; }
                    // Lines that match have to follow each other.
                    if g.halt && self.found > 1 && self.last != self.base + a { self.found -= 1; self.left = 0; break; }
                    if g.halt && self.quiet { self.last = self.base + b + 1; }
                    if g.tallies() { self.hits += self.tally(&t[a..b], self.tail == Some(self.base + b)); }
                }
                if !self.quiet { self.group(o, name, t, a, b); }
                i = b + 1;
            } else {
                // The lines in between are the ones to print.
                if self.quiet || !(o.only || o.names == Some(true) || o.nums || o.bytes || o.tab || o.before.is_some() || o.after.is_some() || o.color.is_some() || self.left < NONE / 2 || o.bin != Bin::Text && !valid(&t[i..a], o.utf8)) {
                    let n = if a > i { rt::count(&t[i..a], o.eol).min(self.left) } else { 0 };
                    if !self.quiet { self.out.extend_from_slice(&t[i..a]); }
                    self.found += n;
                    self.left -= n;
                } else {
                    while i < a && self.left > 0 {
                        let e = i + memchr(&t[i..], o.eol).unwrap();
                        self.found += 1;
                        self.left -= 1;
                        self.group(o, name, t, i, e);
                        i = e + 1;
                    }
                }
                i = b + 1;
            }
            if stop.map_or(false, |n| self.found > n) { return; }
        }
        self.after(o, name, t, t.len());
    }
    /// Context lines still owed to the match before, up to t[end..].
    pub fn after(&mut self, o: &Opts, name: &[u8], t: &[u8], end: usize) {
        while self.pending > 0 && self.last - self.base < end {
            let a = self.last - self.base;
            let b = a + memchr(&t[a..], o.eol).unwrap_or(t.len() - a);
            self.pending -= 1;
            // After the last match allowed, others count as such all the same.
            let hit = self.left == 0 && o.rg.as_ref().map_or(false, |g| !g.pass) && self.scan.find(&t[..=b], a).is_some() != o.invert;
            if hit && o.rg.as_ref().map_or(false, |g| g.tallies()) { self.more += 1; self.hits += self.tally(&t[a..b], false); }
            self.print(o, name, t, a, b, if hit { b':' } else { b'-' });
        }
    }
    /// A selected line and the context before it.
    #[inline]
    fn group(&mut self, o: &Opts, name: &[u8], t: &[u8], a: usize, b: usize) {
        if o.before.is_some() || o.after.is_some() || self.pending > 0 {
            self.around(o, name, t, a);
            self.pending = if o.rg.as_ref().map_or(false, |g| g.pass) { NONE } else { o.after.unwrap_or(0) };
        }
        self.print(o, name, t, a, b, b':');
    }
    /// What comes before a selected line: the rest of the last one's context, a separator and its own context.
    pub fn around(&mut self, o: &Opts, name: &[u8], t: &[u8], a: usize) {
        if o.before.is_some() || o.after.is_some() || self.pending > 0 {
            self.after(o, name, t, a);
            let low = if self.last == NONE || self.last < self.base { 0 } else { self.last - self.base };
            let mut c = a;
            for _ in 0..o.before.unwrap_or(0) { if c <= low { break; } c = memrchr(&t[..c - 1], o.eol).map_or(0, |k| k + 1); }
            // ripgrep's headings and JSON separate files enough.
            if self.last != self.base + c && (o.before.is_some() || o.after.is_some()) && !o.rg.as_ref().map_or(false, |g| g.json || g.heading && self.last == NONE) {
                if let Some(s) = &o.sep {
                    if self.group.is_none() { self.group = Some(self.out.len()); }
                    if let Some(k) = &o.color { paint(&mut self.out, k, &k.sep, s); } else { self.out.extend_from_slice(s); }
                    self.out.push(b'\n');
                }
            }
            while c < a { let e = c + memchr(&t[c..], o.eol).unwrap_or(t.len() - c); self.print(o, name, t, c, e, b'-'); c = e + 1; }
        }
    }
    #[inline]
    fn print(&mut self, o: &Opts, name: &[u8], t: &[u8], a: usize, b: usize, sep: u8) {
        self.last = self.base + b + 1;
        if let Some(g) = &o.rg {
            let n = if o.nums { self.count_to_line(o, t, a); self.line + 1 } else { 1 };
            let mut hits = vec![];
            if sep == b':' && !o.invert && g.fine(o) { let re = &mut self.scan.re; crate::show::matches(&t[a..b], &mut |i| re.find(&t[a..b], i), &mut |x, y| hits.push((x, y))); if self.tail == Some(self.base + b) { hits.retain(|h| h.0 < b - a); } }
            self.show(o, name, &t[a..(b + 1).min(t.len())], self.base + a, n, hits, sep == b':');
            return;
        }
        let whole = b + 1 - a;
        if !o.only {
            if o.bin != Bin::Text && !valid(&t[a..b], o.utf8) { self.broken = true; return; }
            self.head(o, name, t, a, a, sep, b > a);
            if o.color.is_none() { self.out.extend_from_slice(&t[a..a + whole]); return; }
        }
        let matching = (sep == b':') != o.invert;
        let mut at = a;
        if matching {
            let mut i = 0;
            while i <= b - a {
                let Some((x, y)) = self.scan.span(&t[a..b], i) else { break; };
                let y = y + o.match_eol as usize;
                if y == x { i = x + 1; continue; }
                let m = &t[a + x..a + y];
                if o.only {
                    if o.bin != Bin::Text && !valid(m, o.utf8) { self.broken = true; } else {
                        self.head(o, name, t, a, a + x, sep, true);
                        if let Some(c) = &o.color { paint(&mut self.out, c, if sep == b':' { &c.ms } else { &c.mc }, m); } else { self.out.extend_from_slice(m); }
                        self.out.push(o.eol);
                    }
                } else if let Some(c) = &o.color {
                    self.out.extend_from_slice(&t[at..a + x]);
                    paint(&mut self.out, c, if sep == b':' { &c.ms } else { &c.mc }, m);
                }
                at = a + y;
                i = y;
            }
        }
        if !o.only { self.out.extend_from_slice(&t[at..b + 1]); }
    }
    /// Name, line number and byte offset. `a` starts the line, `at` what is printed of it.
    #[inline]
    fn head(&mut self, o: &Opts, name: &[u8], t: &[u8], a: usize, at: usize, sep: u8, text: bool) {
        let any = o.names == Some(true) || o.nums || o.bytes;
        if !any { return; }
        if o.nums { self.count_to_line(o, t, a); }
        let out = &mut self.out;
        let sign = |out: &mut Vec<u8>| if let Some(c) = &o.color { paint(out, c, &c.sep, &[sep]) } else { out.push(sep) };
        if o.names == Some(true) { put_name(out, o, name); if o.null { out.push(0); } else { sign(out); } }
        for (on, n, c) in [(o.nums, self.line + 1, 0), (o.bytes, self.base + at, 1)] {
            if !on { continue; }
            if self.part && c == 0 { self.marks.push((out.len(), n)); sign(out); continue; }
            let mut d = [b' '; 24];
            let mut k = 24;
            let mut n = n;
            loop { k -= 1; d[k] = b'0' + (n % 10) as u8; n /= 10; if n == 0 { break; } }
            k = k.min(24 - self.wide.min(24));
            if let Some(p) = &o.color { paint(out, p, if c == 0 { &p.line } else { &p.byte }, &d[k..]); } else { out.extend_from_slice(&d[k..]); }
            sign(out);
        }
        if o.tab && text { out.push(b'\t'); }
    }
    #[inline]
    fn count_to_line(&mut self, o: &Opts, t: &[u8], a: usize) { if self.base + a > self.counted { self.count_to(o, t, a); } }
}
fn paint(out: &mut Vec<u8>, c: &Colors, color: &[u8], s: &[u8]) {
    if color.is_empty() { out.extend_from_slice(s); return; }
    let end: &[u8] = if c.erase { b"m\x1b[K" } else { b"m" };
    for p in [b"\x1b[", color, end, s, b"\x1b[", end] { out.extend_from_slice(p); }
}
pub fn put_name(out: &mut Vec<u8>, o: &Opts, name: &[u8]) { if let Some(c) = &o.color { paint(out, c, &c.name, name) } else { out.extend_from_slice(name) } }
/// The separator after a name whose count follows.
pub fn put_sep(out: &mut Vec<u8>, o: &Opts) { if o.null { out.push(0); } else if let Some(c) = &o.color { paint(out, c, &c.sep, b":") } else { out.push(b':') } }
fn read(fd: i32, b: &mut Vec<u8>, at: usize, n: usize) -> isize { loop { let r = unsafe { rt::call(0, fd as usize, b.as_mut_ptr() as usize + at, n, 0, 0, 0) }; if r != -4 { return r; } } }
/// Without UTF-8 every byte is a character.
fn valid(s: &[u8], utf8: bool) -> bool { !utf8 || s.is_ascii() || core::str::from_utf8(s).is_ok() }
/// Appends a number.
pub fn put_number(out: &mut Vec<u8>, mut n: usize) { let mut d = [0u8; 20]; let mut k = 20; loop { k -= 1; d[k] = b'0' + (n % 10) as u8; n /= 10; if n == 0 { break; } } out.extend_from_slice(&d[k..]); }
/// Whether reading won't wait.
fn ready(fd: i32) -> bool { let mut p = sys::Pollfd { fd, events: 1, revents: 0 }; unsafe { sys::poll(&mut p, 1, 0) > 0 } }
