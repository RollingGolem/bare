use super::*;

const LONG: &[Long] = &[
    Long("pages", 0, 1), Long("columns", 1, 1), Long("across", l(b'a'), 0),
    Long("show-control-chars", l(b'c'), 0), Long("double-space", l(b'd'), 0),
    Long("date-format", l(b'D'), 1), Long("expand-tabs", l(b'e'), 2),
    Long("form-feed", l(b'F'), 0), Long("header", l(b'h'), 1), Long("output-tabs", l(b'i'), 2),
    Long("join-lines", l(b'J'), 0), Long("length", l(b'l'), 1), Long("merge", l(b'm'), 0),
    Long("number-lines", l(b'n'), 2), Long("first-line-number", l(b'N'), 1),
    Long("indent", l(b'o'), 1), Long("no-file-warnings", l(b'r'), 0),
    Long("separator", l(b's'), 2), Long("sep-string", l(b'S'), 2),
    Long("omit-header", l(b't'), 0), Long("omit-pagination", l(b'T'), 0),
    Long("show-nonprinting", l(b'v'), 0), Long("width", l(b'w'), 1),
    Long("page-width", l(b'W'), 1), HELP, VERSION,
];

fn size(s: &[u8], c: u8) -> i32 {
    let what: &[u8] = match c {
        b'l' => b"'-l PAGE_LENGTH' invalid number of lines",
        b'W' => b"'-W PAGE_WIDTH' invalid number of characters",
        b'w' => b"'-w PAGE_WIDTH' invalid number of characters",
        b'N' => b"'-N NUMBER' invalid starting line number",
        b'o' => b"'-o MARGIN' invalid line offset",
        _ => b"invalid number of columns",
    };
    let t = s.trim_ascii_start();
    let n = core::str::from_utf8(t).ok().and_then(|s| s.parse::<i64>().ok());
    let positive = !matches!(c, b'N' | b'o');
    let why = match n {
        Some(i) if positive && i < 1 => RANGE,
        Some(i) if c == b'o' && i < 0 || i32::try_from(i).is_err() => LARGE,
        Some(i) => return i as i32,
        None if t.len() > 18 && t[1..].iter().all(u8::is_ascii_digit) => if positive && t[0] == b'-' { RANGE } else { LARGE },
        _ => b"",
    };
    die(1, &[what, b": ", &quoted(s), why])
}

fn pages(s: &[u8], long: bool) -> Option<(u64, u64)> {
    let arg = if long { &b"--pages"[..] } else { b"+" };
    let parse = |s1: &[u8], last| {
        let t = s1.trim_ascii_start();
        let k = t.iter().take_while(|c| c.is_ascii_digit() || **c == b'+').count();
        let n = match decimal(&t[..k]) {
            Some(n) => n,
            _ if k > 19 => die(1, &[arg, b" argument '", s, b"' too large"]),
            _ => die(1, &[b"invalid ", arg, b" argument '", s, b"'"]),
        };
        if last && k != t.len() { die(1, &[b"invalid suffix in ", arg, b" argument '", s, b"'"]); }
        (n, s1.len()-t.len()+k)
    };
    let (first, k) = parse(s, false);
    let last = if first == 0 { 0 } else if let Some(t) = s[k..].strip_prefix(b":") { parse(t, true).0 }
        else if k == s.len() { u64::MAX } else { 0 };
    if first > 0 && last >= first { Some((first, last)) }
    else if long { die(1, &[b"invalid page range ", &quoted(s)]) } else { None }
}

#[derive(Default)]
struct Field { enabled: bool, ch: Arg, width: usize }
impl Field {
    fn new(width: usize) -> Self { Self { enabled: false, ch: b"\t", width } }
    fn set(&mut self, c: u8, v: Option<Arg>) {
        self.enabled = true;
        let Some(mut s) = v else { return };
        if s.is_empty() { bad(&[b"'-", &[c], b"': Invalid argument: ", &quoted(s)]); }
        if !s[0].is_ascii_digit() {
            let n = loc::decode(s, 0, loc::cur(0).utf8).1;
            (self.ch, s) = s.split_at(n);
        }
        if !s.is_empty() {
            let n = decimal(s);
            self.width = n.filter(|&n| n > 0 && n <= i32::MAX as u64).unwrap_or_else(|| {
                let why = if n.is_some_and(|x| x > i32::MAX as u64) || s.len() > 19 && s.iter().all(u8::is_ascii_digit) { LARGE } else { b"" };
                bad(&[b"'-", &[c], b"' extra characters or invalid number in the argument: ", &quoted(s), why])
            }) as usize;
        }
    }
}

