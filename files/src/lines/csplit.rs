use super::*;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::*};

const LONG: &[Long] = &[
    Long("digits", l(b'n'), 1), Long("quiet", l(b's'), 0), Long("silent", l(b's'), 0),
    Long("keep-files", l(b'k'), 0), Long("elide-empty-files", l(b'z'), 0), Long("prefix", l(b'f'), 1),
    Long("suffix-format", l(b'b'), 1), Long("suppress-matched", 0, 0), HELP, VERSION,
];

enum Cut { Line(u64), Pattern(Box<Regex>, i64) }
struct Rule { arg: Arg, cut: Cut, repeat: Option<u64> }
impl Rule {
    fn parse(mut specs: Args, mut patterns: impl Iterator<Item = Result<Box<Regex>, &'static str>>) -> Vec<Self> {
        let (mut rules, mut last) = (vec![], 0);
        while let Some((&arg, rest)) = specs.split_first() {
            specs = rest;
            let cut = if matches!(arg.first(), Some(b'/' | b'%')) {
                let k = rt::memrchr(arg, arg[0]).unwrap();
                if k == 0 { die(1, &[arg, b": closing delimiter '", &arg[..1], b"' missing"]); }
                let re = patterns.next().unwrap().unwrap_or_else(|e| die(1, &[&quoted(arg), b": invalid regular expression: ", e.as_bytes()]));
                let shift = if k+1 == arg.len() { 0 } else {
                    core::str::from_utf8(arg[k+1..].trim_ascii_start()).ok().and_then(|s| s.parse().ok())
                        .unwrap_or_else(|| die(1, &[&quoted(arg), b": integer expected after delimiter"]))
                };
                Cut::Pattern(re, shift)
            } else {
                let n = decimal(arg).unwrap_or_else(|| die(1, &[&quoted(arg), b": invalid pattern"]));
                if n == 0 { die(1, &[arg, b": line number must be greater than zero"]); }
                if n < last { die(1, &[b"line number ", &quoted(arg), b" is smaller than preceding line number, ", &digits(last, &mut [0;20])]); }
                if n == last { say(&[b"warning: line number ", &quoted(arg), b" is the same as preceding line number"]); }
                last = n;
                Cut::Line(n)
            };
            let repeat = if let Some(&r) = specs.first().filter(|s| s.starts_with(b"{")) {
                specs = &specs[1..];
                let Some(t) = r.strip_suffix(b"}") else { die(1, &[&quoted(r), b": '}' is required in repeat count"]); };
                if t == b"{*" { None } else {
                    Some(decimal(&t[1..]).unwrap_or_else(|| die(1, &[&quoted(t), b"}: integer required between '{' and '}'"])))
                }
            } else { Some(0) };
            rules.push(Self { arg, cut, repeat });
        }
        rules
    }
}

pub(super) fn run(args: Args) -> i32 {
    let mut o = Options::new(args, b"bfn", b"", LONG, usage1);
    let (mut prefix, mut fmt, mut width): (Arg, _, _) = (b"xx", None, 2);
    let (mut keep, mut quiet, mut elide, mut suppress) = (false, false, false, false);
    while let Some((c, v)) = option(&mut o, args) {
        match c {
            b'f' => prefix = v, b'b' => fmt = Some(v), b'n' => width = field_width(v, b"number", i32::MAX as i64),
            b'k' => keep = true, b'q' | b's' => quiet = true, b'z' => elide = true, 0 => suppress = true,
            _ => o.invalid(c as u32),
        }
    }
    let Some((&f, specs)) = o.free.split_first() else { bad(&[b"missing operand"]); };
    if specs.is_empty() { bad(&[b"missing operand after ", &quoted(f)]); }
    let names = Format::new(prefix, fmt, width);
    if names.space() > 4096 { cli::original(args); }
    // Decide every handoff before opening the input. Report open errors before pattern errors.
    let patterns: Vec<_> = specs.iter().filter_map(|s| {
        let &delim @ (b'/' | b'%') = s.first()? else { return None; };
        let end = rt::memrchr(&s[1..], delim)?;
        Some(basic(args, &s[1..1+end]).map(Box::new))
    }).collect();
    let fd = open(f).unwrap_or_else(|e| die(1, &[b"cannot open ", &named(f), b" for reading: ", &sys::strerr(e)]));
    let mut rules = Rule::parse(specs, patterns.into_iter());
    let mut input = Input { fd, records: Records::new(), pending: VecDeque::new(), spare: vec![], at: 1, search: 1 };
    let files = Files { names, count: AtomicUsize::new(0) };
    if !keep { files.listen(); }
    let mut out = Piece { files: &files, fd: -1, path: [0;4096], len: 0, bytes: 0, buf: vec![], sizes: (!quiet).then(Reports::default), elide };
    let r = input.split(&mut rules, &mut out, suppress);
    if let Err(e) = r { say(&[b"read error: ", &sys::strerr(e)]); }
    out.finish();
    close(fd);
    if r != Ok(true) && !keep { files.remove(); }
    ACTIVE.store(core::ptr::null_mut(), Release);
    if let Some(sizes) = out.sizes { sizes.finish(); }
    (r != Ok(true)) as i32
}

