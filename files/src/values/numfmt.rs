use super::{ext::Ext, format::{decimal, fill, fixed, grouped, grouping}, *};
use bare::num;
use crate::Buf;

#[derive(Clone, Copy, Default, PartialEq)]
enum Unit { #[default] None, Auto, Si, Iec, IecI }
#[derive(Clone, Copy, Default, PartialEq)]
enum Round { Up, Down, #[default] Away, Zero, Nearest }
#[derive(Clone, Copy, Default, PartialEq)]
enum Invalid { #[default] Abort, Fail, Warn, Ignore }
const UNITS: &[u8] = b"KMGTPEZYRQ";

#[derive(Default)]
struct Config {
    from: Unit, to: Unit, input: u64, output: u64, round: Round, invalid: Invalid,
    suffix: Word, unit_sep: Option<Word>, delim: Option<Word>, eol: u8,
    pad: i64, zero: usize, precision: Option<usize>, prefix: Word, tail: Word,
    commas: bool, group: bool, debug: bool, header: usize, fields: Vec<(usize, usize)>,
}

pub(super) fn run(args: &[Word]) -> i32 {
    const LONG: &[Long] = &[
        Long("from", 256, 1), Long("from-unit", 257, 1), Long("to", 258, 1), Long("to-unit", 259, 1),
        Long("round", 260, 1), Long("padding", 261, 1), Long("suffix", 262, 1), Long("unit-separator", 263, 1),
        Long("grouping", 264, 0), Long("delimiter", 100, 1), Long("field", 265, 1), Long("debug", 266, 0),
        Long("-debug", 267, 0), Long("header", 268, 2), Long("format", 269, 1), Long("invalid", 270, 1),
        Long("zero-terminated", 122, 0), Long("help", 271, 0), Long("version", 272, 0),
    ];
    let mut opts = Options::new(args, b"d", b"", LONG, usage1);
    let mut c = Config { input: 1, output: 1, eol: b'\n', ..Config::default() };
    let mut fmt = None;
    while let Some((opt, arg)) = opts.next() {
        let v = arg.unwrap_or(b"");
        match opt {
            100 if !v.is_empty() && v.len() != locale::decode(v, 0, locale::cur(0).utf8).1 => die(1, &[b"the delimiter must be a single character"]),
            100 => c.delim = arg,
            122 => c.eol = 0,
            256 => c.from = choice(b"--from", v, &[(b"none", Unit::None), (b"auto", Unit::Auto), (b"si", Unit::Si), (b"iec", Unit::Iec), (b"iec-i", Unit::IecI)]),
            257 => c.input = unit(v).unwrap_or_else(|| die(1, &[b"invalid unit size: ", &q(v)])),
            258 => c.to = choice(b"--to", v, &[(b"none", Unit::None), (b"si", Unit::Si), (b"iec", Unit::Iec), (b"iec-i", Unit::IecI)]),
            259 => c.output = unit(v).unwrap_or_else(|| die(1, &[b"invalid unit size: ", &q(v)])),
            260 => c.round = choice(b"--round", v, &[(b"up", Round::Up), (b"down", Round::Down), (b"from-zero", Round::Away), (b"towards-zero", Round::Zero), (b"nearest", Round::Nearest)]),
            261 => c.pad = integer(v).filter(|&k| k != 0).unwrap_or_else(|| die(1, &[b"invalid padding value ", &q(v)])),
            262 => c.suffix = v,
            263 => c.unit_sep = arg,
            264 => c.group = true,
            265 if !c.fields.is_empty() => die(1, &[b"multiple field specifications"]),
            265 => c.fields = fields(v),
            266 => c.debug = true,
            267 => cli::original(args), // Undocumented trace of the original's internal calculations.
            268 => c.header = if arg.is_none() { 1 } else { integer(v).filter(|&n| n > 0).unwrap_or_else(|| die(1, &[b"invalid header value ", &q(v)])) },
            269 => fmt = arg,
            270 => c.invalid = choice(b"--invalid", v, &[(b"abort", Invalid::Abort), (b"fail", Invalid::Fail), (b"warn", Invalid::Warn), (b"ignore", Invalid::Ignore)]),
            271 => return help(), 272 => return about(), _ => opts.invalid(opt),
        }
    }
    c.commas = grouping();
    if c.group && fmt.is_some() { die(1, &[b"--grouping cannot be combined with --format"]) }
    if c.pad.unsigned_abs() > i32::MAX as u64 { cli::original(args) }
    if c.debug && !c.group && fmt.is_none() && c.pad == 0 && c.from == Unit::None && c.to == Unit::None {
        say(&[b"no conversion option specified"]);
    }
    if let Some(s) = fmt { c.format(s, args); } else { c.warn_separator(); }
    if c.group && c.to != Unit::None { die(1, &[b"grouping cannot be combined with --to"]) }
    if c.debug {
        if c.group && !c.commas { say(&[b"grouping has no effect in this locale"]); }
        if c.header > 0 && !opts.free.is_empty() { say(&[b"--header ignored with command-line input"]); }
    }
    c.group &= c.commas;
    if c.fields.is_empty() { c.fields.push((1, 1)); }
    let mut out = Output::new();
    let mut ok = true;
    if opts.free.is_empty() { ok = c.stdin(&mut out); }
    else { for s in opts.free { ok &= c.record(s, true, &mut out); } }
    if !ok && c.debug { out.report(&[b"failed to convert some of the input numbers"]); }
    out.finish();
    if !ok && c.invalid == Invalid::Fail { 2 } else { 0 }
}

fn choice<T: Copy>(name: &[u8], v: &[u8], keys: &[(Word, T)]) -> T {
    let mut result = None;
    let mut ambiguous = false;
    for &(s, t) in keys {
        if s == v { return t; }
        if s.starts_with(v) { ambiguous |= result.replace(t).is_some(); }
    }
    if let Some(t) = result.filter(|_| !ambiguous) { return t; }
    say(&[if ambiguous { b"ambiguous" } else { b"invalid" }, b" argument ", &q(v), b" for ", &q(name)]);
    let mut m = b"Valid arguments are:\n".to_vec();
    for &(k, _) in keys { m.extend(b"  - "); m.extend(q(k)); m.push(b'\n'); }
    let _ = sys::write_all(2, &m);
    usage1()
}

fn integer<T: core::str::FromStr>(s: Word) -> Option<T> {
    let a = &s[s.iter().take_while(|&&c| space(c)).count()..];
    core::str::from_utf8(a).ok()?.parse().ok()
}
fn power(c: u8) -> Option<u32> {
    UNITS.iter().position(|&x| x == if c == b'k' { b'K' } else { c }).map(|k| k as u32 + 1)
}
fn unit(s: Word) -> Option<u64> {
    let mut i = s.iter().take_while(|&&c| space(c)).count();
    if s.get(i) == Some(&b'+') { i += 1; }
    let start = i;
    while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
    let n: u64 = if i == 0 { 1 } else { core::str::from_utf8(&s[start..i]).ok()?.parse().ok()? };
    if n == 0 || s.is_empty() { return None; }
    let k = match &s[i..] { [] => return Some(n), [c] => 1000u64.checked_pow(power(*c)?)?, [c, b'i'] => 1024u64.checked_pow(power(*c)?)?, _ => return None };
    n.checked_mul(k)
}

fn fields(s: Word) -> Vec<(usize, usize)> {
    let mut v = vec![];
    let mut i = 0;
    let number = |i: &mut usize| {
        let start = *i;
        let n = decimal(s, i);
        if n == usize::MAX { bad(1, &[b"field number ", &q(&s[start..*i]), b" is too large"]) }
        n
    };
    loop {
        let mut x = number(&mut i);
        let y = if s.get(i) == Some(&b'-') {
            if i == 0 || !s[i - 1].is_ascii_digit() { x = 1; }
            if x == 0 { bad(1, &[b"fields are numbered from 1"]) }
            i += 1;
            if s.get(i).is_some_and(u8::is_ascii_digit) { number(&mut i) } else { usize::MAX }
        } else { x };
        match s.get(i) {
            Some(b'-') => bad(1, &[b"invalid field range"]),
            None | Some(b' ' | b'\t' | b',') => {}
            _ => bad(1, &[b"invalid field value ", &q(&s[i..])]),
        }
        if x == 0 { bad(1, &[b"fields are numbered from 1"]) }
        if x > y { bad(1, &[b"invalid decreasing range"]) }
        v.push((x, y));
        if i == s.len() { break; }
        i += 1;
    }
    v.sort_unstable();
    v
}

impl Config {
    fn warn_separator(&self) {
        if self.debug && self.unit_sep.is_some() && self.delim.is_none() {
            say(&[b"field delimiters have higher precedence than unit separators"]);
        }
    }
    fn format(&mut self, s: Word, args: &[Word]) {
        let mut i = 0;
        let mut escaped = 0;
        while i < s.len() {
            if s[i] != b'%' { i += 1; }
            else if s.get(i + 1) == Some(&b'%') { escaped += 1; i += 2; }
            else { break; }
        }
        if i == s.len() { self.warn_separator(); die(1, &[b"format ", &q(s), b" has no % directive"]) }
        self.prefix = &s[..i - escaped];
        i += 1;
        let mut zero = false;
        while let Some(c) = s.get(i) {
            match c { b'0' => zero = true, b'\'' => self.group = true, b' ' => (), _ => break }
            i += 1;
        }
        let start = i;
        while s.get(i).is_some_and(|&c| space(c)) { i += 1; }
        let neg = s.get(i) == Some(&b'-');
        if neg || s.get(i) == Some(&b'+') { i += 1; }
        if !s.get(i).is_some_and(u8::is_ascii_digit) { i = start; }
        let n = decimal(s, &mut i);
        if n > i32::MAX as usize { cli::original(args) }
        self.warn_separator();
        if zero && !neg { self.zero = n; }
        else if n > 0 {
            if self.pad != 0 && self.debug { say(&[b"--format padding overriding --padding"]); }
            self.pad = if neg { -(n as i64) } else { n as i64 };
        }
        if i == s.len() { die(1, &[b"format ", &q(s), b" ends in %"]) }
        if s[i] == b'.' {
            i += 1;
            let neg = s.get(i) == Some(&b'-') && s.get(i + 1).is_some_and(u8::is_ascii_digit);
            if neg { i += 1; }
            let bad = s.get(i).is_some_and(|&c| c == b'+' || space(c));
            let p = decimal(s, &mut i);
            if bad || neg && p > 0 || p > i64::MAX as usize { die(1, &[b"invalid precision in format ", &q(s)]) }
            self.precision = Some(p);
        }
        if s.get(i) != Some(&b'f') { die(1, &[b"invalid format ", &q(s), b", directive must be %[0]['][-][N][.][N]f"]) }
        i += 1;
        self.tail = &s[i..];
        while let Some(n) = rt::memchr(&s[i..], b'%') {
            i += n + 1;
            if s.get(i) != Some(&b'%') { die(1, &[b"format ", &q(s), b" has too many % directives"]) }
            i += 1;
        }
    }
}

fn blank(s: &[u8], newline: bool, nbsp: bool) -> usize {
    match s.first() {
        Some(b' ' | b'\t') => 1,
        Some(b'\n') if newline => 1,
        Some(128..) if locale::cur(0).utf8 => {
            let (c, n) = locale::decode(s, 0, true);
            if locale::is(6, c) || nbsp && matches!(c, 0xa0 | 0x202f) { n } else { 0 }
        }
        _ => 0,
    }
}
fn trim(mut s: &[u8]) -> &[u8] {
    loop {
        let n = blank(s, true, false);
        if n == 0 { return s; }
        s = &s[n..];
    }
}
fn width(s: &[u8]) -> Option<usize> {
    if s.is_empty() { return Some(0); }
    let (mut i, mut n) = (0, 0);
    while i < s.len() {
        let (c, k) = locale::decode(s, i, true);
        if c >= 128 && !locale::cur(0).utf8 || !locale::is(8, c) { return None; }
        n += locale::width(c);
        i += k;
    }
    Some(n)
}

impl Config {
    fn stdin(&mut self, out: &mut Output) -> bool {
        let mut input = Buf::new(128 << 10);
        let mut partial = vec![];
        let mut ok = true;
        let tty = unsafe { sys::isatty(1) == 1 };
        loop {
            let mut data = input.fill(0, 128 << 10).unwrap_or_else(|e| {
                out.fail(&[b"error reading input: ", &sys::strerr(e)])
            });
            if data.is_empty() { break; }
            while let Some(i) = rt::memchr(data, self.eol) {
                let line = if partial.is_empty() { &data[..i] } else { partial.extend_from_slice(&data[..i]); &partial[..] };
                let text = &line[..rt::memchr(line, 0).unwrap_or(line.len())];
                if self.header != 0 {
                    out.put(text);
                    if self.eol != 0 && text.len() == line.len() { out.buf.push(self.eol); }
                    self.header -= 1;
                } else { ok &= self.record(text, true, out); }
                if tty { out.flush(); }
                partial.clear();
                data = &data[i + 1..];
            }
            partial.extend_from_slice(data);
        }
        if !partial.is_empty() {
            partial.truncate(rt::memchr(&partial, 0).unwrap_or(partial.len()));
            if self.header != 0 { out.put(&partial); } else { ok &= self.record(&partial, false, out); }
        }
        ok
    }
    fn record(&self, mut s: &[u8], terminated: bool, out: &mut Output) -> bool {
        let mut ok = true;
        let (mut field, mut range) = (1, 0);
        loop {
            let (i, n) = if let Some(d) = self.delim {
                let i = if d.is_empty() { None } else { rt::memmem(s, d) };
                (i.unwrap_or(s.len()), d.len())
            } else {
                let mut i = s.len() - trim(s).len();
                while i < s.len() && blank(&s[i..], true, false) == 0 { i += 1; }
                (i, blank(&s[i..], true, false))
            };
            while range < self.fields.len() && self.fields[range].1 < field { range += 1; }
            let raw = &s[..i];
            if range < self.fields.len() && self.fields[range].0 <= field {
                if let Err(keep) = self.convert(raw, field, out) {
                    if self.invalid == Invalid::Abort { out.finish(); cli::exit(2) }
                    out.put(keep);
                    ok = false;
                }
            } else { out.put(raw); }
            if i == s.len() { break; }
            out.put(self.delim.unwrap_or(b" "));
            s = &s[i + n..];
            field += 1;
        }
        if terminated { out.buf.push(self.eol); }
        if out.error { out.finish(); }
        ok
    }
}

fn pow(base: u64, p: usize) -> Ext {
    if base == 10 && p <= 19 { return Ext::int(10u64.pow(p as u32)); }
    let mut v = Ext::int(1);
    let base = Ext::int(base);
    for _ in 0..p.min(5000) { v = v.mul(base); }
    v
}
// Grouping separators count toward fractional precision, but not toward
// the limit on significant digits. Keep the first 19 digits in a register.
fn digits(s: &[u8], commas: bool) -> Option<(Ext, bool, usize)> {
    let (mut i, mut n, mut v, mut x) = (0, 0, 0, Ext::ZERO);
    while let Some(&c) = s.get(i) {
        if !c.is_ascii_digit() {
            if commas && c == b',' && i > 0 && s.get(i + 1).is_some_and(u8::is_ascii_digit) { i += 1; continue; }
            break;
        }
        i += 1;
        if n == 0 && c == b'0' { continue; }
        n += 1;
        let d = (c - b'0') as u64;
        if n <= 19 { v = v * 10 + d; }
        else {
            if n > 33 { return None; }
            if n == 20 { x = Ext::int(v); }
            x = x.mul(Ext::int(10)).add(Ext::int(d));
        }
    }
    Some((if n <= 19 { Ext::int(v) } else { x }, n > 18, i))
}

impl Config {
    fn fail<T>(&self, out: &mut Output, msg: &[&[u8]]) -> Option<T> {
        if self.invalid != Invalid::Ignore { out.report(msg); }
        None
    }
    fn parse(&self, s: &[u8], out: &mut Output) -> Option<(Ext, bool, usize)> {
        let neg = s.first() == Some(&b'-');
        let t = &s[neg as usize..];
        let Some((mut x, mut large, k)) = digits(t, self.commas) else { return self.fail(out, &[b"value too large to be converted: ", &q(s)]) };
        let mut tail = &t[k..];
        let mut prec = 0;
        if let Some(frac) = tail.strip_prefix(b".") {
            let Some((f, big, p)) = digits(frac, self.commas) else { return self.fail(out, &[b"value too large to be converted: ", &q(s)]) };
            prec = p;
            if prec == 0 && !frac.starts_with(b".") { return self.fail(out, &[b"invalid number: ", &q(s)]) }
            large |= big;
            x = x.add(f.div(pow(10, prec)));
            tail = &frac[prec..];
        } else if k == 0 { return self.fail(out, &[b"invalid number: ", &q(s)]) }
        if let Some(rest) = self.unit_sep.and_then(|sep| tail.strip_prefix(sep)) { tail = rest; }
        else { tail = &tail[blank(tail, false, true)..]; }
        if !trim(tail).is_empty() {
            let Some(p) = power(tail[0]) else { return self.fail(out, &[b"invalid suffix in input: ", &q(s)]) };
            if self.from == Unit::None { return self.fail(out, &[b"rejecting suffix in input: ", &q(s), b" (consider using --from)"]) }
            tail = &tail[1..];
            let iec = tail.first() == Some(&b'i') && matches!(self.from, Unit::Auto | Unit::IecI);
            if self.from == Unit::IecI && !iec { return self.fail(out, &[b"missing 'i' suffix in input: ", &q(s), b" (e.g Ki/Mi/Gi)"]) }
            tail = trim(&tail[iec as usize..]);
            if !tail.is_empty() { return self.fail(out, &[b"invalid suffix in input ", &q(s), b": ", &q(tail)]) }
            x = x.mul(pow(if iec || self.from == Unit::Iec { 1024 } else { 1000 }, p as usize));
            prec = 0;
        }
        if self.debug && large { out.report(&[b"large input value ", &q(s), b": possible precision loss"]); }
        if self.input != 1 { x = x.mul(Ext::int(self.input)); }
        if self.output != 1 { x = x.div(Ext::int(self.output)); }
        Some((x, neg, prec))
    }
    fn overflow(&self, x: Ext, neg: bool, prec: usize, out: &mut Output) {
        if self.invalid == Invalid::Ignore { return; }
        let mut v = x.ld();
        v.neg = neg;
        let mut b = vec![];
        num::format(&v, num::Flags::default(), 0, None, b'g', &mut b);
        if self.to != Unit::None { out.report(&[b"value too large to be printed: '", &b, b"' (cannot handle values > 999Q)"]); }
        else if prec != 0 { out.report(&[b"value/precision too large to be printed: '", &b, b"/", prec.to_string().as_bytes(), b"' (consider using --to)"]); }
        else { out.report(&[b"value too large to be printed: '", &b, b"' (consider using --to)"]); }
    }
}

// Round a positive magnitude, retaining the sign for directed rounding.
fn round(x: Ext, negative: bool, mode: Round) -> Ext {
    let v = x.ld();
    if v.e >= 0 || v.m == 0 { return x; }
    let k = -v.e as u32;
    if v.m.trailing_zeros() >= k { return x; }
    let n = v.m.checked_shr(k).unwrap_or(0);
    let up = match mode {
        Round::Up => !negative, Round::Down => negative, Round::Away => true, Round::Zero => false,
        Round::Nearest => k <= 64 && v.m & (1 << (k - 1)) != 0,
    };
    Ext::int(n + up as u64)
}

impl Config {
    fn convert<'a>(&self, raw: &'a [u8], field: usize, out: &mut Output) -> Result<(), &'a [u8]> {
        let plain = raw.strip_suffix(self.suffix).unwrap_or(raw);
        let s = trim(plain);
        let (mut x, neg, input_prec) = self.parse(s, out).ok_or(raw)?;
        let scale = self.to != Unit::None;
        let mut prec = self.precision.unwrap_or(input_prec);
        let large = if scale { x.ld().e >= 0 && x.cmp(pow(10, 33)).is_ge() } else { prec > 18 || x.cmp(pow(10, 19 - prec)).is_ge() };
        if large { self.overflow(x, neg, prec, out); return Err(plain); }