#[derive(Default)]
struct Layout {
    width: usize, length: usize, cols: usize, rows: usize, column: usize, margin: usize,
    number: Field, number_width: usize, start: Option<i32>, input: Field, output: Field,
    first: u64, last: u64, date: Arg, header: Option<Arg>, sep: Arg, sep_width: usize,
    across: bool, merge: bool, truncate: bool, double: bool, control: bool, octal: bool,
    omit: bool, form: bool, retain: bool, separated: bool, quiet: bool, utf8: bool,
}

pub(super) fn run(args: Args) -> i32 {
    let mut o = Options::new(args, b"DhlNowW", b"einsS", LONG, usage1);
    o.strict = false;
    let mut p = Layout {
        width: 72, length: 66, cols: 1, number: Field::new(5), input: Field::new(8), output: Field::new(8),
        date: if rt::getenv(b"POSIXLY_CORRECT").is_some() && !loc::cur(2).utf8 && !loc::cur(2).iso { b"%b %e %H:%M %Y" } else { b"%Y-%m-%d %H:%M" },
        last: u64::MAX, utf8: loc::cur(0).utf8, ..Layout::default()
    };
    let (mut join, mut explicit, mut old_w, mut old_s, mut new_s) = (false, false, false, false, false);
    let (mut files, mut count, mut consecutive) = (vec![], vec![], false);
    let fence = args.iter().find(|&&a| a == b"--").map(|a| a.as_ptr());
    loop {
        let next = o.next();
        for f in o.free.drain(..) {
            consecutive = false;
            if p.first == 0 && f.starts_with(b"+") && fence.is_none_or(|end| f.as_ptr() < end) {
                if let Some(pair) = pages(&f[1..], false) { (p.first, p.last) = pair; continue; }
            }
            files.push(f);
        }
        let Some((code, opt)) = next else { break };
        if code >= 256 { cli::original(args); }
        let (c, v) = (code as u8, opt.unwrap_or_default());
        if c.is_ascii_digit() {
            if !consecutive { count.clear(); }
            count.push(c);
            consecutive = true;
            continue;
        }
        consecutive = false;
        match c {
            0 => (p.first, p.last) = pages(v, true).unwrap(),
            1 => { p.cols = size(v, c) as usize; explicit = true; count.clear(); }
            b'a' => p.across = true,
            b'b' => {} // Obsolete balance-columns switch.
            b'c' => p.control = true,
            b'd' => p.double = true,
            b'D' => p.date = v,
            b'e' => p.input.set(c, opt),
            b'F' | b'f' => p.form = true,
            b'h' => p.header = Some(v),
            b'i' => p.output.set(c, opt),
            b'J' => join = true,
            b'l' => p.length = size(v, c) as usize,
            b'm' => p.merge = true,
            b'n' => p.number.set(c, opt),
            b'N' => p.start = Some(size(v, c)),
            b'o' => p.margin = size(v, c) as usize,
            b'r' => p.quiet = true,
            b's' => { old_s = true; if !new_s && opt.is_some() { p.sep = v; } }
            b'S' => { new_s = true; p.sep = v; }
            b't' | b'T' => { p.omit = true; p.retain = c == b't'; }
            b'v' => p.octal = true,
            b'w' => { old_w = true; let w = size(v, c); if !p.truncate { p.width = w as usize; } }
            b'W' => { old_w = false; p.truncate = true; p.width = size(v, c) as usize; }
            _ => o.invalid(code),
        }
    }
    if !count.is_empty() { p.cols = size(&count, 1) as usize; explicit = true; }
    if p.merge && explicit { die(1, &[b"cannot specify number of columns when printing in parallel"]); }
    if p.merge && p.across { die(1, &[b"cannot specify both printing across and printing in parallel"]); }
    if old_w {
        if explicit || p.merge { p.truncate = true; new_s |= old_s; } else { join = true; }
    } else if old_s && !new_s && (explicit || p.merge) {
        join |= !p.truncate;
        new_s = p.truncate || !p.sep.is_empty();
    }
    if files.is_empty() { files.push(b"-"); p.merge = false; }
    if p.merge { p.cols = files.len(); }
    if p.cols > 1 {
        if !new_s { p.sep = if join { b"\t" } else { b" " }; }
        p.sep_width = if !new_s { 1 } else if p.utf8 { width(p.sep, true) } else { p.sep.len() };
        if !join && p.sep == b"\t" { p.sep = b" "; }
        p.truncate = true;
        p.input.enabled |= p.sep != b"\t";
        p.output.enabled = true;
    }
    p.separated = new_s || p.cols > 1;
    p.truncate &= !join;
    if p.number.enabled {
        let w = p.number.width;
        p.number_width = if p.number.ch == b"\t" { (w | 7) + 1 }
            else if p.utf8 { w + loc::width(loc::decode(p.number.ch, 0, true).0) } else { w+1 };
    }
    let used = (p.cols-1)*p.sep_width + if p.merge { p.number_width } else { 0 };
    p.column = p.width.saturating_sub(used) / p.cols;
    if p.column == 0 { die(1, &[b"page width too narrow"]); }
    // GNU's multibyte decoder can carry an incomplete character between cells
    // when the number alone fills the available column.
    if p.utf8 && p.truncate && !p.merge && p.number_width >= p.column { cli::original(args); }
    if p.length <= 10 { p.omit = true; p.retain = true; }
    p.rows = if p.omit { p.length } else { p.length - 10 };
    if p.double { p.rows = (p.rows / 2).max(1); }
    p.first = p.first.max(1);
    if p.cols > 4096 || [p.length,p.width,p.margin,p.input.width,p.output.width,p.number.width].iter().any(|&n| n > 1<<20) { cli::original(args); }
    if !p.omit && date_parts(p.date).map(|d| d.width).sum::<usize>() > 1<<20 { cli::original(args); }
    let mut out = Out::new();
    let (mut status, mut stdin) = (0, None);
    for group in files.chunks(if p.merge { files.len() } else { 1 }) {
        status |= p.print(group, &mut stdin, &mut out);
    }
    out.flush();
    if let Some(mut s) = stdin { s.restore(); }
    status
}