// Keep the look-behind required by a negative offset. A line can be emitted
// by a later rule even after an earlier one searched it.
struct Input {
    fd: i32, records: Records, pending: VecDeque<Vec<u8>>, spare: Vec<u8>, at: u64, search: u64,
}
impl Input {
    fn have(&mut self, k: usize) -> Result<bool, i32> {
        while self.pending.len() <= k {
            let Some(t) = self.records.next(self.fd, b'\n')? else { return Ok(false); };
            let mut v = core::mem::take(&mut self.spare);
            v.clear();
            v.extend_from_slice(t);
            self.pending.push_back(v);
        }
        Ok(true)
    }
    fn available(&mut self) -> Result<bool, i32> { self.have(self.search.saturating_sub(self.at) as usize) }
    fn take(&mut self, out: Option<&mut Piece>) {
        self.spare = self.pending.pop_front().unwrap();
        if let Some(p) = out { p.add(&self.spare); }
        self.at += 1;
    }
    fn through(&mut self, to: u64, out: &mut Piece) -> Result<bool, i32> {
        while self.at < to && !self.pending.is_empty() { self.take(Some(out)); }
        let mut partial = false;
        while self.at < to {
            if !self.records.ready(self.fd)? {
                self.at += partial as u64;
                return Ok(self.at == to);
            }
            let t = &self.records.buf.0[self.records.at..];
            let mut left = (to-self.at) as usize;
            let n = through(t, b'\n', &mut left);
            out.add(&t[..n]);
            partial = t[n-1] != b'\n';
            self.records.at += n;
            self.at = to-left as u64;
        }
        Ok(true)
    }
    fn split(&mut self, rules: &mut [Rule], out: &mut Piece, suppress: bool) -> Result<bool, i32> {
        for rule in rules {
            for rep in 0..=rule.repeat.unwrap_or(u64::MAX) {
                if rule.arg[0] != b'%' { out.start(); }
                match &mut rule.cut {
                    Cut::Line(n) => {
                        let target = n.saturating_mul(rep.saturating_add(1));
                        if suppress && !self.available()? || !self.through(target, out)? || !suppress && !self.available()? {
                            return failure(rule.arg, b"line number out of range", rep);
                        }
                    }
                    Cut::Pattern(re, shift) => {
                        let back = (-(*shift as i128)).max(0) as u64;
                        let mut i = self.at.max(self.search);
                        loop {
                            let k = (i-self.at) as usize;
                            if !self.have(k)? {
                                self.through(u64::MAX, out)?;
                                if rule.repeat.is_none() { return Ok(true); }
                                return failure(rule.arg, b"match not found", rep);
                            }
                            if re.find(no_lf(&self.pending[k]), 0).is_some() { break; }
                            i += 1;
                            while self.at < i.saturating_sub(back) { self.take(Some(out)); }
                        }
                        let target = i.saturating_add_signed(*shift);
                        if target < self.at || !self.through(target, out)? { return failure(rule.arg, b"line number out of range", 0); }
                        self.search = i.max(target) + 1;
                    }
                }
                if suppress && self.have(0)? { self.take(None); }
                out.finish();
            }
        }
        out.start();
        self.through(u64::MAX, out)?;
        Ok(true)
    }
}
fn failure(arg: &[u8], reason: &[u8], rep: u64) -> Result<bool, i32> {
    let s = if rep == 0 { vec![] } else { [&b" on repetition "[..], digits(rep, &mut [0;20])].concat() };
    say(&[&quoted(arg), b": ", reason, &s]);
    Ok(false)
}

