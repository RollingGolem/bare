use super::*;
use core::cmp::Ordering;

const LONG: &[Long] = &[
    Long("auto-reference", l(b'A'), 0), Long("break-file", l(b'b'), 1), Long("flag-truncation", l(b'F'), 1),
    Long("ignore-case", l(b'f'), 0), Long("gap-size", l(b'g'), 1), Long("ignore-file", l(b'i'), 1),
    Long("macro-name", l(b'M'), 1), Long("only-file", l(b'o'), 1), Long("references", l(b'r'), 0),
    Long("right-side-refs", l(b'R'), 0), Long("format", 0, 1), Long("sentence-regexp", l(b'S'), 1),
    Long("traditional", l(b'G'), 0), Long("typeset-mode", l(b't'), 0), Long("width", l(b'w'), 1),
    Long("word-regexp", l(b'W'), 1), HELP, VERSION,
];
const SENTENCE: &[u8] = b"[.?!][]\"')}]*\\($\\|\t\\|  \\)[ \t\n]*";

fn size(s: &[u8], what: &[u8]) -> usize {
    let n = s.trim_ascii_start();
    let n = n.strip_prefix(b"+").unwrap_or(n);
    let (digits, radix) = match n {
        [b'0', b'x' | b'X', rest @ ..] => (rest, 16),
        [b'0', b'b' | b'B', rest @ ..] => (rest, 2),
        [b'0', ..] => (n, 8),
        _ => (n, 10),
    };
    core::str::from_utf8(digits).ok().and_then(|s| usize::from_str_radix(s, radix).ok())
        .filter(|&n| n > 0 && n <= isize::MAX as usize && digits[0] != b'+')
        .unwrap_or_else(|| invalid(what, s, b""))
}

fn unescape(mut s: &[u8]) -> Vec<u8> {
    let mut result = vec![];
    while let Some((&b, rest)) = s.split_first() {
        s = rest;
        if b != b'\\' { result.push(b); continue; }
        let Some((&e, rest)) = s.split_first() else { break };
        s = rest;
        let v = match e {
            b'a' => 7, b'b' => 8, b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9, b'v' => 11,
            b'c' => break,
            b'0' | b'x' => {
                let radix = if e == b'x' { 16 } else { 8 };
                if radix == 16 && !s.first().is_some_and(u8::is_ascii_hexdigit) { result.extend_from_slice(b"\\x"); continue; }
                let mut v = 0;
                for _ in 0..3 {
                    let Some(d) = s.first().and_then(|&c| (c as char).to_digit(radix)) else { break };
                    v = v*radix+d;
                    s = &s[1..];
                }
                v as u8
            }
            _ => { result.push(b'\\'); e }
        };
        if v == 0 { break; }
        result.push(v);
    }
    result
}

fn read_into(path: &[u8], data: &mut Vec<u8>) {
    let fd = if path.is_empty() || path == b"-" { 0 } else { file(path, sys::O_RDONLY) };
    if let Err(e) = sys::read_all(fd, data) { die(1, &[&prefix(path), b": ", &sys::strerr(e)]); }
    close(fd);
}

fn compare(a: &[u8], b: &[u8], fold: bool) -> Ordering {
    if fold { a.iter().map(u8::to_ascii_uppercase).cmp(b.iter().map(u8::to_ascii_uppercase)) } else { a.cmp(b) }
}

fn list<'a>(path: Option<Arg>, data: &'a mut Vec<u8>, fold: bool) -> Vec<&'a [u8]> {
    let Some(path) = path else { return vec![]; };
    read_into(path, data);
    let mut entries: Vec<_> = data.split(|&b| b == b'\n').filter(|s| !s.is_empty()).collect();
    entries.sort_unstable_by(|a,b| compare(a,b,fold));
    entries
}

fn re(args: Args, s: &[u8], fold: bool) -> Result<Option<Box<Regex>>, &'static str> {
    if s.is_empty() { return Ok(None); }
    let mut r = Box::new(compile(args, s, true, fold)?);
    if s.contains(&b'^') || s.contains(&b'$') { r.lines(); }
    Ok(Some(r))
}