// Repeated "-" operands share the bytes, but each column can end or pause independently.
struct Stream { records: Records, pending: Vec<u8>, after_ff: bool }
struct Source { name: Arg, fd: i32, stream: usize, eof: bool, held: bool }
impl Stream {
    fn new(limited_stdin: bool) -> Self {
        // A pipe cannot give back a larger read-ahead than GNU's stdio buffer.
        let records = Records::with_size(if limited_stdin { 4096 } else { SIZE });
        Self { records, pending: vec![], after_ff: false }
    }
    // Leave redirected standard input at the next page for subsequent commands.
    fn restore(&mut self) {
        let r = &mut self.records;
        if self.after_ff && r.ready(0) == Ok(true) && r.buf.0[r.at] == b'\n' {
            r.at += 1;
        }
        let unread = r.buf.0.len() - r.at;
        if unread != 0 { unsafe { sys::lseek(0, -(unread as i64), 1); } }
    }
}

struct Cell { start: usize, end: usize, number: i32, visible: bool, missing: bool, align: bool }
#[derive(Default)]
struct Batch { cells: Vec<Cell>, text: Vec<u8>, renumber: bool, partial: bool }

// The multibyte reader collects bytes up to and including the byte that
// reveals an invalid sequence. A zero length asks for another byte.
fn character(s: &[u8], i: usize, utf8: bool) -> (u32, usize) {
    let (c, n) = loc::decode(s, i, utf8);
    if n == 1 && utf8 && (0xc2..=0xf4).contains(&s[i]) {
        let e = core::str::from_utf8(&s[i..(i+4).min(s.len())]).unwrap_err();
        return (c, e.error_len().map_or(0, |n| n+1));
    }
    (c, n)
}

fn complete(s: &[u8]) -> usize {
    if s.last().is_none_or(|&b| b < 128) { return s.len(); }
    let mut i = s.len();
    while i > 0 && s[i-1] >= 128 { i -= 1; }
    while i < s.len() {
        let n = character(s, i, true).1;
        if n == 0 { break; }
        i += n;
    }
    i
}

