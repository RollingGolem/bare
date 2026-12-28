use super::*;

const LONG: &[Long] = &[
    Long("bytes", l(b'b'), 1), Long("lines", l(b'l'), 1), Long("line-bytes", l(b'C'), 1), Long("number", l(b'n'), 1),
    Long("elide-empty-files", l(b'e'), 0), Long("unbuffered", l(b'u'), 0), Long("suffix-length", l(b'a'), 1),
    Long("additional-suffix", 0, 1), Long("numeric-suffixes", l(b'd'), 2), Long("hex-suffixes", l(b'x'), 2),
    Long("filter", 1, 1), Long("verbose", 2, 0), Long("separator", l(b't'), 1), Long("-io-blksize", 3, 1), HELP, VERSION,
];
const HEX: &[u8] = b"0123456789abcdef";
const ALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyz";

fn units(v: &[u8], size: bool) -> Option<u64> {
    let t = v.trim_ascii_start();
    let s = t.strip_prefix(b"+").unwrap_or(t);
    if s.is_empty() || (!size || t != v || s.len() != t.len()) && !s[0].is_ascii_digit() { return None; }
    if !size && !s.iter().all(u8::is_ascii_digit) { return None; }
    number(s)
}

fn count(v: &[u8], what: &[u8], size: bool) -> usize {
    if let Some(n) = units(v, size).filter(|&n| n != 0) { return n.min(i64::MAX as u64) as usize; }
    let t = v.trim_ascii_start();
    let digits = match t { [b'+' | b'-', rest @ ..] => rest, _ => t };
    let n = digits.iter().take_while(|c| c.is_ascii_digit()).count();
    let overflow = n != 0 && core::str::from_utf8(&t[..t.len()-digits.len()+n]).unwrap().parse::<i64>().is_err();
    invalid(what, v, if overflow { RANGE } else { b"" })
}

fn block_size(v: &[u8]) -> usize {
    let why = match units(v, true) {
        Some(0) => RANGE,
        Some(n) if n < isize::MAX as u64 => return n as usize,
        Some(_) => LARGE,
        None => b"" as &[u8],
    };
    invalid(b"IO block size", v, why)
}

fn chunks(v: &[u8]) -> (u8, usize, usize) {
    let (how, v) = match v.trim_ascii_start() { [c @ (b'l' | b'r'), b'/', r @ ..] => (*c, r), other => (b'n', other) };
    let (k, n) = match rt::memchr(v, b'/') {
        Some(i) => {
            let s = v[..i].trim_ascii_start();
            let digits = match s { [b'-' | b'+', t @ ..] => t, _ => s };
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) { invalid(b"number of chunks", v, b""); }
            if core::str::from_utf8(s).unwrap().parse::<i64>().is_err() { invalid(b"number of chunks", v, RANGE); }
            (Some(&v[..i]), &v[i+1..])
        }
        None => (None, v),
    };
    let n = count(n, b"number of chunks", false);
    let k = k.map_or(0, |s| decimal(s).filter(|&k| k > 0 && k <= n as u64).unwrap_or_else(|| invalid(b"chunk number", s, b"")) as usize);
    (if how == b'l' { b'L' } else { how }, n, k)
}

