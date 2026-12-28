use super::*;
use bare::regex::{Mode, Regex, Syn, Whole};

pub(super) fn run(args: &[Word]) -> i32 {
    let mut e = Expr { args, i: if args.get(1).copied() == Some(b"--") { 2 } else { 1 } };
    if e.i == args.len() { bad(2, &[b"missing operand"]) }
    let mut v = e.eval(1, true, 0);
    if e.i != args.len() { die(2, &[b"syntax error: unexpected argument ", &q(args[e.i])]) }
    let status = null(&v) as i32;
    v.push(b'\n');
    if let Err(n) = sys::write_all(1, &v) { die(3, &[b"write error: ", &sys::strerr(n)]) }
    status
}
fn null(s: &[u8]) -> bool {
    s.is_empty() || s != b"-" && s.strip_prefix(b"-").unwrap_or(s).iter().all(|&c| c == b'0')
}
fn chars(s: &[u8]) -> impl Iterator<Item = (usize, u32)> + '_ {
    let mut i = 0;
    let utf8 = locale::cur(0).utf8;
    core::iter::from_fn(move || {
        if i == s.len() { return None; }
        let at = i;
        let (c, n) = locale::decode(s, i, utf8);
        i += n;
        Some((at, c))
    })
}
fn length(s: &[u8]) -> Vec<u8> {
    let n = if !locale::cur(0).utf8 || s.is_ascii() { s.len() } else { chars(s).count() };
    n.to_string().into_bytes()
}
fn index(s: &[u8], set: &[u8]) -> Vec<u8> {
    let mut small = [false; 256];
    let mut large = vec![];
    for (_, c) in chars(set) { if c < 256 { small[c as usize] = true; } else { large.push(c); } }
    large.sort_unstable();
    let k = chars(s).position(|(_, c)| if c < 256 { small[c as usize] } else { large.binary_search(&c).is_ok() });
    k.map_or(0, |i| i + 1).to_string().into_bytes()
}
fn substr(s: &[u8], pos: &[u8], len: &[u8]) -> Vec<u8> {
    let count = |x: &[u8]| {
        if !x.iter().all(u8::is_ascii_digit) { return 0; }
        x.iter().fold(0usize, |n, &c| n.saturating_mul(10).saturating_add((c - b'0') as usize))
    };
    let (p, n) = (count(pos), count(len));
    if p == 0 || n == 0 || p > s.len() { return vec![]; }
    let advance = |s: &[u8], k| if locale::cur(0).utf8 { chars(s).nth(k).map_or(s.len(), |x| x.0) } else { s.len().min(k) };
    let s = &s[advance(s, p - 1)..];
    s[..advance(s, n)].to_vec()
}

// A single bracket range is common, and expr accepts reversed ranges as empty.
// Unlike grep, it also includes locale-specific characters between two digits.
fn simple(s: &[u8], p: &[u8], mode: Mode) -> Option<usize> {
    let p = p.strip_prefix(b"^").unwrap_or(p);
    let atom = p.strip_suffix(b"*").or_else(|| p.strip_suffix(b"\\+")).unwrap_or(p);
    let limit = if atom.len() == p.len() { 1 } else { usize::MAX };
    if atom == b"." {
        if !mode.utf8 || s.is_ascii() { return Some(limit.min(s.len())); }
        return Some(chars(s).take(limit).take_while(|&(_, c)| !(0xdc80..0xdd00).contains(&c)).count());
    }
    let set = atom.strip_prefix(b"[")?.strip_suffix(b"]")?;
    if set.starts_with(b":") && set.ends_with(b":") && set.iter().all(|c| c.is_ascii_alphabetic() || *c == b':') {
        return Some(s.iter().take(limit).take_while(|c| set.contains(c)).count());
    }
    let neg = set.starts_with(b"^");
    let [a, b'-', b] = *set.strip_prefix(b"^").unwrap_or(set) else { return None };
    if !a.is_ascii_alphanumeric() || !b.is_ascii_alphanumeric() { return None; }
    let lo = locale::rank(a as u32, mode.coll)?;
    let hi = locale::rank(b as u32, mode.coll)?;
    Some(chars(s).take(limit).take_while(|&(_, c)| {
        !(0xdc80..0xdd00).contains(&c) && neg != locale::rank(c, mode.coll).is_some_and(|x| lo <= x && x <= hi)
    }).count())
}

// Keep expanded repetition and the capture bitmap bounded. Repeated ambiguous
// captures and quantified word assertions use glibc-specific matching rules.
fn supported(s: &[u8], p: &[u8], mode: Mode) -> bool {
    if p.len() > 4096 || p.iter().filter(|c| b"*\\".contains(c)).count() > 512 { return false; }
    if mode.coll == locale::Coll::Iso && !s.is_ascii() && p.windows(3).any(|v| v[1] == b'-' && v[0].is_ascii_digit() && v[2].is_ascii_digit()) { return false; }
    let mut cost = p.len() + 1;
    let (mut groups, mut repeated, mut back, mut alt, mut interval) = (0, false, false, false, false);
    let mut repeats = p.iter().filter(|&&c| c == b'*').count();
    for (i, pair) in p.windows(2).enumerate() {
        if pair[0] != b'\\' { continue; }
        let rest = &p[i + 2..];
        let repeat = || rest.starts_with(b"*") || matches!(rest, [b'\\', b'+' | b'?' | b'{', ..]);
        match pair[1] {
            b'(' => groups += 1,
            b')' => repeated |= repeat(),
            b'|' => alt = true,
            b'1'..=b'9' => back = true,
            b'<' | b'>' | b'b' | b'B' | b'\'' | b'\x60' if repeat() => return false,
            b'+' => { repeats += 1; cost = cost.saturating_mul(2); }
            b'?' => repeats += 1,
            b'{' => {
                interval = true;
                repeats += 1;
                let mut i = 0;
                let mut n = format::decimal(rest, &mut i);
                if rest.get(i) == Some(&b',') { i += 1; n = n.max(format::decimal(rest, &mut i)); }
                if n <= 32767 { cost = cost.saturating_mul(n + 1); }
            }
            _ => {}
        }
    }
    if back && (repeated || alt || groups > 1 && repeats > 0) { return false; }
    if repeated && repeats > 1 && (alt || interval || groups > 1) { return false; }
    if repeated && alt && (interval || p.windows(4).any(|s| matches!(s, b"\\(\\|" | b"\\|\\|" | b"\\|\\)"))) { return false; }
    cost <= 1 << 16 && cost * (s.len() + 1) <= 1 << 25
}