impl Source {
    fn remainder(&mut self, input: &mut Stream, text: &mut Vec<u8>, mut row: Option<Row>) -> Result<(), i32> {
        let (mut col, mut first, mut last) = (0, true, false);
        loop {
            if let Some(r) = &mut row {
                let n = if r.p.utf8 { complete(text) } else { text.len() };
                if last { input.pending.extend_from_slice(&text[n..]); }
                if r.p.raw() {
                    if first { r.flush(); }
                    col = r.raw(&text[..n], col);
                } else {
                    let done;
                    (col, done) = r.fragment(&text[..n], col, first);
                    if (done || last) && !r.p.output.enabled { r.flush(); }
                    if done { row = None; }
                }
                text.drain(..n);
                first = false;
            }
            if last { break; }
            let Some(t) = input.records.take::<true>(self.fd, b'\n', SIZE)? else {
                self.eof = true;
                last = true;
                continue;
            };
            let part = match t.last() {
                Some(12) => { self.held = true; input.after_ff = true; &t[..t.len()-1] }
                Some(b'\n') => no_lf(t),
                _ => { self.eof = t.len() != SIZE; t }
            };
            if row.is_some() { text.extend_from_slice(part); }
            last = self.eof || part.len() != t.len();
        }
        Ok(())
    }
    fn take(&mut self, input: &mut Stream, b: &mut Batch, p: &Layout, skip: bool, num: &mut i32, full: &mut bool) -> Result<bool, i32> {
        while !self.eof && !self.held {
            let limit = if p.cols == 1 && !p.merge { SIZE } else { usize::MAX };
            let Some(record) = input.records.take::<true>(self.fd, b'\n', limit)? else {
                self.eof = true;
                break;
            };
            if core::mem::take(&mut input.after_ff) && record == b"\n" { continue; }
            let full = core::mem::take(full);
            let text = match record.last() {
                Some(b'\n') => no_lf(record),
                Some(12) => {
                    input.after_ff = true;
                    if full && record.len() == 1 { continue; }
                    self.held = true;
                    if record.len() == 1 { break; }
                    &record[..record.len()-1]
                }
                _ => { b.partial = record.len() == limit; self.eof = !b.partial; record }
            };
            let start = b.text.len();
            let visible = skip || p.visible(text);
            if !visible && (self.eof || self.held) && !p.merge && !p.across && p.cols > 1 { break; }
            if !skip && visible {
                if !input.pending.is_empty() {
                    b.text.extend_from_slice(&input.pending);
                    input.pending.clear();
                }
                b.text.extend_from_slice(text);
                if p.utf8 && !b.partial && b.text.len() != start && b.text.last().unwrap() >= &128 {
                    let end = start + complete(&b.text[start..]);
                    input.pending.extend_from_slice(&b.text[end..]);
                    b.text.truncate(end);
                }
            }
            let missing = p.merge && self.eof && !visible;
            b.cells.push(Cell { start, end: b.text.len(), number: *num, visible, missing, align: false });
            if !p.merge && visible && (!skip || p.start.is_none()) { *num = num.wrapping_add(1); }
            return Ok(true);
        }
        Ok(false)
    }
}

fn width(s: &[u8], utf8: bool) -> usize {
    let (mut i, mut w) = (0, 0);
    while i < s.len() {
        let (c, k) = loc::decode(s, i, utf8);
        w += if c < 128 || utf8 { loc::width(c) } else { 1 };
        i += k;
    }
    w
}

// GNU date fields that extend strftime: fractional seconds, quarters and zone offsets.
struct DatePart { text: Arg, code: u8, pad: u8, width: usize, colons: usize }
fn date_parts(mut s: Arg) -> impl Iterator<Item=DatePart> {
    core::iter::from_fn(move || {
        let &first = s.first()?;
        let (mut code, mut pad, mut width, mut colons) = (0, 0, 0usize, 0);
        let n = if first == b'%' {
            let mut k = 1;
            while let Some(&c @ (b'0' | b'_' | b'-' | b'^' | b'#' | b'+')) = s.get(k) {
                if c != b'^' && c != b'#' { pad = c; }
                k += 1;
            }
            while let Some(&c @ b'0'..=b'9') = s.get(k) {
                width = (width*10 + (c-b'0') as usize).min(1<<21);
                k += 1;
            }
            let era = s.get(k) == Some(&b'E');
            k += (era || s.get(k) == Some(&b'O')) as usize;
            while s.get(k) == Some(&b':') { colons += 1; k += 1; }
            if let Some(&c) = s.get(k) {
                if colons <= 3 && (colons == 0 || c == b'z') && !(era && c == b'N') { code = c; }
                k += 1;
            }
            k
        } else { rt::memchr(s, b'%').unwrap_or(s.len()) };
        let text;
        (text, s) = s.split_at(n);
        Some(DatePart { text, code, pad, width, colons })
    })
}