pub(super) fn run(args: Args) -> i32 {
    let mut block = 256 << 10;
    let mut o = Options::new(args, b"ablCnt", b"", LONG, usage1);
    let (mut mode, mut amount, mut which) = (0, 1000usize, 0);
    let (mut alphabet, mut from, mut extra_suffix, mut width): (Arg, Option<Arg>, Arg, usize) = (ALPHA, None, b"", 0);
    let (mut verbose, mut elide, mut now, mut filter, mut sep) = (false, false, false, false, None);
    while let Some((code, arg)) = o.next() {
        if code >= 256 { cli::original(args); }
        let (c, v) = (code as u8, arg.unwrap_or_default());
        if matches!(c, b'b' | b'C' | b'l' | b'n' | b'0'..=b'9') && mode != 0 && !(mode == b'#' && c.is_ascii_digit()) { bad(&[b"cannot split in more than one way"]); }
        match c {
            b'0'..=b'9' => {
                if mode != b'#' || o.fresh { amount = 0; }
                mode = b'#';
                amount = amount.saturating_mul(10).saturating_add((c-b'0') as usize);
            }
            b'b' | b'C' | b'l' => {
                mode = c;
                amount = count(v, if c == b'b' { b"number of bytes" } else { b"number of lines" }, c != b'l');
            }
            b'n' => (mode, amount, which) = chunks(v),
            b'e' => elide = true, b'u' => now = true,
            b'a' => width = field_width(v, b"suffix length", i64::MAX),
            b'd' | b'x' => {
                alphabet = if c == b'd' { DIGITS } else { HEX };
                if let Some(s) = arg {
                    if !s.iter().all(|b| alphabet.contains(b)) { bad(&[&quoted(s), b": invalid start value for ", if c == b'd' { b"numerical" } else { b"hexadecimal" }, b" suffix"]); }
                    from = Some(&s[s.iter().take_while(|&&c| c == b'0').count()..]);
                }
            }
            b't' => {
                let ch = match v { [ch] => *ch, b"\\0" => 0, b"" => die(1, &[b"empty record separator"]), _ => die(1, &[b"multi-character separator ", &quoted(v)]) };
                if sep.replace(ch).is_some_and(|old| old != ch) { die(1, &[b"multiple separator characters specified"]); }
            }
            0 => {
                if v.contains(&b'/') { bad(&[b"invalid suffix ", &quoted(v), b", contains directory separator"]); }
                extra_suffix = v;
            }
            1 => filter = true,
            2 => verbose = true,
            3 => block = block_size(v),
            _ => o.invalid(code),
        }
    }
    if amount == 0 { bad(&[b"invalid number of lines: ", &quoted(b"0")]); }
    if o.free.len() > 2 { extra(o.free[2]); }
    if filter && which != 0 { bad(&[b"--filter does not process a chunk extracted to standard output"]); }
    let numbered = matches!(mode, b'n' | b'L' | b'r');
    let auto = !numbered && width == 0 && from.is_none();
    let from = from.unwrap_or_default();
    if filter || block > 1 << 22 || width > 1 << 16 || from.iter().any(u8::is_ascii_alphabetic) { cli::original(args); }
    if mode == b'r' && which == 0 {
        let mut lim = [0; 2];
        if amount > 4096 || unsafe { sys::getrlimit(7, &mut lim) } != 0 || lim[0] < (amount + 8) as u64 { cli::original(args); }
    }
    let base = alphabet.len();
    let start = from.iter().fold(0usize, |n, c| n.saturating_mul(base).saturating_add((c-b'0') as usize));
    if numbered {
        let offset = decimal(from).unwrap_or(0) as usize;
        let max = (amount-1).saturating_add(if offset < amount { offset } else { 0 }).min(isize::MAX as usize);
        let need = max.max(1).ilog(base) as usize + 1;
        if width == 0 { width = 2.max(need); }
        else if width < need { die(1, &[b"the suffix length needs to be at least ", &digits(need as u64, &mut [0;20])]); }
    }
    if width == 0 { width = 2; }
    if from.len() > width { bad(&[b"numerical suffix start value is too large for the suffix length"]); }
    let mut suffix = vec![alphabet[0]; width];
    suffix[width-from.len()..].copy_from_slice(from);
    let input = o.free.first().copied().unwrap_or(b"-");
    let fd = open(input).unwrap_or_else(|e| die(1, &[b"cannot open ", &named(input), b" for reading: ", &sys::strerr(e)]));
    if mode == b'r' && which == 0 && start.saturating_add(amount) > base.saturating_pow(width as u32) {
        die(1, &[b"output file suffixes exhausted"]);
    }
    let mut files = Names { prefix: o.free.get(1).copied().unwrap_or(b"x"), alphabet, suffix, extra: extra_suffix,
        auto, first: true, block, reports: verbose.then(Reports::default), input: sys::do_fstat(fd).map(|s| (s.dev, s.ino)) };
    let sep = sep.unwrap_or(b'\n');
    let r = match mode {
        b'r' => round_robin(fd, &mut files, amount, which, sep, elide, now),
        b'L' | b'n' => partition(fd, input, &mut files, amount, which, (mode == b'L').then_some(sep), elide),
        b'C' => packed(fd, &mut files, amount, sep),
        _ => fixed(fd, &mut files, amount, (mode != b'b').then_some(sep)),
    };
    close(fd);
    if let Some(reports) = files.reports { reports.finish(); }
    if let Err(e) = r { die(1, &[&prefix(input), b": ", &sys::strerr(e)]); }
    0
}

struct Names {
    prefix: Arg, alphabet: Arg, suffix: Vec<u8>, extra: Arg, auto: bool, first: bool, reports: Option<Reports>,
    input: Option<(u64, u64)>, block: usize,
}