#[derive(Default)]
struct Format {
    traditional: bool, fold: bool, automatic: bool, refs: bool, right: bool, plain: bool,
    style: u8, name: Arg, marker: Vec<u8>, gap: usize, half: usize, reference: usize,
}

pub(super) fn run(args: Args) -> i32 {
    let mut f = Format { gap: 3, name: b"xx", marker: vec![b'/'], ..Format::default() };
    let (mut breaks, mut ignore, mut only, mut width) = (None, None, None, None);
    let (mut context, mut word) = (None, vec![]);
    let mut o = Options::new(args, b"FMSWbgiow", b"", LONG, usage1);
    while let Some((c, v)) = option(&mut o, args) {
        match c {
            b'A' => f.automatic = true,
            b'b' => breaks = Some(v),
            b'F' => f.marker = unescape(v),
            b'f' => f.fold = true,
            b'g' => f.gap = size(v, b"gap width"),
            b'i' => ignore = Some(v),
            b'M' => f.name = v,
            b'o' => only = Some(v),
            b'r' => f.refs = true,
            b'R' => f.right = true,
            b'T' | b'O' => f.style = c,
            0 if v.is_empty() || !(b"roff".starts_with(v) || b"tex".starts_with(v)) => {
                say(&[if v.is_empty() { b"ambiguous" } else { b"invalid" }, b" argument ", &quoted(v),
                    b" for ", &quoted(b"--format"), b"\nValid arguments are:\n  - ", &quoted(b"roff"), b"\n  - ", &quoted(b"tex")]);
                usage1()
            }
            0 => f.style = if v[0] == b'r' { b'O' } else { b'T' },
            b'S' => context = Some(unescape(v)),
            b'G' => f.traditional = true,
            b't' => { width.get_or_insert(100); }
            b'w' => width = Some(size(v, b"line width")),
            b'W' => word = unescape(v),
            _ => o.invalid(c as u32),
        }
    }
    let width = width.unwrap_or(72);
    if f.gap > 1<<20 || width > 1<<20 { cli::original(args); }
    let sentence = context.as_deref().unwrap_or(if f.refs || f.traditional { b"\n" } else { SENTENCE });
    let split = if sentence == SENTENCE || sentence == b"\n" { Ok(None) } else { re(args, sentence, f.fold) };
    let mut search = re(args, &word, f.fold);
    let mut prefix_match = None;
    if let Ok(Some(r)) = &mut search {
        if r.find(b"", 0).is_some() { cli::original(args); }
        let pat = [&b"^\\("[..], &word, b"\\)"].concat();
        prefix_match = Some(Box::new(compile(args, &pat, true, f.fold).unwrap_or_else(|_| cli::original(args))));
    }
    if f.traditional {
        if f.style == 0 { f.style = b'O'; }
        if let Some(&output) = o.free.get(1) { redirect(output); }
        if let Some(&v) = o.free.get(2) { extra(v); }
        o.free.truncate(1);
    }
    let problem = |e: &str, s: &[u8]| -> ! { die(1, &[e.as_bytes(), b" (for regexp ", &quoted(s), b")"]); };
    let mut delim = split.unwrap_or_else(|e| problem(e, sentence));
    let mut words = Words {
        search: search.unwrap_or_else(|e| problem(e, &word)), prefix: prefix_match, map: [true; 256],
    };
    if let Some(path) = breaks {
        let mut chars = vec![];
        read_into(path, &mut chars);
        for c in chars { words.map[c as usize] = false; }
    } else if !f.traditional {
        for (c, slot) in words.map.iter_mut().enumerate() { *slot = (c as u8).is_ascii_alphabetic(); }
    }
    if f.traditional { for &c in b" \t\n" { words.map[c as usize] = false; } }
    let (mut excludes, mut includes) = (vec![], vec![]);
    let skip = list(ignore, &mut excludes, f.fold);
    let keep = list(only, &mut includes, f.fold);
    let mut idx = Index::default();
    if o.free.is_empty() { o.free.push(b"-"); }
    let mut data = vec![];
    for &path in &o.free {
        let source = Source { start: data.len(), name: if path == b"-" { b"" } else { path } };
        read_into(path, &mut data);
        idx.scan(&data, source, &mut f, sentence, &mut delim, &mut words, &skip, &keep);
    }
    if f.fold && idx.hits.len() > data.len()/64 {
        let keys = data.to_ascii_uppercase();
        idx.hits.sort_by_key(|h| &keys[h.at..h.end]);
    } else {
        idx.hits.sort_by(|a, b| compare(&data[a.at..a.end], &data[b.at..b.end], f.fold));
    }
    // Normalize once when changing white space cannot change the word boundaries.
    f.plain = f.style == 0 && words.prefix.is_none() && words.map[9..=13].iter().all(|&c| c == words.map[32]);
    if f.plain {
        for c in &mut data { if (9..=13).contains(c) { *c = b' '; } }
    }
    let reserved = if (f.automatic || f.refs) && !f.right { f.reference + f.gap } else { 0 };
    f.half = width.saturating_sub(reserved)/2;
    let (mut out, mut label) = (Out::new(), vec![]);
    for hit in &idx.hits {
        let scope = &idx.contexts[hit.ctx];
        let src = &idx.sources[scope.file];
        let (fields, blanks) = f.fields(&data, hit, scope, src.start, idx.longest, &mut words);
        label.clear();
        if f.automatic {
            label.extend_from_slice(src.name);
            label.push(b':');
            label.extend_from_slice(digits(scope.reference as u64, &mut [0; 20]));
        }
        let reference = if !f.automatic && f.refs { let s = &data[scope.reference..scope.end]; &s[..token(s)] } else { &label };
        f.print(&mut out, fields, blanks, reference, &mut words);
    }
    out.flush();
    0
}