        let base = Ext::int(if self.to == Unit::Si { 1000 } else { 1024 });
        let mut exponent = 0;
        if scale {
            while x.cmp(base).is_ge() { x = x.div(base); exponent += 1; }
            // Each unit step permits three additional decimal places in the rounded value.
            prec = self.precision.map_or_else(|| x.cmp(Ext::int(10)).is_lt() as usize, |p| p.min(3 * exponent));
        }
        let unit = pow(10, prec);
        let rounded = round(if prec == 0 { x } else { x.mul(unit) }, neg, self.round);
        let negative = neg && rounded.m != 0;
        let mut value = if prec == 0 { rounded } else { rounded.div(unit) };
        if scale {
            if value.cmp(base).is_ge() { value = value.div(base); exponent += 1; }
            prec = self.precision.map_or_else(|| (exponent != 0 && value.cmp(Ext::int(10)).is_lt()) as usize,
                |p| (p as i32).try_into().unwrap_or(6));
        }

        // After rounding to at most 30 places all further digits past 164 are zero.
        let extra = prec.saturating_sub(164);
        prec -= extra;
        let mut b = [0; 40];
        let mut long = vec![];
        let n = value.ld();
        let text = if let Some(v) = super::format::scaled(&n, prec) { fixed(v, prec, &mut b) }
            else { num::format(&n, num::Flags::default(), 0, Some(prec), b'f', &mut long); &long[..] };
        let label = match exponent {
            0 => &b""[..], 1 if self.to == Unit::Si => b"k", 1..=10 => &UNITS[exponent - 1..exponent], _ => b"(error)",
        };
        let sep = if exponent == 0 { b"" } else { self.unit_sep.unwrap_or(b"") };
        let binary = self.to == Unit::IecI && exponent != 0;
        let whole = if self.group { rt::memchr(text, b'.').unwrap_or(text.len()) } else { 0 };
        let numeric = text.len() + extra + negative as usize + whole.saturating_sub(1) / 3;
        let zeros = self.zero.saturating_sub(numeric);
        let target = if self.pad != 0 { self.pad.unsigned_abs() as usize }
            else if self.delim.is_none() && (field > 1 || plain.len() != s.len()) { if plain.is_ascii() { plain.len() } else { width(plain).unwrap_or(plain.len()) } } else { 0 };
        let padding = if target == 0 { 0 } else {
            match (width(sep), width(self.suffix)) {
                (Some(a), Some(b)) => target.saturating_sub(numeric + zeros + a + label.len() + binary as usize + b),
                _ => 0,
            }
        };
        out.put(self.prefix);
        if self.pad >= 0 { fill(out, padding, b' '); }
        if negative { out.buf.push(b'-'); }
        fill(out, zeros, b'0');
        grouped(&mut out.buf, &text[..whole]);
        out.buf.extend_from_slice(&text[whole..]);
        fill(out, extra, b'0');
        out.put(sep);
        out.buf.extend_from_slice(label);
        if binary { out.buf.push(b'i'); }
        out.put(self.suffix);
        if self.pad < 0 { fill(out, padding, b' '); }
        out.put(self.tail);
        Ok(())
    }
}
