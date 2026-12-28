use super::*;

const LONG: &[Long] = &[
    Long("crown-margin", l(b'c'), 0), Long("prefix", l(b'p'), 1), Long("split-only", l(b's'), 0),
    Long("tagged-paragraph", l(b't'), 0), Long("uniform-spacing", l(b'u'), 0),
    Long("width", l(b'w'), 1), Long("goal", l(b'g'), 1), HELP, VERSION,
];

fn width(s: &[u8], max: usize, reason: &[u8]) -> usize {
    let n = decimal(s).unwrap_or_else(|| {
        let t = s.trim_ascii_start();
        let t = t.strip_prefix(b"+").unwrap_or(t);
        invalid(b"width", s, if !t.is_empty() && t.iter().all(u8::is_ascii_digit) { reason } else { b"" })
    });
    if n > max as u64 { invalid(b"width", s, reason); }
    n as usize
}

#[derive(Default)]
struct Settings { width: usize, goal: usize, left: usize, right: usize, prefix: Arg, split: bool, crown: bool, tagged: bool, uniform: bool }

pub(super) fn run(args: Args) -> i32 {
    let (mut opt, mut max, mut goal) = (Settings::default(), None, None);
    let mut rest = args;
    if let Some([b'-', b'0'..=b'9', ..]) = args.get(1).copied() {
        max = Some(&args[1][1..]);
        rest = &args[1..];
    }
    let mut o = Options::new(rest, b"pwg", b"", LONG, usage1);
    while let Some((c, v)) = option(&mut o, args) {
        match c {
            b'c' => opt.crown = true, b's' => opt.split = true, b't' => opt.tagged = true, b'u' => opt.uniform = true,
            b'p' => {
                opt.left = v.iter().take_while(|&&b| b == b' ').count();
                opt.right = v[opt.left..].iter().rev().take_while(|&&b| b == b' ').count();
                opt.prefix = &v[opt.left..v.len()-opt.right];
            }
            b'w' => max = Some(v), b'g' => goal = Some(v),
            b'0'..=b'9' => bad(&[b"invalid option -- ", &[c], b"; -WIDTH is recognized only when it is the first\noption; use -w N instead"]),
            _ => o.invalid(c as u32),
        }
    }
    opt.width = max.map_or(75, |s| width(s, 2500, RANGE));
    opt.goal = goal.map_or(opt.width * 187 / 200, |s| width(s, opt.width, LARGE));
    if max.is_none() && goal.is_some() { opt.width = opt.goal + 10; }
    if opt.crown || opt.split { opt.tagged = false; }
    let mut fmt = Paragraph::new(opt);
    let mut buf = Buf::new(SIZE);
    let st = inputs(o.free, |fd| {
        fmt.tabs = false;
        fmt.other = 0;
        buf.0.clear();
        let result = fmt.read(&mut Input { fd, buf: &mut buf, at: 0, eof: false });
        fmt.finish();
        fmt.text.clear();
        result
    });
    fmt.out.flush();
    st
}

struct Word {
    start: u16, len: u16, gap: u16, open: bool, punct: bool, period: bool, last: bool,
    cost: i64, next: u16, content: u16,
}
impl Word {
    fn new(s: &[u8], start: usize, gap: usize, eol: bool, uniform: bool) -> Self {
        let open = matches!(s[0], b'(' | b'[' | b'\'' | b'\x60' | b'"' | 0);
        let punct = s[s.len()-1].is_ascii_punctuation();
        let mut k = s.len()-1;
        while k > 0 && matches!(s[k], b')' | b']' | b'\'' | b'"' | 0) { k -= 1; }
        let period = matches!(s[k], b'.' | b'?' | b'!' | 0);
        let last = period && (gap >= 2 || eol);
        let gap = if eol || uniform { 1 + last as usize } else { gap };
        Self { start: start as u16, len: s.len() as u16, gap: gap.min(2501) as u16, open, punct, period, last, cost: 0, next: 0, content: 0 }
    }
}