fn stamp(format: Arg, sec: i64, ns: i64, out: &mut Vec<u8>) {
    let t = bare::time::local(sec);
    for DatePart { text, code, pad, width, colons } in date_parts(format) {
        match code {
            b'N' => {
                let width = if width == 0 { 9 } else { width };
                let buf = format!("{ns:09}");
                let mut n = width.min(9);
                let digits = buf.as_bytes();
                while n > 1 && digits[n-1] == b'0' { n -= 1; }
                out.extend_from_slice(&digits[..n]);
                if pad != b'-' { out.resize(out.len()+width-n, if pad == b'_' { b' ' } else { b'0' }); }
            }
            b'q' | b'z' => {
                let mut d = [0;20];
                let offset = t.gmtoff.unsigned_abs();
                let (h,m,s) = (offset/3600, offset/60%60, offset%60);
                let zone = code == b'z';
                let tail = match colons {
                    1 => 3, 2 => 6, 3 if s != 0 => 6, 3 if m != 0 => 3, 3 => 0, _ => 0,
                };
                let n = if !zone { (t.mon/3+1) as u64 } else if colons == 0 { h*100+m } else { h };
                let width = if width != 0 { width } else if !zone { 1 } else if colons == 0 { 5 } else { 3+tail };
                let val = digits(n, &mut d);
                let fill = if pad == b'-' { 0 } else { width.saturating_sub(zone as usize + val.len() + tail) };
                if pad == b'_' { out.resize(out.len()+fill, b' '); }
                if zone { out.push(if t.gmtoff < 0 { b'-' } else { b'+' }); }
                if pad != b'_' { out.resize(out.len()+fill, b'0'); }
                out.extend_from_slice(val);
                for &x in &[m,s][..tail/3] { out.extend_from_slice(&[b':', b'0'+(x/10) as u8, b'0'+(x%10) as u8]); }
            }
            _ if text[0] == b'%' => bare::time::strftime(text, &t, loc::cur(2).iso, out),
            _ => out.extend_from_slice(text),
        }
    }
}

struct Header { date: Vec<u8>, name: Arg, used: usize }
impl Header {
    fn new(p: &Layout, first: &Source) -> Self {
        let mut date = vec![];
        let mut name = b"" as Arg;
        if !p.omit {
            let regular = !p.merge && first.name != b"-";
            name = p.header.unwrap_or(if regular { first.name } else { b"" });
            let (sec, ns) = if let Some(st) = regular.then(|| sys::do_fstat(first.fd)).flatten() {
                (st.mtime, st.mtimensec)
            } else { let t = sys::now(0); (t.sec, t.nsec) };
            stamp(p.date, sec, ns, &mut date);
        }
        let used = width(&date, p.utf8) + width(name, p.utf8) + 5;
        Self { date, name, used }
    }
    fn print(&self, p: &Layout, page: u64, out: &mut Out) {
        let mut d = [0; 20];
        let n = digits(page, &mut d);
        let gap = p.width.saturating_sub(self.used + n.len()).max(2);
        let mut row = Row::new(p, out);
        row.flush();
        out.put(b"\n\n");
        pad(out, p.margin, b' ');
        out.put(&self.date);
        pad(out, gap/2, b' ');
        out.put(self.name);
        pad(out, gap-gap/2, b' ');
        out.put(b"Page ");
        out.put(n);
        out.put(b"\n\n\n");
    }
}