fn white(c: u8) -> bool { matches!(c, b' ' | 9..=13) }
fn token(s: &[u8]) -> usize { s.iter().position(|&c| white(c)).unwrap_or(s.len()) }
fn leading(s: &[u8]) -> usize { s.iter().position(|&c| !white(c)).unwrap_or(s.len()) }
fn trim(s: &[u8]) -> usize { s.iter().rposition(|&c| !white(c)).map_or(0, |i| i+1) }

/// A full stop, question mark or exclamation point, any closing punctuation,
/// then a line end, tab or two spaces. Include the separator in the context.
fn sentence_break(s: &[u8]) -> Option<(usize,usize)> {
    for (i, c) in s.iter().enumerate() {
        if !matches!(c, b'.' | b'!' | b'?') { continue; }
        let mut end = i+1;
        while end < s.len() && b"]\"')}".contains(&s[end]) { end += 1; }
        if matches!(s.get(end), None | Some(b'\n' | b'\t')) || s[end..].starts_with(b"  ") {
            while end < s.len() && matches!(s[end], b' ' | b'\t' | b'\n') { end += 1; }
            return Some((i, end));
        }
    }
    None
}

struct Words {
    map: [bool; 256], search: Option<Box<Regex>>, prefix: Option<Box<Regex>>,
}
impl Words {
    fn find(&mut self, s: &[u8]) -> Option<(usize, usize)> {
        if let Some(re) = &mut self.search { return re.find(s, 0); }
        let i = s.iter().position(|&c| self.map[c as usize])?;
        Some((i, i+self.step(&s[i..])))
    }
    /// Move past a word or a single delimiter. Context never splits a word.
    fn step(&mut self, s: &[u8]) -> usize {
        if s.is_empty() { return 0; }
        if let Some(re) = &mut self.prefix {
            return match re.find(s, 0) { Some((0, n)) => n.max(1), _ => 1 };
        }
        if !self.map[s[0] as usize] { return 1; }
        let mut i = 1;
        while i < s.len() && self.map[s[i] as usize] { i += 1; }
        i
    }
}

struct Source { start: usize, name: Arg }
struct Context { start: usize, end: usize, reference: usize, file: usize }
struct Hit { at: usize, end: usize, ctx: usize }
#[derive(Default)]
struct Index { sources: Vec<Source>, contexts: Vec<Context>, hits: Vec<Hit>, longest: usize }