// Only the single unsigned conversion allowed in a csplit suffix.
struct Format { front: Vec<u8>, end: Vec<u8>, width: usize, prec: Option<usize>, left: bool, zero: bool, alt: bool, group: bool, conv: u8 }
impl Format {
    fn new(prefix: &[u8], fmt: Option<Arg>, width: usize) -> Self {
        let mut f = Self { front: prefix.to_vec(), end: vec![], width, prec: None, left: false, zero: true, alt: false, group: false, conv: b'd' };
        let Some(s) = fmt else { return f; };
        let (mut i, mut seen) = (0, false);
        while i < s.len() {
            let c = s[i];
            i += 1;
            if c != b'%' || s.get(i) == Some(&b'%') {
                i += (c == b'%') as usize;
                if seen { f.end.push(c); } else { f.front.push(c); }
                continue;
            }
            if seen { die(1, &[b"too many % conversion specifications in suffix"]); }
            seen = true;
            f.zero = false;
            while let Some(&c) = s.get(i) {
                match c { b'#' => f.alt = true, b'0' => f.zero = true, b'-' => f.left = true, b'\'' => f.group = true, _ => break }
                i += 1;
            }
            let number = |i: &mut usize| {
                let mut n = 0;
                while *i < s.len() && s[*i].is_ascii_digit() { n = (n * 10 + (s[*i]-b'0') as usize).min(4096); *i += 1; }
                n
            };
            f.width = number(&mut i);
            if s.get(i) == Some(&b'.') { i += 1; f.prec = Some(number(&mut i)); }
            let Some(&c) = s.get(i) else { die(1, &[b"missing conversion specifier in suffix"]); };
            i += 1;
            let dec = matches!(c, b'u' | b'i' | b'd');
            if !dec && !matches!(c, b'x' | b'X' | b'o') {
                let x = if (32..127).contains(&c) { vec![c] } else { format!("\\{:03o}", c).into_bytes() };
                die(1, &[b"invalid conversion specifier in suffix: ", &x]);
            }
            if f.alt && dec || f.group && !dec { die(1, &[b"invalid flags in conversion specification: %", if dec { b"#" } else { b"'" }, &[c]]); }
            f.conv = c;
            f.group &= loc::cur(0).iso;
        }
        if !seen { die(1, &[b"missing % conversion specification in suffix"]); }
        f
    }

    fn space(&self) -> usize { self.front.len() + self.width.max(self.prec.unwrap_or(0)).max(32) + self.end.len() + 3 }
    fn name(&self, mut n: usize, path: &mut [u8]) -> usize {
        let base = match self.conv { b'x' | b'X' => 16, b'o' => 8, _ => 10 };
        let hex = self.alt && base == 16 && n != 0;
        let (mut num, mut k, mut count) = ([0;32], 32, 0);
        if n != 0 || self.prec != Some(0) {
            loop {
                if self.group && count != 0 && count % 3 == 0 { k -= 1; num[k] = b','; }
                k -= 1;
                let c = b"0123456789abcdef"[n % base];
                num[k] = if self.conv == b'X' { c.to_ascii_uppercase() } else { c };
                n /= base;
                count += 1;
                if n == 0 { break; }
            }
        }
        let mut zero = self.prec.unwrap_or(0).saturating_sub(32-k);
        if self.alt && base == 8 && num.get(k) != Some(&b'0') { zero = zero.max(1); }
        let mut spaces = self.width.saturating_sub(32-k + zero + 2 * hex as usize);
        if self.zero && !self.left && self.prec.is_none() { zero += spaces; spaces = 0; }
        let mut at = self.front.len();
        path[..at].copy_from_slice(&self.front);
        if !self.left { path[at..at+spaces].fill(b' '); at += spaces; }
        if hex { path[at..at+2].copy_from_slice(&[b'0', self.conv]); at += 2; }
        path[at..at+zero].fill(b'0'); at += zero;
        path[at..at+32-k].copy_from_slice(&num[k..]); at += 32-k;
        if self.left { path[at..at+spaces].fill(b' '); at += spaces; }
        path[at..at+self.end.len()].copy_from_slice(&self.end); at += self.end.len();
        path[at] = 0;
        at
    }
}