impl Names {
    fn advance(&mut self) {
        let alpha = self.alphabet;
        for i in (0..self.suffix.len()).rev() {
            let k = alpha.iter().position(|c| *c == self.suffix[i]).unwrap() + 1;
            if k < alpha.len() {
                self.suffix[i] = alpha[k];
                if self.auto && k+1 == alpha.len() && i == (self.suffix.len()-2)/2 { self.suffix.extend([alpha[0]; 2]); }
                return;
            }
            self.suffix[i] = alpha[0];
        }
        die(1, &[b"output file suffixes exhausted"]);
    }
    fn create(&mut self) -> Part {
        if !core::mem::take(&mut self.first) { self.advance(); }
        let name = [self.prefix, &self.suffix, self.extra].concat();
        if let Some(reports) = &mut self.reports { reports.send(&[&b"creating file "[..], &named(&name), b"\n"].concat()); }
        let path = sys::cstr(&name);
        let flags = sys::O_CREAT | sys::O_CLOEXEC | sys::O_WRONLY;
        let mut fd = unsafe { sys::open(path.as_ptr(), flags | sys::O_EXCL, 0o666) };
        if fd < 0 && sys::errno() == 17 {
            // Check the opened inode before truncating, even through links.
            fd = unsafe { sys::open(path.as_ptr(), flags, 0o666) };
            if fd >= 0 {
                let s = sys::do_fstat(fd).unwrap_or_else(|| file_error(&name, sys::errno()));
                if self.input == Some((s.dev, s.ino)) { die(1, &[&named(&name), b" would overwrite input; aborting"]); }
                if s.mode & sys::S_IFMT == sys::S_IFREG {
                    let r = unsafe { rt::call(77, fd as usize, 0, 0, 0, 0, 0) }; // ftruncate
                    if r != 0 { file_error(&name, -r as i32); }
                }
            }
        }
        if fd < 0 { file_error(&name, sys::errno()); }
        Part { fd, name, buf: vec![] }
    }
}

fn file_error(f: &[u8], e: i32) -> ! { die(1, &[&prefix(f), b": ", &sys::strerr(e)]) }

struct Part { fd: i32, name: Vec<u8>, buf: Vec<u8> }
impl Part {
    fn stdout(bytes: bool) -> Self { Self { fd: 1, name: if bytes { vec![b'-'] } else { vec![] }, buf: vec![] } }
    fn write(&self, t: &[u8]) {
        if self.name.is_empty() { cli::write(t); }
        else if let Err(e) = sys::write_all(self.fd, t) { file_error(&self.name, e); }
    }
    fn add(&mut self, t: &[u8]) {
        if self.buf.len() + t.len() >= 8192 { self.write(&self.buf); self.buf.clear(); }
        if t.len() >= 8192 { self.write(t); } else { self.buf.extend_from_slice(t); }
    }
    fn close(self) -> Result<(), (Vec<u8>, i32)> {
        let mut r = sys::write_all(self.fd, &self.buf);
        if unsafe { sys::close(self.fd) } < 0 && r.is_ok() { r = Err(sys::errno()); }
        r.map_err(|e| (self.name, e))
    }
    fn finish(self) { self.close().unwrap_or_else(|(name, e)| file_error(&name, e)); }
}

fn fixed(fd: i32, files: &mut Names, n: usize, sep: Option<u8>) -> Result<(), i32> {
    let (mut buf, mut left, mut part) = (Buf::new(files.block), n, None::<Part>);
    loop {
        let mut t = buf.fill(fd, files.block)?;
        if t.is_empty() { break; }
        while !t.is_empty() {
            let end = if let Some(sep) = sep { through(t, sep, &mut left) }
                else { let len = t.len().min(left); left -= len; len };
            part.get_or_insert_with(|| files.create()).write(&t[..end]);
            if left == 0 { part.take().unwrap().finish(); left = n; }
            t = &t[end..];
        }
    }
    if let Some(p) = part { p.finish(); }
    Ok(())
}

fn packed(fd: i32, files: &mut Names, n: usize, sep: u8) -> Result<(), i32> {
    let (mut input, mut left, mut part) = (Records::with_size(files.block), n, None::<Part>);
    while let Some(t) = input.limited(fd, sep, n)? {
        if part.is_some() && (t.len() > left || t.len() == left && t.last() != Some(&sep)) {
            part.take().unwrap().finish();
            left = n;
        }
        part.get_or_insert_with(|| files.create()).add(t);
        left -= t.len();
        if left == 0 { part.take().unwrap().finish(); left = n; }
    }
    if let Some(p) = part { p.finish(); }
    Ok(())
}