impl Index {
    fn scan(&mut self, s: &[u8], src: Source, f: &mut Format, pattern: &[u8], delimiter: &mut Option<Box<Regex>>,
            words: &mut Words, skip: &[&[u8]], keep: &[&[u8]]) {
        let (mut line, mut label, mut counted) = (1, src.start, src.start);
        if f.refs {
            counted += token(&s[counted..]);
            counted += leading(&s[counted..]);
        }
        let mut begin = src.start;
        while begin < s.len() {
            let rest = &s[begin..];
            let next = match pattern {
                SENTENCE => sentence_break(rest),
                b"\n" => rt::memchr(rest, b'\n').map(|k| (k, k+1)),
                _ => delimiter.as_mut().and_then(|d| d.find(rest, 0)),
            };
            let limit = match next {
                Some((0, _)) => die(1, &[b"error: regular expression has a match of length zero: ", &quoted(pattern)]),
                Some((_, k)) => begin+k,
                None => s.len(),
            };
            let end = begin + trim(&s[begin..limit]);
            let (mut left, mut at) = (begin, begin);
            while at < end {
                let Some((a, b)) = words.find(&s[at..end]) else { break };
                let start = at + a;
                at += b;
                if start == at { at += 1; continue; }
                self.longest = self.longest.max(at - start);
                let contains = |v: &[&[u8]]| v.binary_search_by(|key| compare(key, &s[start..at], f.fold)).is_ok();
                let selected = || (skip.is_empty() || !contains(skip)) && (keep.is_empty() || contains(keep));
                if !f.refs && !selected() { continue; }
                if f.refs || f.automatic {
                    while counted < start {
                        let Some(k) = rt::memchr(&s[counted..start], b'\n') else { counted = start; break; };
                        line += 1;
                        label = counted+k+1;
                        counted = label+token(&s[label..]);
                    }
                    if f.refs && (start < counted || !selected()) { continue; }
                }
                if f.refs && left == label {
                    left += token(&s[left..end]);
                    left += leading(&s[left..end]);
                }
                let reference = if f.automatic { line }
                    else if f.refs {
                        f.reference = f.reference.max(token(&s[label..]));
                        label
                    } else { 0 };
                if self.contexts.last().is_none_or(|c| c.end != end || c.reference != reference) {
                    self.contexts.push(Context { start: left, end, file: self.sources.len(), reference });
                }
                self.hits.push(Hit { at: start, end: at, ctx: self.contexts.len()-1 });
            }
            begin = limit;
        }
        if f.automatic { f.reference = f.reference.max(src.name.len() + 1 + digits((line+1) as u64, &mut [0; 20]).len()); }
        self.sources.push(src);
    }
}

/// Ends of the longest prefix and suffix that fit, respecting word boundaries.
impl Words {
    fn right(&mut self, s: &[u8], start: usize, max: usize) -> usize {
        let mut k = start;
        while k < s.len() && k < max {
            let n = self.step(&s[k..]);
            if k+n > max { break; }
            k += n;
        }
        k
    }
    fn left(&mut self, s: &[u8], max: usize) -> usize {
        let mut k = 0;
        while k+max < s.len() { k += self.step(&s[k..]); }
        k
    }
}

