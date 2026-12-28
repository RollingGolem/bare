// ripgrep's output: lines, with headings, columns, replacements and colours, and JSON.
#![forbid(unsafe_code)]
use crate::search::{put_number, Flush, Found, Opts, Searcher};
use bare::{prelude::*, regex::Caps, rt::{self, memchr, memrchr}, sys};

/// What ripgrep has beyond grep's options.
pub struct Rg {
    pub heading: bool, pub column: bool, /** A line for each match. */ pub each: bool, pub replace: Option<Vec<u8>>, /** Count matches, not lines. */ pub matches: bool, pub zero: bool, pub limit: usize, pub preview: bool, pub trim: bool, pub pass: bool, pub json: bool, pub stats: bool,
    pub multi: bool, pub halt: bool, pub files: bool, /** Between fields of matching and other lines. */ pub sep: Vec<u8>, pub dash: Vec<u8>, pub slash: Option<u8>, pub paint: Option<Paint>, pub link: Option<Link>, pub encoding: Encoding, pub pre: Option<Vec<u8>>, pub pre_globs: crate::ignore::Globs, pub zip: bool,
    /** All files are searched as if named, 0 bytes or not. */ pub binary: bool, pub depth: usize, pub one_fs: bool, pub max_size: usize, /** -1 for the reverse order of names, else 1. */ pub order: i8,
}
#[derive(Clone, PartialEq)]
pub enum Encoding { Auto, Raw, Utf16(bool), /** by iconv */ Other(&'static str) }
/// Escape sequences for path, line, column, match and the rest of matching lines.
pub struct Paint(pub [Vec<u8>; 5]);
pub struct Link { pub format: Vec<u8>, pub host: Vec<u8>, pub cwd: Vec<u8> }
const PATH: usize = 0;
const LINE: usize = 1;
const COLUMN: usize = 2;
const MATCH: usize = 3;
const REST: usize = 4;
impl Rg {
    /// Whether lines have to be taken apart.
    pub fn fine(&self, o: &Opts) -> bool { self.column || self.each || self.replace.is_some() || self.json || o.only || self.stats || self.paint.as_ref().map_or(false, |p| !p.0[MATCH].is_empty() || !p.0[REST].is_empty()) }
    pub fn tallies(&self) -> bool { self.matches || self.stats || self.json }
    fn paint(&self, out: &mut Vec<u8>, k: usize, s: &[u8]) { let Some(p) = &self.paint else { return out.extend_from_slice(s) }; out.extend_from_slice(b"\x1b[0m"); out.extend_from_slice(&p.0[k]); out.extend_from_slice(s); out.extend_from_slice(b"\x1b[0m"); }
    pub fn path(&self, out: &mut Vec<u8>, name: &[u8]) {
        let n: Vec<u8>;
        let name = if let Some(c) = self.slash { n = name.iter().map(|x| if *x == b'/' { c } else { *x }).collect(); &n } else { name };
        self.paint(out, PATH, name)
    }
    pub fn linked(&self, out: &mut Vec<u8>, name: &[u8]) { let l = self.link(out, name, 1, 1); self.path(out, name); if l { out.extend_from_slice(b"\x1b]8;;\x1b\\"); } }
    fn link(&self, out: &mut Vec<u8>, name: &[u8], line: usize, column: usize) -> bool {
        let Some(l) = &self.link else { return false };
        let p = if name.first() == Some(&b'/') { name.to_vec() } else { [&l.cwd, name.strip_prefix(b"./").unwrap_or(name)].concat() };
        out.extend_from_slice(b"\x1b]8;;");
        let mut f = &l.format[..];
        while let Some(k) = memchr(f, b'{') {
            out.extend_from_slice(&f[..k]);
            let e = memchr(&f[k..], b'}').map_or(f.len(), |n| k + n + 1);
            match &f[k..e] {
                b"{path}" => for &c in &p { if c.is_ascii_alphanumeric() || b"/-._~:".contains(&c) || c > 127 { out.push(c); } else { out.extend(format!("%{:02X}", c).bytes()); } },
                b"{host}" => out.extend_from_slice(&l.host), b"{line}" => put_number(out, line), b"{column}" => put_number(out, column), _ => {}
            }
            f = &f[e..];
        }
        out.extend_from_slice(f);
        out.extend_from_slice(b"\x1b\\");
        true
    }
}
/// The matches in s. One without a length isn't counted right after another.
pub fn matches(s: &[u8], find: &mut dyn FnMut(usize) -> Option<(usize, usize)>, f: &mut dyn FnMut(usize, usize)) {
    let (mut i, mut last) = (0, usize::MAX);
    while let Some((a, b)) = find(i) {
        if b > a || a != last { f(a, b); last = b; }
        i = b;
        if b == a { i += 1; while i < s.len() && s[i] & 0xC0 == 0x80 { i += 1; } }
        if i > s.len() { break; }
    }
}
/// $1, ${1}, $name and ${name}; $$ is a dollar.
fn expand(t: &[u8], s: &[u8], c: &Caps, names: &[(Vec<u8>, u32)], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < t.len() {
        if t[i] != b'$' { out.push(t[i]); i += 1; continue; }
        if t.get(i + 1) == Some(&b'$') { out.push(b'$'); i += 2; continue; }
        let brace = t.get(i + 1) == Some(&b'{');
        let a = i + 1 + brace as usize;
        let n = t[a..].iter().take_while(|c| if brace { **c != b'}' } else { c.is_ascii_alphanumeric() || **c == b'_' }).count();
        if n == 0 || brace && a + n >= t.len() { out.push(b'$'); i += 1; continue; }
        let name = &t[a..a + n];
        let g = core::str::from_utf8(name).ok().and_then(|n| n.parse::<usize>().ok()).or_else(|| names.iter().find(|x| x.0 == name).map(|x| x.1 as usize));
        if let Some(Some((x, y))) = g.and_then(|g| c.get(g)) { out.extend_from_slice(&s[*x..*y]); }
        i = a + n + brace as usize;
    }
}
fn string(out: &mut Vec<u8>, s: &[u8]) {
    out.push(b'"');
    for &c in s { match c { b'"' | b'\\' => out.extend([b'\\', c]), b'\n' => out.extend(b"\\n"), b'\r' => out.extend(b"\\r"), b'\t' => out.extend(b"\\t"), 8 => out.extend(b"\\b"), 12 => out.extend(b"\\f"), 0..=31 => out.extend(format!("\\u{:04x}", c).bytes()), _ => out.push(c) } }
    out.push(b'"');
}
/// Text that isn't UTF-8 goes in base 64.
fn data(out: &mut Vec<u8>, s: &[u8]) {
    if core::str::from_utf8(s).is_ok() { out.extend_from_slice(b"{\"text\":"); string(out, s); } else {
        out.extend_from_slice(b"{\"bytes\":\"");
        for c in s.chunks(3) {
            let n = c.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - c.len()));
            for k in 0..4 { out.push(if k > c.len() { b'=' } else { b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[(n >> (18 - 6 * k) & 63) as usize] }); }
        }
        out.push(b'"');
    }
    out.push(b'}');
}
/// What --stats and JSON tell, summed up.
#[derive(Default, Clone, Copy)]
pub struct Stats { pub nanos: u64, pub searches: usize, pub with: usize, pub read: usize, pub printed: usize, pub lines: usize, pub matches: usize }
pub fn elapsed(n: u64) -> (u64, u64, String) { (n / 1_000_000_000, n % 1_000_000_000, format!("{}.{:06}", n / 1_000_000_000, (n % 1_000_000_000 + 500) / 1000)) }
impl Searcher {
    /// How often a line matches. Where a text ends without a line end, there is no match after it.
    pub fn tally(&mut self, s: &[u8], open: bool) -> usize { let mut n = 0; let re = &mut self.scan.re; matches(s, &mut |i| re.find(s, i), &mut |a, _| n += !(open && a == s.len()) as usize); n.max(1) }
    /// Before the first output about a file.
    fn begin(&mut self, o: &Opts, r: &Rg, name: &[u8]) {
        if core::mem::replace(&mut self.began, true) { return; }
        self.from = self.out.len();
        if r.json { self.out.extend_from_slice(b"{\"type\":\"begin\",\"data\":{\"path\":"); data(&mut self.out, name); self.out.extend_from_slice(b"}}\n"); }
        else if r.heading {
            if self.group.is_none() { self.group = Some(self.out.len()); }
            self.out.push(b'\n');
            self.from = self.out.len();
            if o.names == Some(true) { r.linked(&mut self.out, name); self.out.push(if o.null { 0 } else { b'\n' }); }
        }
    }
    /// Lines that belong together: a match, which may span several, or one line of context. `hits` are the matches in it.
    pub fn show(&mut self, flush: &mut Flush<'_>, o: &Opts, name: &[u8], s: &[u8], at: usize, line: usize, mut hits: Vec<(usize, usize)>, matched: bool) {
        let r = o.rg.as_ref().unwrap();
        self.begin(o, r, name);
        let fine = matched && r.fine(o) && !hits.is_empty();
        if r.json { return self.json(o, name, s, at, line, &hits, matched); }
        let mut new;
        let mut s = s;
        if let (Some(t), true) = (&r.replace, matched && !hits.is_empty()) {
            new = vec![];
            let mut i = 0;
            for h in &mut hits {
                new.extend_from_slice(&s[i..h.0]);
                let k = new.len();
                // Patterns that span lines see the text around them only in part.
                let body = if r.multi || s.last() != Some(&o.eol) { s } else { &s[..s.len() - 1] };
                if let Some(c) = self.scan.re.exec_at(body, h.0) { expand(t, body, &c, &self.scan.re.names, &mut new); }
                i = h.1;
                *h = (k, new.len());
            }
            new.extend_from_slice(&s[i..]);
            s = &new;
        }
        let first = hits.first().map_or(0, |h| h.0);
        if o.only && fine {
            let (mut n0, mut at0) = (line, 0);
            for &(a, b) in &hits {
                self.spill(flush);
                n0 += rt::count(&s[at0..a], o.eol);
                at0 = a;
                let mut n = n0;
                let mut i = a;
                loop {
                    let e = memchr(&s[i..b], o.eol).map_or(b, |k| i + k);
                    if e > i || a == b { self.prelude(o, r, name, n, at + a, Some(a + 1), true); self.text(o, r, &s[i..e], &[(0, e - i)], true, true); }
                    if e >= b { break; }
                    i = e + 1;
                    n += 1;
                    if i == b { break; }
                }
            }
            return;
        }
        let each: &[(usize, usize)] = if r.each && fine { &hits } else { &[] };
        let mut turn = 0;
        loop {
            self.spill(flush);
            let column = if fine { Some(each.get(turn).map_or(first, |h| h.0) + 1) } else { None };
            let (mut i, mut n) = (0, line);
            if let Some(h) = each.get(turn) { while let Some(k) = memchr(&s[i..], o.eol).filter(|k| i + k < h.0) { i += k + 1; n += 1; } }
            while i < s.len() || i == 0 && s.is_empty() {
                let e = memchr(&s[i..], o.eol).map_or(s.len(), |k| i + k);
                self.prelude(o, r, name, n, at + each.get(turn).map_or(i, |h| h.0), column.map(|c| if each.is_empty() { c } else { c - i }), matched);
                self.spill(flush);
                let part: Vec<(usize, usize)>;
                let mine: &[(usize, usize)] = if fine && i == 0 && e + 1 >= s.len() { &hits } else if fine { part = hits.iter().filter(|h| h.0 < e + 1 && h.1 >= i && (h.1 > i || h.0 == h.1)).map(|h| (h.0.max(i) - i, h.1.min(e) - i)).collect(); &part } else { &[] };
                self.text(o, r, &s[i..e], mine, matched, fine);
                i = e + 1;
                n += 1;
                // With a line for each match, only its first.
                if !each.is_empty() { break; }
            }
            turn += 1;
            if turn >= each.len() { break; }
        }
    }
    #[inline]
    fn prelude(&mut self, o: &Opts, r: &Rg, name: &[u8], line: usize, at: usize, column: Option<usize>, matched: bool) {
        let out = &mut self.out;
        let sep = if matched { &r.sep } else { &r.dash };
        let path = o.names == Some(true) && !r.heading;
        let whole = r.link.as_ref().map_or(false, |l| sys::find(&l.format, b"{line}").is_some());
        let linked = (path || whole && r.heading && o.nums) && r.link(out, name, if o.nums { line } else { 1 }, column.unwrap_or(1));
        let mut open = linked;
        let mut any = false;
        let close = |out: &mut Vec<u8>, open: &mut bool| if core::mem::take(open) { out.extend_from_slice(b"\x1b]8;;\x1b\\"); };
        if path { r.path(out, name); if !whole { close(out, &mut open); } any = true; }
        let mut null = path && o.null;
        let (part, marks) = (self.part, &mut self.marks);
        let mut field = |out: &mut Vec<u8>, k: usize, n: usize| { if any { if core::mem::take(&mut null) { out.push(0); } else { out.extend_from_slice(sep); } } any = true; if part && k == LINE { marks.push((out.len(), n)); } else if r.paint.is_some() { let mut d = vec![]; put_number(&mut d, n); r.paint(out, k, &d); } else { put_number(out, n); } };
        if o.nums { field(out, LINE, line); }
        if r.column { if let Some(c) = column { field(out, COLUMN, c); } }
        if o.bytes { field(out, COLUMN, at); }
        close(out, &mut open);
        if any { if null { out.push(0); } else { out.extend_from_slice(sep); } }
    }
    /// One line without its end.
    fn text(&mut self, o: &Opts, r: &Rg, mut s: &[u8], hits: &[(usize, usize)], matched: bool, fine: bool) {
        let mut cut = 0;
        if r.trim { cut = s.iter().take_while(|c| matches!(c, 9..=13 | b' ')).count(); s = &s[cut..]; }
        let mut tail = None;
        if s.len() + !(o.only && fine) as usize > r.limit {
            let rest = |hits: &[(usize, usize)], from: usize| hits.iter().filter(|h| h.0 >= from).count();
            if !r.preview {
                let t = if !matched { "[Omitted long context line]".to_string() } else if fine && !o.only { format!("[Omitted long line with {} matches]", hits.len()) } else { "[Omitted long matching line]".to_string() };
                self.out.extend(t.bytes());
                self.out.push(o.eol);
                return;
            }
            let (mut e, mut n) = (0, 0);
            while e < s.len() && n < r.limit { e += 1; while e < s.len() && s[e] & 0xC0 == 0x80 { e += 1; } n += 1; }
            s = &s[..e];
            tail = Some(if fine { let n = rest(hits, e + cut); format!(" [... {} more match{}]", n, if n == 1 { "" } else { "es" }) } else { " [... omitted end of long line]".to_string() });
        }
        let painted = r.paint.as_ref().filter(|p| fine && (!p.0[MATCH].is_empty() || !p.0[REST].is_empty()));
        if let Some(p) = painted {
            let rest = !p.0[REST].is_empty();
            let plain = |out: &mut Vec<u8>, t: &[u8], first: bool| if rest { if first || !t.is_empty() { r.paint(out, REST, t); out.truncate(out.len() - 4); } } else { out.extend_from_slice(t) };
            let mut i = 0;
            let mut k = 0;
            while k < hits.len() {
                // Matches side by side look like one.
                let (a, mut b) = hits[k];
                k += 1;
                while k < hits.len() && hits[k].0 == b { b = hits[k].1; k += 1; }
                let (a, b) = (a.saturating_sub(cut).clamp(i, s.len()), b.saturating_sub(cut).min(s.len()));
                if b <= a { continue; }
                plain(&mut self.out, &s[i..a], i == 0);
                r.paint(&mut self.out, MATCH, &s[a..b]);
                // The rest's colour starts with a reset of its own.
                if rest { self.out.truncate(self.out.len() - 4); }
                i = b;
            }
            if i < s.len() || rest { plain(&mut self.out, &s[i..], true); if rest { self.out.extend_from_slice(b"\x1b[0m"); } }
        } else { self.out.extend_from_slice(s); }
        if let Some(t) = tail { self.out.extend(t.bytes()); }
        self.out.push(o.eol);
    }
    fn json(&mut self, o: &Opts, name: &[u8], s: &[u8], at: usize, line: usize, hits: &[(usize, usize)], matched: bool) {
        let r = o.rg.as_ref().unwrap();
        // The last line's end may be ours.
        let s = if self.tail == Some(at + s.len() - 1) { &s[..s.len() - 1] } else { s };
        let mut out = core::mem::take(&mut self.out);
        out.extend_from_slice(if matched { b"{\"type\":\"match\",\"data\":{\"path\":" } else { b"{\"type\":\"context\",\"data\":{\"path\":" });
        data(&mut out, name);
        out.extend_from_slice(b",\"lines\":");
        data(&mut out, s);
        out.extend_from_slice(b",\"line_number\":");
        if o.nums { put_number(&mut out, line); } else { out.extend_from_slice(b"null"); }
        out.extend_from_slice(b",\"absolute_offset\":");
        put_number(&mut out, at);
        out.extend_from_slice(b",\"submatches\":[");
        for (i, &(a, b)) in hits.iter().enumerate() {
            let b = b.min(s.len());
            if i > 0 { out.push(b','); }
            out.extend_from_slice(b"{\"match\":");
            data(&mut out, &s[a..b]);
            if let Some(t) = &r.replace { if let Some(c) = self.scan.re.exec_at(s, a) { out.extend_from_slice(b",\"replacement\":"); let mut x = vec![]; expand(t, s, &c, &self.scan.re.names, &mut x); data(&mut out, &x); } }
            out.extend_from_slice(b",\"start\":");
            put_number(&mut out, a);
            out.extend_from_slice(b",\"end\":");
            put_number(&mut out, b);
            out.push(b'}');
        }
        out.extend_from_slice(b"]}}\n");
        self.out = out;
    }
    /// After a file's last line, in JSON.
    pub fn end(&mut self, name: &[u8], f: &Found, s: &Stats) {
        let (secs, nanos, human) = elapsed(s.nanos);
        self.out.extend_from_slice(b"{\"type\":\"end\",\"data\":{\"path\":");
        data(&mut self.out, name);
        let zero = f.zero.map_or("null".to_string(), |z| z.to_string());
        self.out.extend(format!(",\"binary_offset\":{},\"stats\":{{\"elapsed\":{{\"secs\":{},\"nanos\":{},\"human\":\"{}s\"}},\"searches\":1,\"searches_with_match\":{},\"bytes_searched\":{},\"bytes_printed\":{},\"matched_lines\":{},\"matches\":{}}}}}}}\n", zero, secs, nanos, human, s.with, s.read, s.printed, s.lines, s.matches).bytes());
    }
    /// Goes through a whole text whose matches may span lines.
    pub fn whole(&mut self, flush: &mut Flush<'_>, o: &Opts, name: &[u8], t: &[u8], binary: bool, r: &mut Found) {
        let rg = o.rg.as_ref().unwrap();
        let start = |i: usize| memrchr(&t[..i], o.eol).map_or(0, |k| k + 1);
        let end = |i: usize| memchr(&t[i..], o.eol).map_or(t.len(), |k| i + k + 1);
        let (mut i, mut last) = (0, usize::MAX);
        // Up to where lines are done with.
        let mut done = 0;
        let mut next = |me: &mut Searcher| -> Option<(usize, usize)> {
            loop {
                if i > t.len() { return None; }
                let (a, b) = me.scan.re.find(t, i)?;
                i = b;
                if b == a { i += 1; while i < t.len() && t[i] & 0xC0 == 0x80 { i += 1; } if a == last || a == t.len() && (a == 0 || t[a - 1] == o.eol) { continue; } }
                last = b;
                return Some((a, b));
            }
        };
        let mut ahead = next(self);
        while self.left > 0 {
            // The next match with its lines, and all that begin on them.
            let mut hits = vec![];
            let (mut from, mut to) = (t.len(), t.len());
            if let Some((a, b)) = ahead {
                from = start(a);
                to = end(if b > a { b - 1 } else { a });
                hits.push((a, b));
                ahead = next(self);
                while let Some((a, b)) = ahead.filter(|m| m.0 < to) { to = to.max(end(if b > a { b - 1 } else { a })); hits.push((a, b)); ahead = next(self); }
            }
            let mut regions = vec![];
            if !o.invert { if !hits.is_empty() { regions.push((from, to)); } } else { let mut k = done; while k < from { let e = end(k); regions.push((k, e)); k = e; } hits.clear(); }
            hits.retain(|h| h.0 < to);
            for (a, b) in regions {
                if self.left == 0 { break; }
                if binary || memchr(&t[a..b], 0).is_some() && o.bin != crate::search::Bin::Text { if r.zero.is_none() { r.zero = memchr(t, 0); } if !self.quiet { self.found += 1; self.left = 0; self.pending = 0; self.cut = true; break; } }
                self.found += 1;
                self.left -= 1;
                self.more += rt::count(&t[a..b], o.eol).max(1) - 1;
                self.hits += hits.len();
                if self.quiet { if o.stop { self.left = 0; } continue; }
                self.around(flush, o, name, t, a);
                let n = if o.nums { self.count_to(o, t, a); self.line + 1 } else { 1 };
                self.show(flush, o, name, &t[a..b], a, n, hits.iter().map(|h| (h.0 - a, h.1 - a)).collect(), true);
                self.last = b;
                self.pending = o.after.unwrap_or(0);
            }
            done = to;
            if from == t.len() { break; }
        }
        if !rg.json || self.began { self.after(flush, o, name, t, t.len()); }
    }
}