// An interrupt can reconstruct all names on the stack without allocating.
struct Files { names: Format, count: AtomicUsize }
static ACTIVE: AtomicPtr<Files> = AtomicPtr::new(core::ptr::null_mut());
extern "C" fn interrupted(sig: i32) {
    let p = ACTIVE.swap(core::ptr::null_mut(), AcqRel);
    if !p.is_null() { unsafe { &*p }.remove(); }
    sys::set_signal(sig, 0);
    unsafe { sys::kill(sys::getpid(), sig); }
}
fn unlink(path: &[u8]) -> isize { unsafe { rt::call(87, path.as_ptr() as usize, 0, 0, 0, 0, 0) } }
impl Files {
    fn listen(&self) {
        ACTIVE.store(core::ptr::from_ref(self).cast_mut(), Release);
        let act = sys::Sigaction { handler: interrupted as *const () as usize, flags: 0x4000000, restorer: rt::rt_sigreturn as *const () as usize, mask: !0 };
        for sig in [1,2,3,4,5,6,7,8,10,11,12,13,14,15,16,24,25,26,27,29,30,31] {
            if sys::get_signal(sig) != 1 { unsafe { sys::sigaction(sig, &act, core::ptr::null_mut()); } }
        }
    }
    fn remove(&self) {
        let mut path = [0;4096];
        for i in 0..self.count.load(Acquire) { self.names.name(i, &mut path); unlink(&path); }
    }
}

struct Piece<'a> {
    files: &'a Files, fd: i32, path: [u8;4096], len: usize, bytes: u64, buf: Vec<u8>, sizes: Option<Reports>, elide: bool,
}
impl Piece<'_> {
    fn fail(&self, e: i32) -> ! {
        say(&[&prefix(&self.path[..self.len]), b": ", &sys::strerr(e)]);
        if !ACTIVE.load(Acquire).is_null() { self.files.remove(); }
        cli::exit(1)
    }
    fn start(&mut self) {
        let n = self.files.count.load(Relaxed);
        self.len = self.files.names.name(n, &mut self.path);
        self.bytes = 0;
        // Do not expose a created file before its name is included in cleanup.
        let mut old = 0u64;
        unsafe {
            rt::call(14, 0, &!0u64 as *const _ as usize, &mut old as *mut _ as usize, 8, 0, 0);
            self.fd = sys::open(self.path.as_ptr(), sys::O_CREAT | sys::O_CLOEXEC | sys::O_WRONLY | sys::O_TRUNC, 0o666);
            if self.fd >= 0 { self.files.count.store(n+1, Release); }
            rt::call(14, 2, &old as *const _ as usize, 0, 8, 0, 0);
        }
        if self.fd < 0 { self.fail(sys::errno()); }
    }
    fn write(&self, t: &[u8]) { if let Err(e) = sys::write_all(self.fd, t) { self.fail(e); } }
    fn add(&mut self, t: &[u8]) {
        if self.fd < 0 { return; }
        self.bytes += t.len() as u64;
        if t.len() + self.buf.len() >= SIZE { self.write(&self.buf); self.buf.clear(); }
        if t.len() >= SIZE { self.write(t); } else { self.buf.extend_from_slice(t); }
    }
    fn finish(&mut self) {
        if self.fd < 0 { return; }
        self.write(&self.buf);
        self.buf.clear();
        if unsafe { sys::close(self.fd) } < 0 { self.fail(sys::errno()); }
        self.fd = -1;
        if self.elide && self.bytes == 0 {
            let r = unlink(&self.path);
            if r != 0 { self.fail(-r as i32); }
            self.files.count.fetch_sub(1, Release);
        } else if let Some(sizes) = &mut self.sizes {
            let mut d = [0;21];
            d[20] = b'\n';
            let n = digits(self.bytes, (&mut d[..20]).try_into().unwrap()).len();
            sizes.send(&d[20-n..]);
        }
    }
}