impl Layout {
    fn print(&self, files: &[Arg], stdin: &mut Option<Stream>, out: &mut Out) -> i32 {
        let (mut sources, mut streams, mut shared, mut status) = (vec![], vec![], None, 0);
        for &name in files {
            match open(name) {
                Ok(fd) => {
                    let stream = if fd == 0 { *shared.get_or_insert(streams.len()) } else { streams.len() };
                    if stream == streams.len() {
                        let saved = if fd == 0 { stdin.take() } else { None };
                        streams.push(saved.unwrap_or_else(|| Stream::new(fd == 0 && self.last < u64::MAX)));
                    }
                    sources.push(Source { name, fd, stream, eof: false, held: false });
                }
                Err(e) => {
                    status = 1;
                    if !self.quiet { say(&[&prefix(name), b": ", &sys::strerr(e)]); }
                }
            }
        }
        if sources.is_empty() { return status; }
        let head = Header::new(self, &sources[0]);
        let down = !self.merge && !self.across && self.cols > 1;
        let mut b = Batch::default();
        let mut num = self.start.unwrap_or(1);
        let mut page = 1;
        let mut saw_form = false;
        let mut full = vec![false; self.cols];
        loop {
            let skip = page < self.first;
            let (mut started, mut written) = (false, 0);
            for _ in 0..if down { 1 } else { self.rows } {
                b.text.clear();
                b.cells.clear();
                let mut any = false;
                b.renumber = false;
                b.partial = false;
                let last_open = if self.merge {
                    sources.iter().rposition(|s| !s.held && !s.eof).unwrap_or(0)
                } else { 0 };
                let count = if self.merge { sources.len() } else if down { self.cols*self.rows } else { self.cols };
                let mut active = false;
                let count_first = !sources[0].held && !sources[0].eof;
                for col in 0..count {
                    let s = &mut sources[if self.merge { col } else { 0 }];
                    let k = if !down { col } else if skip { col % self.cols } else { col / self.rows };
                    match s.take(&mut streams[s.stream], &mut b, self, skip, &mut num, &mut full[k]) {
                        Ok(true) => {
                            any = true;
                            active |= !s.eof && !s.held;
                            if self.merge && !skip && s.eof && b.cells.last().unwrap().visible && (active || col < last_open) {
                                b.cells.last_mut().unwrap().align = true;
                                b.renumber = col == 0 || b.renumber;
                            }
                        }
                        Ok(false) if self.merge => b.cells.push(Cell { start: 0, end: 0, number: num, visible: false, missing: true, align: false }),
                        Ok(false) => break,
                        Err(e) => {
                            if self.merge && !skip && any {
                                if !started && !self.omit && b.cells.iter().any(|c| c.visible) { head.print(self, page, out); }
                                self.row(&b, 0, false, out);
                            }
                            out.flush();
                            die(1, &[&input_name(s.name), b": ", &sys::strerr(e)]);
                        }
                    }
                }
                // Single-column output can start before a long line ends.
                if b.partial {
                    let row = (!skip && b.cells[0].visible).then(|| {
                        if !started && !self.omit { head.print(self, page, out); }
                        let mut row = Row::new(self, out);
                        if self.separated { row.flush(); }
                        if self.number.enabled { row.number(b.cells[0].number); }
                        row
                    });
                    if let Err(e) = sources[0].remainder(&mut streams[0], &mut b.text, row) {
                        out.flush();
                        die(1, &[&input_name(sources[0].name), b": ", &sys::strerr(e)]);
                    }
                }
                let open = sources.iter().any(|s| !s.eof && !s.held);
                let form = sources.iter().any(|s| s.held);
                if !any && !form {
                    if !skip && started && self.double && self.form && !self.omit { out.put(b"\n"); }
                    break;
                }
                if self.merge {
                    if !skip && !b.cells[0].visible {
                        if let Some(i) = b.cells.iter().position(|c| c.visible) {
                            if b.cells[..i].iter().any(|c| c.missing) {
                                for c in &mut b.cells[..i] { c.missing = true; }
                            }
                        }
                    }
                    let first = &b.cells[0];
                    let count = if skip { count_first && self.start.is_none() && (!sources[0].held || first.visible) }
                        else { first.visible || first.missing && b.cells.iter().any(|c| c.visible) };
                    if count { num = num.wrapping_add(1 + b.renumber as i32); }
                }
                if !skip {
                    if !down && (!form || any && !self.omit) && !b.cells.iter().any(|c| c.visible) {
                        if started && self.double && (open || !self.omit && self.form) { out.put(b"\n"); written += 1; }
                        if !open { break; }
                        continue;
                    }
                    if !b.partial && !started && !self.omit { head.print(self, page, out); }
                    if any {
                        if !down && (!self.merge || !open) {
                            while b.cells.len() > last_open && b.cells.last().is_some_and(|c| !c.visible) { b.cells.pop(); }
                        }
                        let rows = if down { b.cells.len().div_ceil(self.cols) } else { 1 };
                        for r in 0..rows {
                            if b.partial && b.cells[0].visible || !b.partial && self.row(&b, r, down, out) {
                                out.put(b"\n");
                                written += 1;
                                if self.double && (!self.omit || open || r+1 < rows) { out.put(b"\n"); written += 1; }
                            }
                        }
                    } else if started && !self.omit && self.form && self.double { out.put(b"\n"); }
                }
                started = true;
                if !open { break; }
            }
            let form = sources.iter().any(|s| s.held);
            if !skip && !down && started && self.double && !form && sources.iter().any(|s| !s.eof) {
                let padding = (2*self.rows).saturating_sub(written);
                pad(out, padding, b'\n');
                written += padding;
            }
            saw_form |= form;
            if started && !skip {
                if !self.omit {
                    if self.form {
                        if written == 0 { out.put(if self.double { b"\n\n" } else { b"\n" }); }
                        out.put(b"\x0c");
                    } else {
                        pad(out, (self.rows*(1+self.double as usize)+5).saturating_sub(written), b'\n');
                    }
                } else if form && self.retain { out.put(b"\x0c"); }
            }
            if sources.iter().all(|s| s.eof) {
                if skip && !(self.across && self.cols > 1 && saw_form) {
                    say(&[b"starting page number ", self.first.to_string().as_bytes(), b" exceeds page count ", page.to_string().as_bytes()]);
                }
                break;
            }
            if page >= self.last { break; }
            if self.merge {
                for (k, s) in sources.iter().enumerate() { full[k] = !s.held; }
            } else if !form { full.fill(true); }
            for s in &mut sources { s.held = false; }
            page += 1;
        }
        // +FIRST:LAST may leave more pages in the read buffer for the next "-".
        if let Some(i) = shared { *stdin = Some(streams.swap_remove(i)); }
        for s in sources { close(s.fd); }
        status
    }
}