#[derive(Clone,Copy,Default)]
struct Part<'a> { text: &'a [u8], cut: bool }
impl Format {
    fn fields<'a>(&self, s: &'a [u8], hit: &Hit, ctx: &Context, start: usize, longest: usize, words: &mut Words) -> ([Part<'a>; 4], usize) {
        let flags = 2*self.marker.len();
        let left = self.half.saturating_sub(self.gap + if self.traditional { 0 } else { flags });
        let right = self.half.saturating_sub(flags + self.traditional as usize);
        let at = hit.at;
        let after = &s[at..ctx.end];
        let k = words.right(after, hit.end-at, right);
        let mut key = Part { text: &after[..trim(&after[..k])], cut: k < after.len() };

        // Only the last half line plus a word can contribute to either left-hand fragment.
        let mut base = ctx.start.min(at);
        if at-base > self.half+longest {
            base = at - self.half - longest;
            base += words.step(&s[base..at]);
        }
        let end = base + trim(&s[base..at]);
        let mut first = base + words.left(&s[base..end], left);
        let cut = trim(&s[ctx.start.min(first)..first]) != 0;
        first += leading(&s[first..end]);
        let mut before = Part { text: &s[first..end], cut };

        let mut tail = Part::default();
        // With no before text, the white space directly before the key
        // contributes to the space available for wrapping.
        let blanks = if first == end { leading(&s[end..ctx.end]) } else { 0 };
        let room = (left + blanks).saturating_sub(before.text.len()+self.gap);
        if room > 0 {
            let rest = &after[key.text.len()..];
            let rest = &rest[leading(rest)..];
            let k = words.right(rest, 0, room-1);
            if k != 0 {
                tail = Part { text: &rest[..trim(&rest[..k])], cut: k < rest.len() };
                key.cut = false;
            }
        }
        let mut head = Part::default();
        let room = right.saturating_sub(key.text.len()+self.gap);
        if room > 0 && first > base {
            let end = start + trim(&s[start..first]);
            if end > base {
                let k = base + words.left(&s[base..end], room);
                if k < end {
                    head = Part { text: &s[k+leading(&s[k..end])..end], cut: k > ctx.start };
                    before.cut = false;
                }
            }
        }
        ([tail, before, key, head], blanks)
    }

    fn field(&self, out: &mut Out, text: &[u8]) {
        let mut from = 0;
        for (i, &c) in text.iter().enumerate() {
            let replacement: &[u8] = match c {
                9..=13 => b" ",
                b'"' if self.style == b'O' => b"\"\"",
                b'$' | b'%' | b'&' | b'#' | b'_' if self.style == b'T' => b"\\",
                b'{' if self.style == b'T' => b"$\\{$",
                b'}' if self.style == b'T' => b"$\\}$",
                b'\\' if self.style == b'T' => b"\\backslash{}",
                _ => continue,
            };
            out.put(&text[from..i]);
            out.put(replacement);
            from = i + (replacement != b"\\") as usize;
        }
        out.put(&text[from..]);
    }

    fn part(&self, out: &mut Out, p: Part, prefix: bool) {
        if prefix && p.cut { out.put(&self.marker); }
        if self.plain { out.put(p.text); } else { self.field(out, p.text); }
        if !prefix && p.cut { out.put(&self.marker); }
    }
    fn print(&self, out: &mut Out, parts: [Part; 4], blanks: usize, reference: &[u8], words: &mut Words) {
        let [tail, before, key, head] = parts;
        let refs = self.refs || self.automatic;
        let spaces = |out: &mut Out, n| pad(out, n, b' ');
        match self.style {
            b'O' => {
                out.put(b".");
                out.put(self.name);
                for (i, p) in parts.into_iter().enumerate() {
                    out.put(b" \"");
                    self.part(out, p, i%2 == 1);
                    out.put(b"\"");
                }
                if refs { out.put(b" \""); self.field(out, reference); out.put(b"\""); }
            }
            b'T' => {
                out.put(b"\\");
                out.put(self.name);
                out.put(b" ");
                let (word, after) = key.text.split_at(words.step(key.text));
                let word = if key.text.is_empty() && words.prefix.is_some() { &b" "[..] } else { word };
                for s in [tail.text, before.text, word, after, head.text, reference].into_iter().take(5+refs as usize) {
                    out.put(b"{"); self.field(out, s); out.put(b"}");
                }
            }
            _ => {
                let len = |p: Part| p.text.len() + if p.cut { self.marker.len() } else { 0 };
                if !self.right {
                    self.field(out, reference);
                    if self.automatic { out.put(b":"); }
                    spaces(out, (self.reference+self.gap).saturating_sub(reference.len()+self.automatic as usize));
                }
                self.part(out, tail, false);
                spaces(out, (self.half+blanks).saturating_sub(self.gap+len(tail)+len(before)));
                self.part(out, before, true);
                spaces(out, self.gap);
                self.part(out, key, false);
                if !head.text.is_empty() || refs && self.right {
                    spaces(out, self.half.saturating_sub(len(key)+len(head)));
                    self.part(out, head, true);
                }
                if refs && self.right { spaces(out, self.gap); self.field(out, reference); }
            }
        }
        out.put(b"\n");
    }
}