fn round_robin(fd: i32, files: &mut Names, n: usize, which: usize, sep: u8, elide: bool, now: bool) -> Result<(), i32> {
    let (mut parts, mut stdout) = (vec![], Out::new());
    let (mut at, mut buf) = (0, Buf::new(files.block));
    loop {
        let mut t = buf.fill(fd, files.block)?;
        if t.is_empty() { break; }
        while !t.is_empty() {
            let end = rt::memchr(t, sep);
            let len = end.map_or(t.len(), |k| k+1);
            if which == 0 {
                if at == parts.len() { parts.push(files.create()); }
                let p = &mut parts[at];
                if now { p.write(&t[..len]); } else { p.add(&t[..len]); }
            } else if which == at+1 {
                if now { cli::write(&t[..len]); } else { stdout.put(&t[..len]); }
            }
            if end.is_some() { at += 1; if at == n { at = 0; } }
            t = &t[len..];
        }
    }
    stdout.flush();
    let used = parts.len();
    let mut closed = Ok(());
    for p in parts { closed = closed.and(p.close()); }
    if let Err((name, e)) = closed { file_error(&name, e); }
    if which == 0 && !elide { for _ in used..n { files.create().finish(); } }
    Ok(())
}

struct Reader { fd: i32, buf: Buf, at: usize, pos: usize, size: usize, sep: Option<u8> }
impl Reader {
    /// An aligned chunk owns every complete record whose first byte is in the chunk.
    fn through(&mut self, end: usize, part: Option<&Part>) -> Result<(), i32> {
        if self.pos >= end { return Ok(()); }
        while self.pos < self.size {
            if self.at == self.buf.0.len() {
                self.at = 0;
                if self.buf.fill(self.fd, self.size - self.pos)?.is_empty() { self.pos = self.size; break; }
            }
            let t = &self.buf.0[self.at..];
            let n = end.saturating_sub(self.pos);
            let cut = if n > t.len() { None }
                else if let Some(sep) = self.sep {
                    if n > 0 && t[n-1] == sep { Some(n) } else { rt::memchr(&t[n..], sep).map(|k| k+n+1) }
                } else { Some(n) };
            let len = cut.unwrap_or(t.len());
            if let Some(p) = part { p.write(&t[..len]); }
            self.at += len;
            self.pos += len;
            if cut.is_some() { break; }
        }
        Ok(())
    }
}

fn partition(fd: i32, input: &[u8], files: &mut Names, n: usize, which: usize, sep: Option<u8>, elide: bool) -> Result<(), i32> {
    let mut buf = Buf::new(files.block);
    let base = unsafe { sys::lseek(fd, 0, 1) };
    let regular = sys::do_fstat(fd).filter(|s| base >= 0 && s.mode & sys::S_IFMT == sys::S_IFREG && s.size > base)
        .map(|s| (s.size-base) as usize);
    let (src, size) = match spool(fd, &mut buf.0, files.block, regular) {
        Ok(Some(file)) => file,
        Ok(None) => (-1, buf.0.len()),
        Err(e) => die(1, &[&prefix(input), b": cannot determine file size: ", &sys::strerr(e)]),
    };
    let boundary = |k: usize| size/n * k + k.min(size%n);
    let start = boundary(which.saturating_sub(1));
    let pos = start.saturating_sub(sep.is_some() as usize);
    let at = if src < 0 || pos < buf.0.len() { pos } else {
        let origin = if src == fd { base } else { 0 };
        if unsafe { sys::lseek(src, origin + pos as i64, 0) } < 0 { return Err(sys::errno()); }
        buf.0.clear();
        0
    };
    let mut r = Reader { fd: src, buf, at, pos, size, sep };
    if which != 0 {
        r.through(start, None)?;
        r.through(boundary(which), Some(&Part::stdout(sep.is_none())))?;
    } else {
        for k in 1..=n {
            let end = boundary(k);
            if elide && r.pos == size { break; }
            if elide && r.pos >= end { continue; }
            let p = files.create();
            r.through(end, Some(&p))?;
            p.finish();
        }
    }
    if src >= 0 && src != fd { close(src); }
    Ok(())
}