impl Layout {
    fn raw(&self) -> bool { !self.truncate && !self.input.enabled && !self.output.enabled && !self.octal && !self.control }
    fn tab(&self, s: &[u8]) -> usize {
        if s.starts_with(self.input.ch) { self.input.width } else if s[0] == b'\t' { 8 } else { 0 }
    }
    fn visible(&self, text: &[u8]) -> bool {
        if !self.truncate || text.is_empty() { return true; }
        let tab = self.tab(text);
        if tab > 0 { return tab <= self.column; }
        let c = text[0];
        if c.is_ascii_control() || c >= 128 && !(self.utf8 && (0xc2..=0xf4).contains(&c)) {
            if self.octal || self.control && c >= 128 { return self.column >= 4; }
            if self.control { return self.column >= 2; }
        }
        true
    }
    fn row(&self, b: &Batch, r: usize, down: bool, out: &mut Out) -> bool {
        let mut line = Row::new(self, out);
        let n = b.cells.len();
        let (height, extra) = (n/self.cols, n%self.cols);
        let cols = if down { if r < height { self.cols } else { extra } } else { n };
        if !down && b.cells.iter().all(|c| !c.visible) { return false; }
        if self.separated && (down || b.cells[0].visible || b.cells[0].missing) { line.flush(); }
        for k in 0..cols {
            let c = &b.cells[if down { k*height + k.min(extra) + r } else { k }];
            if !down && !c.visible && !c.missing { continue; }
            if k != 0 {
                if self.truncate {
                    let target = self.margin + if self.merge { self.number_width } else { 0 }
                        + k*self.column + (k-1)*self.sep_width;
                    line.spaces = target as isize - line.pos as isize;
                }
                let mut chars = false;
                for &byte in self.sep {
                    if byte == b' ' { line.spaces += 1; }
                    else { line.flush(); line.out.buf.push(byte); chars = true; }
                }
                if chars { line.pos += self.sep_width; }
                line.flush();
            }
            if self.number.enabled && if self.merge { k == 0 } else { c.visible } { line.number(c.number); }
            let used = if c.visible { line.text(&b.text[c.start..c.end]) } else { 0 };
            if self.merge && !self.truncate && !c.visible && k == 0 && b.cells.get(1).is_some_and(|next| next.visible) {
                line.spaces = 0;
            }
            if c.align {
                if self.truncate && k > 0 || k == 0 && self.margin > 0 {
                    let target = if k == 0 { self.margin } else {
                        self.margin + self.number_width + k*self.column + (k-1)*self.sep_width
                    };
                    line.spaces = target as isize - line.pos as isize;
                }
                line.flush();
                if k == 0 && self.number.enabled { line.number(c.number.wrapping_add(1)); }
            }
            if down && line.spaces == 0 {
                line.pos = used + if self.truncate { self.margin+k*(self.column+self.sep_width) }
                    else if k == 0 { self.margin } else { 0 };
            }
        }
        if !self.output.enabled { line.flush(); }
        true
    }
}

