use super::{format::{decimal, fill, grouping, Format}, *};
use bare::num::{self, Kind, Ld};

pub(super) fn run(args: &[Word], posix: bool) -> i32 {
    let start = 1 + (args.get(1).copied() == Some(b"--")) as usize;
    let Some(&fmt) = args.get(start) else { bad(1, &[b"missing operand"]) };
    let mut p = Print { args: &args[start + 1..], next: 0, used: 0, posix, group: grouping(), out: Output::new(), status: 0 };
    loop {
        if !p.format(fmt) { p.status = 0; break; }
        if p.used >= p.args.len() { break; }
        if p.used == 0 {
            p.out.report(&[b"warning: ignoring excess arguments, starting with ", &q(p.args[0])]);
            break;
        }
        p.args = &p.args[p.used..];
        p.next = 0;
        p.used = 0;
    }
    p.out.finish();
    p.status
}

struct Print<'a> { args: &'a [Word], next: usize, used: usize, posix: bool, group: bool, out: Output, status: i32 }

// Indexing with N$ doesn't advance the sequential cursor. The next pass skips
// through the highest argument used by either method.
fn index(fmt: &[u8], i: &mut usize) -> Option<usize> {
    let mut k = *i;
    let n = decimal(fmt, &mut k);
    if n == 0 || fmt.get(k) != Some(&b'$') { return None; }
    *i = k + 1;
    Some(n - 1)
}