struct Input<'a> { fd: i32, buf: &'a mut Buf, at: usize, eof: bool }
impl Input<'_> {
    #[inline]
    fn peek(&mut self) -> Result<Option<u8>, i32> {
        if self.at == self.buf.0.len() && !self.eof {
            self.at = 0;
            self.eof = self.buf.fill(self.fd, SIZE)?.is_empty();
        }
        Ok(self.buf.0.get(self.at).copied())
    }
    #[inline]
    fn spaces(&mut self, mut column: usize, tabs: &mut bool) -> Result<(usize, Option<u8>), i32> {
        loop {
            match self.peek()? {
                Some(b' ') => column += 1,
                Some(b'\t') => { *tabs = true; column = (column|7) + 1; }
                ch => return Ok((column, ch)),
            }
            self.at += 1;
        }
    }
    fn copy_line(&mut self, out: &mut Out) -> Result<bool, i32> {
        loop {
            let s = &self.buf.0[self.at..];
            if let Some(i) = rt::memchr(s, b'\n') {
                emit(out, &s[..=i]);
                self.at += i+1;
                return Ok(true);
            }
            emit(out, s);
            self.at += s.len();
            if self.peek()?.is_none() { return Ok(false); }
        }
    }
}

struct Paragraph {
    opt: Settings, out: Out, text: Vec<u8>, words: Vec<Word>, tabs: bool,
    lines: usize, base: usize, first: usize, other: usize, previous: usize,
}
impl Paragraph {
    fn new(opt: Settings) -> Self {
        Self { opt, out: Out::new(), text: Vec::with_capacity(6000), words: Vec::with_capacity(998), tabs: false,
               lines: 0, base: 0, first: 0, other: 0, previous: 0 }
    }
    fn space(&mut self, mut column: usize, end: usize) {
        if self.tabs && column < end {
            let tabs = end/8 - column/8;
            if tabs > 0 && (tabs > 1 || column%8 != 7) {
                pad(&mut self.out, tabs, b'\t');
                column = end & !7;
            }
        }
        pad(&mut self.out, end.saturating_sub(column), b' ');
    }
    fn continuation(&mut self, column: Option<usize>) {
        if self.opt.tagged {
            if let Some(c) = column.filter(|&c| c != self.first) { self.other = c; }
            else if self.other == self.first { self.other = if self.first == 0 { 3 } else { 0 }; }
        } else {
            self.other = if self.opt.crown && !self.opt.split { column.unwrap_or(self.first) } else { self.first };
        }
    }
    fn read(&mut self, input: &mut Input) -> Result<(), i32> {
        let p = self.opt.prefix;
        let plain = p.is_empty() && self.opt.left == 0 && !self.opt.tagged && !self.opt.split && !self.opt.crown;
        loop {
            let (mut indent, mut ch) = input.spaces(0, &mut self.tabs)?;
            let base = if p.is_empty() { indent.min(self.opt.left) } else { indent };
            let mut matched = 0;
            if !p.is_empty() {
                while matched < p.len() && ch == Some(p[matched]) {
                    matched += 1;
                    input.at += 1;
                    ch = input.peek()?;
                }
                indent += matched;
                if matched == p.len() { (indent, ch) = input.spaces(indent, &mut self.tabs)?; }
            }
            let blank = matches!(ch, None | Some(b'\n'));
            if blank || base < self.opt.left || indent < base+p.len()+self.opt.right {
                self.finish();
                if indent > base || !blank {
                    self.space(0, base);
                    self.out.put(&p[..matched]);
                    if !blank { self.space(base+matched, indent); }
                    if ch.is_none() && matched == p.len() { self.out.put(b"\n"); }
                }
                if ch.is_none() || !input.copy_line(&mut self.out)? { return Ok(()); }
                continue;
            }
            let same = !self.opt.split && self.base == base && if self.lines == 1 {
                self.opt.crown || self.opt.tagged == (self.first != indent)
            } else { indent == self.other };
            if !same { self.finish(); }
            if self.lines == 0 {
                self.base = base;
                self.first = indent;
            } else if self.lines == 1 { self.continuation(Some(indent)); }
            self.lines += 1;
            let mut col = indent;
            loop {
                // The word can span reads and even paragraph flushes. Keep only its unfinished tail.
                let mut len = 0;
                loop {
                    let room = 5000 - (self.text.len() - self.words.len());
                    if room == 0 {
                        self.continuation(Some(col));
                        if self.words.is_empty() {
                            self.out.put(&self.text);
                            self.text.clear();
                            len = 0;
                        } else { self.layout(false); }
                        continue;
                    }
                    let s = &input.buf.0[input.at..];
                    let mut k = (len == 0) as usize;
                    while k < room.min(s.len()) && !matches!(s[k], 9..=13 | b' ') { k += 1; }
                    self.text.extend_from_slice(&s[..k]);
                    input.at += k;
                    len += k;
                    if k < room.min(s.len()) || matches!(input.peek()?, None | Some(9..=13 | b' ')) { break; }
                }
                col += len;
                let (to, next) = input.spaces(col, &mut self.tabs)?;
                if self.words.len() == 998 { self.continuation(Some(to)); self.layout(false); }
                let start = self.text.len()-len;
                let eol = matches!(next, None | Some(b'\n'));
                self.words.push(Word::new(&self.text[start..], start, to-col, eol, self.opt.uniform));
                self.text.push(b' ');
                if next.is_none() { return Ok(()); }
                if eol {
                    input.at += 1;
                    if !plain || indent != 0 || matches!(input.buf.0.get(input.at), None | Some(b' ' | b'\t' | b'\n')) { break; }
                    self.lines = 2;
                    self.other = 0;
                    col = 0;
                } else { col = to; }
            }
        }
    }
    fn finish(&mut self) {
        if !self.words.is_empty() {
            if self.lines == 1 { self.continuation(None); }
            let last = self.words.last_mut().unwrap();
            last.last = true;
            last.period = true;
            self.layout(true);
        }
        self.lines = 0;
        self.previous = 0;
    }
    /// Penalty for starting a line here, independent of its width.
    fn penalty(&self, i: usize) -> i64 {
        let mut cost = 4900;
        if i != 0 {
            let w = &self.words[i-1];
            if w.period { cost += if w.last { -2500 } else { 360000 }; }
            else if w.punct { cost -= 1600; }
            else if i > 1 && self.words[i-2].last { cost += 40000 / (w.len as i64 + 2); }
        }
        let w = &self.words[i];
        if w.open { cost -= 1600; }
        else if w.last { cost += 22500 / (w.len as i64 + 2); }
        cost
    }
    fn layout(&mut self, end: bool) {
        let n = self.words.len();
        let sq = |a: usize, b: usize| (a as i64 - b as i64).pow(2);
        // At each suffix remember the best first line, including how it fits against its successor.
        let mut remaining = 0;
        for i in (0..n).rev() {
            let w = &self.words[i];
            let indent = if i == 0 { self.first } else { self.other };
            let prev = if i == 0 { self.previous } else { 0 };
            remaining += w.len as usize + if i+1 == n { 0 } else { w.gap as usize };
            // No width penalty on the last line. Every additional break costs something.
            let mut length = indent + remaining;
            let (mut best, mut next) = (0, n);
            if prev != 0 || length > self.opt.width {
                best = i64::MAX;
                let mut width = indent + w.len as usize;
                for j in i+1..=n {
                    let mut shape = if prev == 0 { 0 } else { sq(width, prev) };
                    let Some(w) = self.words.get(j) else {
                        if 50*shape < best { (best, next, length) = (50*shape, j, width); }
                        break;
                    };
                    shape += 2 * sq(width, self.opt.goal);
                    if w.next as usize != n { shape += sq(width, self.other + w.content as usize); }
                    let cost = w.cost + 50 * shape;
                    if cost < best { (best, next, length) = (cost, j, width); }
                    width += self.words[j-1].gap as usize + w.len as usize;
                    if width > self.opt.width { break; }
                }
            }
            let penalty = self.penalty(i);
            let w = &mut self.words[i];
            (w.cost, w.next, w.content) = (best + penalty, next as u16, (length - indent) as u16);
        }
        let mut stop = n;
        if !end {
            let mut i = self.words[0].next as usize;
            let mut best = i64::MAX;
            while i < n {
                let w = &self.words[i];
                let cost = w.cost - self.words.get(w.next as usize).map_or(0, |v| v.cost);
                if cost < best { stop = i; best = cost; }
                best += 9;
                i = self.words[i].next as usize;
            }
        }
        let mut i = 0;
        while i < stop {
            let indent = if i == 0 { self.first } else { self.other };
            self.space(0, self.base);
            self.out.put(self.opt.prefix);
            let mut column = self.base + self.opt.prefix.len();
            let mut gap = indent.saturating_sub(column);
            self.previous = indent + self.words[i].content as usize;
            let next = self.words[i].next as usize;
            while i < next {
                if gap != 0 { self.space(column, column+gap); }
                let start = self.words[i].start as usize;
                while i+1 < next && self.words[i].gap == 1 { i += 1; }
                let last = &self.words[i];
                let end = last.start as usize + last.len as usize;
                self.out.put(&self.text[start..end]);
                column += gap+end-start;
                gap = last.gap as usize;
                i += 1;
            }
            self.out.put(b"\n");
        }
        let last = &self.words[stop-1];
        let consumed = last.start as usize + last.len as usize + 1;
        self.text.drain(..consumed);
        self.words.drain(..stop);
        for w in &mut self.words { w.start -= consumed as u16; }
    }
}