/// Track white space separately until a printable character fixes its extent.
struct Row<'a> { p: &'a Layout, out: &'a mut Out, pos: usize, spaces: isize }
impl<'a> Row<'a> {
    fn new(p: &'a Layout, out: &'a mut Out) -> Self { Self { p, out, pos: 0, spaces: p.margin as isize } }
    fn flush(&mut self) {
        if self.spaces <= 0 { return; }
        let mut n = core::mem::take(&mut self.spaces) as usize;
        let tab = &self.p.output;
        if tab.enabled {
            while n > 1 {
                let w = tab.width - self.pos % tab.width;
                if w > n { break; }
                self.out.put(tab.ch);
                self.pos += w;
                n -= w;
            }
        }
        pad(self.out, n, b' ');
        self.pos += n;
    }
    fn number(&mut self, n: i32) {
        let f = &self.p.number;
        let mut d = [0; 20];
        let s = digits(n.unsigned_abs() as u64, &mut d);
        let neg = (n < 0 && f.width > s.len()) as usize;
        self.spaces += f.width.saturating_sub(s.len()+neg) as isize;
        self.flush();
        if neg != 0 { self.out.buf.push(b'-'); }
        self.out.put(&s[s.len().saturating_sub(f.width)..]);
        self.pos += neg + s.len().min(f.width);
        if f.ch == b"\t" {
            if self.p.cols > 1 { self.spaces += (self.p.number_width-f.width) as isize; }
            else {
                self.out.buf.push(b'\t');
                let w = self.p.output.width;
                self.pos += w - self.pos%w;
            }
        } else if f.ch == b" " { self.spaces += 1; }
        else {
            self.out.put(f.ch);
            if f.ch == b"\x08" { self.pos -= 1; }
            else if self.p.utf8 || !f.ch[0].is_ascii_control() { self.pos += self.p.number_width-f.width; }
        }
    }
    fn raw(&mut self, s: &[u8], mut col: usize) -> usize {
        let (mut start, mut at) = (0, 0);
        while at < s.len() {
            let (c, n) = character(s, at, self.p.utf8);
            match c {
                8 if col == 0 => { emit(self.out, &s[start..at]); start = at+1; }
                8 => col -= 1,
                9 => col = (col | 7)+1,
                128.. if n == 1 || (0xdc80..0xdd00).contains(&c) => col += self.p.utf8 as usize,
                _ => col += loc::width(c),
            }
            at += n;
        }
        emit(self.out, &s[start..]);
        col
    }
    fn text(&mut self, s: &[u8]) -> usize {
        if self.p.raw() {
            self.flush();
            if rt::memchr(s, 8).is_some() { return self.raw(s, 0); }
            emit(self.out, s);
            return 0;
        }
        self.fragment(s, 0, true).0
    }
    fn fragment(&mut self, s: &[u8], mut col: usize, first: bool) -> (usize, bool) {
        let p = self.p;
        if first && s.is_empty() && p.truncate && !p.merge { return (p.number_width, false); }
        let mut at = 0;
        while at < s.len() {
            let byte = s[at];
            // The number follows the first input byte in pr's column count.
            let number = if first && at == 0 && p.truncate && !p.merge { p.number_width } else { 0 };
            let plain = |b: u8| (33..127).contains(&b) && b != p.input.ch[0];
            if plain(byte) {
                let room = if !p.truncate { s.len() } else if number != 0 { p.column.saturating_sub(number).max(1) }
                    else { p.column.saturating_sub(col) };
                if room == 0 { return (col, true); }
                let mut end = at+1;
                while end < s.len().min(at+room) && plain(s[end]) { end += 1; }
                self.flush();
                emit(self.out, &s[at..end]);
                self.pos += end-at;
                col += end-at+number;
                at = end;
                continue;
            }
            let (c, k) = character(s, at, p.utf8);
            let raw = &s[at..at+k];
            let mut part = &raw[..];
            let tab = p.tab(raw);
            let mut escaped = [0; 16];
            let mut blanks = 0;
            let w = if tab > 0 {
                let columns = tab - col%tab;
                if p.input.enabled { blanks = columns; part = b""; }
                columns
            } else {
                let invalid = c >= 128 && k == 1 || (0xdc80..0xdd00).contains(&c);
                let w = if invalid { p.utf8 as usize } else { loc::width(c) };
                if (invalid || w == 0) && (p.control || p.octal) {
                    if byte < 128 && !p.octal {
                        escaped[..2].copy_from_slice(&[b'^', byte ^ 64]);
                        part = &escaped[..2];
                    } else {
                        for (&b, t) in raw.iter().zip(escaped.chunks_exact_mut(4)) {
                            t.copy_from_slice(&[b'\\', b'0'+(b>>6), b'0'+(b>>3&7), b'0'+(b&7)]);
                        }
                        part = &escaped[..4*k];
                    }
                    part.len()
                } else if byte == 8 {
                    if col == 0 { part = b""; }
                    else { col -= 1; }
                    0
                } else {
                    if byte == b' ' { blanks = 1; part = b""; }
                    w
                }
            };
            if k > 1 { col += number; }
            if p.truncate && col+w > p.column { return (col, true); }
            col += w;
            if k == 1 { col += number; }
            if !part.is_empty() {
                self.flush();
                self.out.put(part);
                if part == b"\x08" { self.pos = self.pos.saturating_sub(1); }
                else if tab == 0 { self.pos += w; }
            }
            self.spaces += blanks as isize;
            at += k;
        }
        (col, false)
    }
}