impl Print<'_> {
    fn arg(&mut self, pos: Option<usize>) -> Option<Word> {
        let i = pos.unwrap_or_else(|| { self.next += 1; self.next - 1 });
        self.used = self.used.max(i + 1);
        self.args.get(i).copied()
    }
    fn check(&mut self, s: &[u8], used: usize, range: bool) {
        let msg: &[u8] = if range { b"Numerical result out of range" } else if used == 0 { b"expected a numeric value" }
            else if used < s.len() { b"value not completely converted" } else { return };
        self.status = 1;
        self.out.report(&[&q(s), b": ", msg]);
    }
    fn character(&mut self, a: &[u8]) -> Option<u32> {
        if a.len() < 2 || !matches!(a[0], b'\'' | b'"') { return None; }
        let (c, n) = locale::decode(a, 1, locale::cur(0).utf8);
        if n + 1 < a.len() && !self.posix { self.out.report(&[b"warning: ", &a[n + 1..], b": character(s) following character constant have been ignored"]); }
        Some(if n == 1 { a[1] as u32 } else { c })
    }
    fn integer(&mut self, a: &[u8], signed: bool) -> u64 {
        if let Some(c) = self.character(a) { return c as u64; }
        let mut i = a.iter().take_while(|&&c| space(c)).count();
        let neg = a.get(i) == Some(&b'-');
        if neg || a.get(i) == Some(&b'+') { i += 1; }
        let base = match &a[i..] {
            [b'0', b'x' | b'X', c, ..] if c.is_ascii_hexdigit() => { i += 2; 16 }
            [b'0', b'b' | b'B', b'0' | b'1', ..] => { i += 2; 2 }
            [b'0', ..] => 8,
            _ => 10,
        };
        let start = i;
        let max = if signed { i64::MAX as u64 + neg as u64 } else { u64::MAX };
        let mut n = 0u64;
        while let Some(&c) = a.get(i) {
            let Some(d) = (c as char).to_digit(base) else { break };
            let v = n as u128 * base as u128 + d as u128;
            if v > max as u128 {
                self.check(a, i, true);
                return if signed && neg { max.wrapping_neg() } else { max };
            }
            n = v as u64;
            i += 1;
        }
        self.check(a, if i == start { 0 } else { i }, false);
        if neg { n.wrapping_neg() } else { n }
    }
    fn float(&mut self, a: &[u8]) -> Ld {
        if let Some(c) = self.character(a) { return ext::Ext::int(c as u64).ld(); }
        let (v, used) = ext::parse(a);
        let range = if v.kind == Kind::Inf { !a[..used].iter().any(|&c| c | 32 == b'i') }
            else { v.kind == Kind::Num && v.m < 1 << 63 && underflow(&a[..used]) };
        self.check(a, used, range);
        v
    }
    fn size(&mut self, fmt: &[u8], i: &mut usize, precision: bool) -> i64 {
        if fmt.get(*i) != Some(&b'*') { return decimal(fmt, i).min(i64::MAX as usize) as i64; }
        *i += 1;
        let Some(a) = self.arg(index(fmt, i)) else { return 0 };
        let n = self.integer(a, true) as i64;
        if n > i32::MAX as i64 || !precision && n < i32::MIN as i64 {
            self.out.fail(&[if precision { b"invalid precision: " } else { b"invalid field width: " }, &q(a)])
        }
        n
    }
    fn format(&mut self, fmt: &[u8]) -> bool {
        let mut i = 0;
        while i < fmt.len() {
            let start = i;
            match fmt[i] {
                b'\\' => {
                    let n = escape(&fmt[i..], false, false, &mut self.out);
                    if n == 0 { return false; }
                    i += n;
                    continue;
                }
                b'%' => i += 1,
                _ => {
                    i += 1;
                    while i < fmt.len() && !matches!(fmt[i], b'%' | b'\\') { i += 1; }
                    self.out.put(&fmt[start..i]);
                    continue;
                }
            }
            if fmt.get(i) == Some(&b'%') { self.out.buf.push(b'%'); i += 1; continue; }
            let pos = index(fmt, &mut i);
            if let Some(&c @ (b'b' | b'q')) = fmt.get(i) {
                if let Some(a) = self.arg(pos) {
                    if c == b'q' { quote(a, Style::ShellEscape, &mut self.out.buf); }
                    else if !escaped(a, false, &mut self.out) { return false; }
                }
                if self.out.buf.len() >= 128 << 10 { self.out.flush(); }
                i += 1;
                continue;
            }
            let mut f = Format::flags(fmt, &mut i, true);
            let width = self.size(fmt, &mut i, false);
            f.width = width.unsigned_abs() as usize;
            f.f.left |= width < 0;
            let dot = fmt.get(i) == Some(&b'.');
            if dot {
                i += 1;
                let n = self.size(fmt, &mut i, true);
                if n >= 0 { f.prec = Some(n as usize); }
            }
            while matches!(fmt.get(i), Some(b'l' | b'L' | b'h' | b'j' | b't' | b'z')) { i += 1; }
            let c = fmt.get(i).copied().unwrap_or(0);
            i += (c != 0) as usize;
            if !b"diuoxXcsfFeEgGaA".contains(&c) || f.f.alt && !b"oxXfFeEgGaA".contains(&c)
                || f.f.zero && matches!(c, b'c' | b's') || dot && c == b'c' || (f.local || f.group) && !b"diufFgG".contains(&c) {
                self.out.fail(&[&fmt[start..i], b": invalid conversion specification"])
            }
            let overflow = f.width > i32::MAX as usize || c != b's' && f.prec.is_some_and(|n| n > i32::MAX as usize);
            self.out.error |= overflow;
            f.group &= self.group;
            f.conv = c;
            let a = self.arg(pos);
            match c {
                b'c' | b's' => {
                    if overflow { continue; }
                    let a = a.unwrap_or(b"");
                    let s = if c == b'c' { a.get(..1).unwrap_or(b"\0") } else { &a[..a.len().min(f.prec.unwrap_or(usize::MAX))] };
                    let spaces = f.width.saturating_sub(s.len());
                    if !f.f.left { fill(&mut self.out, spaces, b' '); }
                    self.out.put(s);
                    if f.f.left { fill(&mut self.out, spaces, b' '); }
                }
                b'd' | b'i' | b'u' | b'x' | b'X' | b'o' => {
                    let n = a.map_or(0, |a| self.integer(a, matches!(c, b'd' | b'i')));
                    if !overflow { f.integer(&mut self.out, n); }
                }
                _ => {
                    let n = a.map_or(num::ZERO, |a| self.float(a));
                    if !overflow { f.float(&mut self.out, &n); }
                }
            }
        }
        true
    }
}

// Exact hexadecimal subnormals don't set ERANGE. Check the exponent of the lowest set bit.
fn underflow(s: &[u8]) -> bool {
    let i = s.iter().take_while(|&&c| space(c) || c == b'-' || c == b'+').count();
    let [b'0', b'x' | b'X', hex @ ..] = &s[i..] else { return s[..s.iter().position(|c| c | 32 == b'e').unwrap_or(s.len())].iter().any(|c| matches!(c, b'1'..=b'9')); };
    let mut e = 0i64;
    let mut low = None;
    let mut frac = false;
    for (i, &c) in hex.iter().enumerate() {
        if c == b'.' { frac = true; continue; }
        if c | 32 == b'p' {
            let mut j = i + 1 + matches!(hex.get(i + 1), Some(b'+' | b'-')) as usize;
            let power = decimal(hex, &mut j).min(1 << 30) as i64;
            e += if hex.get(i + 1) == Some(&b'-') { -power } else { power };
            break;
        }
        if frac { e -= 4; }
        let d = (c as char).to_digit(16).unwrap_or(0);
        if d != 0 { low = Some(d.trailing_zeros() as i64); } else { low = low.map(|l| l + 4); }
    }
    low.is_some_and(|l| l + e < -16445)
}