struct Expr<'a> { args: &'a [Word], i: usize }
impl Expr<'_> {
    fn take(&mut self) -> Word {
        let Some(&a) = self.args.get(self.i) else { die(2, &[b"syntax error: missing argument after ", &q(self.args[self.i - 1])]) };
        self.i += 1;
        a
    }
    fn matches(&self, s: &[u8], p: &[u8]) -> Vec<u8> {
        if !p.iter().any(|c| b".*^$[\\".contains(c)) {
            return if s.starts_with(p) { length(p) } else { vec![b'0'] };
        }
        let mode = Mode { utf8: locale::cur(0).utf8, coll: if locale::cur(1).iso { locale::Coll::Iso } else { locale::Coll::Code }, icase: false };
        if let Some(n) = simple(s, p, mode) { return n.to_string().into_bytes(); }
        if !supported(s, p, mode) { cli::original(self.args) }
        let mut re = Regex::any(&[p], mode, Syn::Bre, Whole::No).unwrap_or_else(|errors| {
            let msg = errors[0].1;
            if msg == "Invalid range end" || msg.starts_with("character class syntax") { cli::original(self.args) }
            if msg == "Invalid content of \\{\\}" {
                if rt::memmem(p, b"\\}").is_none() { die(2, &[b"Unmatched \\{"]) }
                if p.windows(2).filter(|v| *v == b"\\{").count() > 1 { cli::original(self.args) }
            }
            die(2, &[msg.as_bytes()])
        });
        if re.ngroup == 0 {
            let end = re.find(s, 0).filter(|m| m.0 == 0).map_or(0, |m| m.1);
            return length(&s[..end]);
        }
        let caps = re.exec(s).filter(|m| matches!(m[0], Some((0, _))));
        if re.spent { cli::original(self.args) }
        caps.and_then(|m| m[1]).map_or_else(Vec::new, |(i, j)| s[i..j].to_vec())
    }

    // A short-circuited branch must still parse, including its parentheses and missing operands.
    fn eval(&mut self, min: u8, active: bool, depth: usize) -> Vec<u8> {
        if depth > 512 { cli::original(self.args) }
        let t = self.take();
        let mut x = match t {
            b")" => die(2, &[b"syntax error: unexpected ')'"]),
            b"(" => {
                let v = self.eval(1, active, depth + 1);
                match self.args.get(self.i).copied() {
                    Some(b")") => self.i += 1,
                    Some(a) => die(2, &[b"syntax error: expecting ')' instead of ", &q(a)]),
                    None => die(2, &[b"syntax error: expecting ')' after ", &q(self.args[self.i - 1])]),
                }
                v
            }
            b"+" => self.take().to_vec(),
            b"length" | b"match" | b"index" | b"substr" => {
                let s = self.eval(7, active, depth + 1);
                if t == b"length" { length(&s) }
                else {
                    let a = self.eval(7, active, depth + 1);
                    if t == b"substr" { substr(&s, &a, &self.eval(7, active, depth + 1)) }
                    else if !active { vec![] }
                    else if t == b"match" { self.matches(&s, &a) }
                    else { index(&s, &a) }
                }
            }
            _ => t.to_vec(),
        };
        while let Some(&op) = self.args.get(self.i) {
            let prec = match op {
                b"|" => 1, b"&" => 2, b"<" | b"<=" | b"=" | b"==" | b"!=" | b">=" | b">" => 3,
                b"+" | b"-" => 4, b"*" | b"/" | b"%" => 5, b":" => 6, _ => break,
            };
            if prec < min { break; }
            self.i += 1;
            let skip = op == b"|" && !null(&x) || op == b"&" && null(&x);
            let y = self.eval(prec + 1, active && !skip, depth + 1);
            if !active { continue; }
            x = match prec {
                1 if !skip => if null(&y) { vec![b'0'] } else { y },
                2 if skip || null(&y) => vec![b'0'],
                1 | 2 => x,
                3 => {
                    let ord = match (Integer::parse(&x), Integer::parse(&y)) {
                        (Some(a), Some(b)) => a.cmp(b),
                        _ => collate(&x, &y),
                    };
                    let result = match op { b"<" => ord.is_lt(), b"<=" => ord.is_le(), b"!=" => ord.is_ne(), b">=" => ord.is_ge(), b">" => ord.is_gt(), _ => ord.is_eq() };
                    vec![b'0' + result as u8]
                }
                6 => self.matches(&x, &y),
                _ => arithmetic::calc(op[0], &x, &y),
            }
        }
        x
    }
}
