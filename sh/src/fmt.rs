// printf, escape decoding, test/[ and [[ ]].
use crate::prelude::*;
use crate::arith::{atoi, itoa};
use crate::ast::*;
use crate::builtins::pat_match;
use crate::{locale::push_utf8, parse::cond_op};
use crate::shell::*;
use crate::{num, sys};
use crate::vars::*;

/// Decodes backslash escapes for echo -e / %b (`echo`: \0nnn octal) or a printf format. True means \c was seen.
pub fn escapes(s: &[u8], echo: bool) -> (B, bool) {
    let mut o = B::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'\\' || i + 1 >= s.len() { o.push(s[i]); i += 1; continue; }
        i = match esc1(s, i + 1, echo, &mut o) { Some(n) => n, None => return (o, true) };
    }
    (o, false)
}
/// Decodes the escape whose letter is at i; returns the index after it, or None for \c.
fn esc1(s: &[u8], i: usize, echo: bool, o: &mut B) -> Option<usize> {
    let c = s[i];
    let mut i = i + 1;
    match c {
        b'n' => o.push(b'\n'), b't' => o.push(b'\t'), b'r' => o.push(b'\r'), b'a' => o.push(7), b'b' => o.push(8), b'f' => o.push(12), b'v' => o.push(11), b'e' | b'E' => o.push(27),
        b'\\' => o.push(b'\\'),
        b'"' | b'\'' | b'?' if !echo => o.push(c),
        b'c' if echo => return None,
        b'0'..=b'7' if !echo || c == b'0' => {
            let mut n = if echo { 0 } else { (c - b'0') as u32 };
            let max = if echo { 3 } else { 2 };
            let mut k = 0;
            while k < max && i < s.len() && (b'0'..=b'7').contains(&s[i]) { n = n * 8 + (s[i] - b'0') as u32; i += 1; k += 1; }
            o.push(n as u8);
        }
        b'x' | b'u' | b'U' => {
            let max = match c { b'x' => 2, b'u' => 4, _ => 8 };
            let (mut n, mut k) = (0u32, 0);
            while k < max && i < s.len() { match (s[i] as char).to_digit(16) { Some(d) => { n = n << 4 | d; i += 1; k += 1; } None => break } }
            if k == 0 { if !echo && c == b'x' { no_hex(); } o.push(b'\\'); o.push(c); } else if c == b'x' { o.push(n as u8); } else { push_utf8(o, n); }
        }
        _ => { o.push(b'\\'); o.push(c); }
    }
    Some(i)
}

struct Pf<'a> { args: &'a [B], i: usize, st: i32 }
impl<'a> Pf<'a> {
    fn next(&mut self) -> Option<&'a [u8]> { let r = self.args.get(self.i).map(|b| &b[..]); if r.is_some() { self.i += 1; } r }
    fn int(&mut self, sh: &mut Shell, max: i128) -> i128 {
        let Some(a) = self.next() else { return 0 };
        if a.is_empty() { sh.err("printf: : invalid number"); self.st = 1; return 0; }
        if matches!(a[0], b'\'' | b'"') { return if a.len() > 1 { let c = crate::locale::decode(a, 1, sh.utf8).0; (if c >= 0xDC00 && c < 0xDD00 { c - 0xDC00 } else { c }) as i128 } else { 0 }; }
        let s = a.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(a.len());
        let (mut j, neg) = match a.get(s) { Some(b'-') => (s + 1, true), Some(b'+') => (s + 1, false), _ => (s, false) };
        let base = if a.get(j) == Some(&b'0') { if matches!(a.get(j + 1), Some(b'x' | b'X')) { j += 2; 16 } else { 8 } } else { 10 };
        let st = j;
        let mut n = 0i128;
        while j < a.len() { match (a[j] as char).to_digit(base) { Some(d) => { n = (n * base as i128 + d as i128).min(1 << 100); j += 1; } None => break } }
        if j < a.len() || j == st { sh.errf(&[b"printf: ", a, if base == 8 && j < a.len() && a[j].is_ascii_digit() { b": invalid octal number" } else { b": invalid number" }]); self.st = 1; }
        let v = if neg { -n } else { n };
        if v > max || v < i64::MIN as i128 { sh.errf(&[b"printf: ", a, b": Numerical result out of range"]); self.st = 1; }
        v
    }
}
/// The length in bytes of the first `n` UTF-8 characters.
fn chars(s: &[u8], n: usize) -> usize { let mut i = 0; for _ in 0..n { if i >= s.len() { break; } i += crate::locale::decode(s, i, true).1; } i }
fn pad(o: &mut B, s: &[u8], width: usize, left: bool) {
    let k = width.saturating_sub(s.len());
    if !left { o.resize(o.len() + k, b' '); }
    o.extend_from_slice(s);
    if left { o.resize(o.len() + k, b' '); }
}
pub fn printf(sh: &mut Shell, a: &[B]) -> i32 {
    let mut i = 1;
    let mut var = None;
    if a.get(i).map_or(false, |x| x.starts_with(b"-v")) { if a[i].len() > 2 { var = Some(a[i][2..].to_vec()); i += 1; } else { var = a.get(i + 1).cloned(); i += 2; } }
    if a.get(i).map_or(false, |x| x == b"--") { i += 1; }
    let Some(f) = a.get(i) else { let _ = sys::write_all(2, b"printf: usage: printf [-v var] format [arguments]\n"); return 2; };
    if a[i].len() > 1 && a[i][0] == b'-' && var.is_none() && i == 1 && a[i][1].is_ascii_alphabetic() { sh.errf(&[b"printf: ", &a[i], b": invalid option"]); return 2; }
    if let Some(v) = &var { let b = sys::find_byte(v, b'[').unwrap_or(v.len()); if !crate::parse::is_name(&v[..b]) { sh.errf(&[b"printf: `", v, b"': not a valid identifier"]); return 2; } }
    let mut p = Pf { args: &a[i + 1..], i: 0, st: 0 };
    let mut o = B::new();
    'all: loop {
        let start = p.i;
        let mut k = 0;
        while k < f.len() {
            let c = f[k];
            if c == b'\\' && k + 1 < f.len() { k = esc1(f, k + 1, false, &mut o).unwrap(); continue; }
            if c != b'%' { let e = f[k..].iter().position(|&c| c == b'%' || c == b'\\').map_or(f.len(), |n| k + n).max(k + 1); o.extend_from_slice(&f[k..e]); k = e; continue; }
            k += 1;
            if f.get(k) == Some(&b'%') { o.push(b'%'); k += 1; continue; }
            let (mut left, mut plus, mut space, mut alt, mut zero, mut group) = (false, false, false, false, false, false);
            while let Some(c) = f.get(k) { match c { b'-' => left = true, b'+' => plus = true, b' ' => space = true, b'#' => alt = true, b'0' => zero = true, b'\'' => group = true, _ => break } k += 1; }
            let mut width = 0i64;
            if f.get(k) == Some(&b'*') { width = p.int(sh, i64::MAX as i128) as i64; k += 1; if width < 0 { left = true; width = -width; } } else { while let Some(c) = f.get(k).filter(|c| c.is_ascii_digit()) { width = width * 10 + (c - b'0') as i64; k += 1; } }
            let mut prec: Option<i64> = None;
            if f.get(k) == Some(&b'.') {
                k += 1;
                if f.get(k) == Some(&b'*') { let n = p.int(sh, i64::MAX as i128) as i64; prec = if n < 0 { None } else { Some(n) }; k += 1; } else { let mut n = 0; while let Some(c) = f.get(k).filter(|c| c.is_ascii_digit()) { n = n * 10 + (c - b'0') as i64; k += 1; } prec = Some(n); }
            }
            let w = width.min(1 << 30) as usize;
            if f.get(k) == Some(&b'(') {
                let e = match sys::find(&f[k..], b")T") { Some(n) => k + n, None => {
                    // Not a time format: warned about and printed as it is, up to its conversion character.
                    let e = sys::find_byte(&f[k..], b')').map_or(f.len(), |n| (k + n + 2).min(f.len()));
                    sh.errf(&[b"printf: warning: `", &f[e - 1..e], b"': invalid time format specification"]);
                    o.push(b'%'); o.extend_from_slice(&f[k..e]); k = e; continue;
                } };
                let fmt = &f[k + 1..e];
                k = e + 2;
                let t = if p.i < p.args.len() { p.int(sh, i64::MAX as i128) as i64 } else { -1 };
                let t = match t { -1 => sys::now(0).sec, -2 => sys::now(0).sec, t => t };
                let r = if fmt.is_empty() { sh.strftime(b"%X", t) } else { sh.strftime(fmt, t) };
                let r = match prec { Some(n) => r[..r.len().min(n as usize)].to_vec(), None => r };
                pad(&mut o, &r, w, left);
                continue;
            }
            let long = f.get(k) == Some(&b'l');
            while matches!(f.get(k), Some(b'l' | b'h' | b'j' | b'z' | b't' | b'L' | b'q')) { if f[k] == b'q' { break; } k += 1; }
            let Some(&c) = f.get(k) else { sh.err("printf: `%': missing format character"); p.st = 1; break 'all; };
            k += 1;
            // %S, %C, %ls and %lc count characters instead of bytes.
            let wide = sh.utf8 && (matches!(c, b'S' | b'C') || long && matches!(c, b's' | b'c'));
            let c = match c { b'S' => b's', b'C' => b'c', c => c };
            match c {
                b's' | b'c' | b'b' | b'q' | b'Q' => {
                    let v = p.next().unwrap_or(b"");
                    let mut stop = false;
                    let v = match c {
                        b'c' => if v.is_empty() { vec![0] } else { v[..if wide { chars(v, 1) } else { 1 }].to_vec() },
                        b'b' => { let (s, t) = escapes_b(v); stop = t; s }
                        b'q' => quote_bs(v, sh.utf8),
                        b'Q' => { let v = match prec.take() { Some(n) => &v[..v.len().min(n as usize)], None => v }; quote_bs(v, sh.utf8) }
                        _ => v.to_vec(),
                    };
                    let v = match prec { Some(n) if c != b'c' => &v[..if wide { chars(&v, n as usize) } else { v.len().min(n as usize) }], _ => &v[..] };
                    let w = if wide && w > 0 { w + v.iter().filter(|&&c| c & 0xC0 == 0x80).count() } else { w };
                    if w == 0 { o.extend_from_slice(v); } else { pad(&mut o, v, w, left); }
                    if stop { break 'all; }
                }
                b'd' | b'i' | b'u' | b'o' | b'x' | b'X' => {
                    let signed = matches!(c, b'd' | b'i');
                    let n = p.int(sh, if signed { i64::MAX as i128 } else { u64::MAX as i128 });
                    let (neg, mag) = if signed { let n = n.clamp(i64::MIN as i128, i64::MAX as i128); (n < 0, n.unsigned_abs() as u64) } else { (false, if n < 0 { n as i64 as u64 } else { n.min(u64::MAX as i128) as u64 }) };
                    let mut d = match c { b'o' => format!("{:o}", mag), b'x' => format!("{:x}", mag), b'X' => format!("{:X}", mag), _ => mag.to_string() };
                    if let Some(pr) = prec { if pr == 0 && mag == 0 { d.clear(); } while (d.len() as i64) < pr { d.insert(0, '0'); } }
                    if group && matches!(c, b'd' | b'i' | b'u') && sh.locale(intern(b"LC_NUMERIC")).starts_with(b"en_") { let mut p = d.len(); while p > 3 { p -= 3; d.insert(p, ','); } }
                    let mut pre = String::new();
                    if neg { pre.push('-'); } else if signed && plus { pre.push('+'); } else if signed && space { pre.push(' '); }
                    if alt && mag != 0 { match c { b'x' => pre.push_str("0x"), b'X' => pre.push_str("0X"), b'o' if !d.starts_with('0') => pre.push('0'), _ => {} } }
                    if zero && !left && prec.is_none() { while pre.len() + d.len() < w { d.insert(0, '0'); } }
                    let r = pre + &d;
                    let k = w.saturating_sub(r.len());
                    if !left { o.resize(o.len() + k, b' '); }
                    o.extend_from_slice(r.as_bytes());
                    if left { o.resize(o.len() + k, b' '); }
                }
                b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => {
                    let v = p.next().unwrap_or(b"0");
                    let mut ld = num::ZERO;
                    if v.is_empty() {} else if matches!(v[0], b'\'' | b'"') {
                        ld = num::parse(&itoa(if v.len() > 1 { crate::locale::decode(v, 1, sh.utf8).0 as i64 } else { 0 })).0;
                    } else {
                        let (n, used) = num::parse(v);
                        ld = n;
                        if used < v.len() { sh.errf(&[b"printf: ", v, b": invalid number"]); p.st = 1; }
                    }
                    num::format(&ld, num::Flags { left, plus, space, alt, zero }, w, prec.map(|p| p.min(1 << 30) as usize), c, &mut o);
                }
                b'n' => { let n = o.len(); if let Some(v) = p.next() { let y = intern(v); let _ = sh.set_var(y, itoa(n as i64)); } }
                _ => { sh.errf(&[b"printf: `", &[c], b"': invalid format character"]); p.st = 1; break 'all; }
            }
        }
        if p.i >= p.args.len() || p.i == start { break; }
    }
    match var {
        Some(v) => {
            let r = match sys::find_byte(&v, b'[') { Some(k) if v.ends_with(b"]") => { let y = sh.deref(intern(&v[..k])); let key = v[k + 1..v.len() - 1].to_vec(); let key = if let Val::Map(_) = sh.vars_val(y) { sh.key_word(&Subscript::new(&key)).unwrap_or(key) } else { key }; sh.set_sub(y, &key, o, false) } _ => sh.set_var(intern(&v), o) };
            if r.is_err() { return 1; }
        }
        None => sh.w(&o),
    }
    p.st
}
/// %b: like echo -e, but \nnn octal works without the leading zero too.
fn no_hex() { let _ = sys::write_all(2, b"printf: missing hex digit for \\x\n"); }
fn escapes_b(s: &[u8]) -> (B, bool) {
    let mut o = B::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'\\' || i + 1 >= s.len() { o.push(s[i]); i += 1; continue; }
        let echo = !matches!(s[i + 1], b'1'..=b'7');
        if s[i + 1] == b'x' && !s.get(i + 2).map_or(false, |c| c.is_ascii_hexdigit()) { no_hex(); }
        i = match esc1(s, i + 1, echo, &mut o) { Some(n) => n, None => return (o, true) };
    }
    (o, false)
}

// ---- test ----
impl Shell {
    fn file_test(&mut self, op: u8, x: &[u8]) -> bool {
        self.flush();
        let st = |f| sys::do_stat(x, f);
        let kind = |k: u32| st(true).map_or(false, |s| s.mode & sys::S_IFMT == k);
        match op {
            b'e' | b'a' => st(true).is_some(),
            b'f' => kind(sys::S_IFREG), b'd' => kind(sys::S_IFDIR), b'p' => kind(sys::S_IFIFO), b'S' => kind(0o140000), b'b' => kind(0o060000), b'c' => kind(0o020000),
            b'h' | b'L' => st(false).map_or(false, |s| s.mode & sys::S_IFMT == 0o120000),
            b's' => st(true).map_or(false, |s| s.size > 0),
            b'r' | b'w' | b'x' => unsafe { sys::faccessat(-100, sys::cstr(x).as_ptr(), match op { b'r' => 4, b'w' => 2, _ => 1 }, 0x200) == 0 },
            b'u' => st(true).map_or(false, |s| s.mode & 0o4000 != 0), b'g' => st(true).map_or(false, |s| s.mode & 0o2000 != 0), b'k' => st(true).map_or(false, |s| s.mode & 0o1000 != 0),
            b'O' => st(true).map_or(false, |s| s.uid == unsafe { sys::geteuid() }), b'G' => st(true).map_or(false, |s| s.gid == unsafe { sys::getegid() }),
            b'N' => st(true).map_or(false, |s| (s.mtime, s.mtimensec) > (s.atime, s.atimensec)),
            _ => false,
        }
    }
    fn unary(&mut self, op: u8, x: &[u8]) -> Result<bool, i32> {
        Ok(match op {
            b'n' => !x.is_empty(),
            b'z' => x.is_empty(),
            b't' => match atoi(x) { Some(n) => unsafe { sys::isatty(n as i32) == 1 }, None => { self.errf(&[x, b": integer expression expected"]); return Err(2); } },
            b'v' => {
                if let (Some(k), true) = (sys::find_byte(x, b'['), x.ends_with(b"]")) {
                    let v = self.deref(intern(&x[..k]));
                    let key = x[k + 1..x.len() - 1].to_vec();
                    if v.is_dynamic() { self.refresh(v); }
                    match self.vars_val(v) {
                        Val::Map(m) => { if m.get(&key).is_some() { true } else if key == b"@" { m.len() > 0 } else { let k = self.key_word(&Subscript::new(&key)).unwrap_or(key); self.get_key(v, &k).is_some() } }
                        Val::Arr(a) if key == b"@" || key == b"*" => !a.0.is_empty(),
                        Val::Unset => false,
                        _ => match self.arith_text(&key) { Ok(i) => self.get_idx(v, i).is_some(), Err(m) => { self.err(&m); return Err(1); } },
                    }
                } else if let Some(n) = atoi(x) { n == 0 || n as usize <= self.params.len() && n > 0 } else { self.get_var(intern(x)).is_some() }
            }
            b'o' => self.o.clone().table().iter().any(|t| t.0.as_bytes() == x && *t.2),
            b'R' => self.at(intern(x)) & NAMEREF != 0,
            _ => self.file_test(op, x),
        })
    }
    fn times_cmp(&mut self, op: COp, a: &[u8], b: &[u8]) -> bool {
        self.flush();
        let (x, y) = (sys::do_stat(a, true), sys::do_stat(b, true));
        match (op, x, y) {
            (COp::Ef, Some(x), Some(y)) => x.dev == y.dev && x.ino == y.ino,
            (COp::Nt, Some(x), Some(y)) => (x.mtime, x.mtimensec) > (y.mtime, y.mtimensec),
            (COp::Ot, Some(x), Some(y)) => (x.mtime, x.mtimensec) < (y.mtime, y.mtimensec),
            (COp::Nt, Some(_), None) | (COp::Ot, None, Some(_)) => true,
            _ => false,
        }
    }
    fn num_cmp(op: COp, x: i64, y: i64) -> bool {
        match op { COp::NumEq => x == y, COp::NumNe => x != y, COp::NumLt => x < y, COp::NumLe => x <= y, COp::NumGt => x > y, _ => x >= y }
    }
    fn trace_test(&mut self, parts: &[&[u8]]) {
        if !self.o.xtrace { return; }
        let v: Vec<&[u8]> = parts.iter().map(|p| if p.is_empty() { &b"''"[..] } else { p }).collect();
        self.trace(&[b"[[ ", &v.join(&b' ')[..], b" ]]"].concat());
    }
    pub fn cond(&mut self, c: &Cond) -> Result<bool, i32> {
        Ok(match c {
            Cond::Or(a, b) => self.cond(a)? || self.cond(b)?,
            Cond::And(a, b) => self.cond(a)? && self.cond(b)?,
            Cond::Not(a) => !self.cond(a)?,
            Cond::Group(a) => self.cond(a)?,
            Cond::Str(w) => { let x = self.expand_str(w).map_err(|_| 1)?; self.trace_test(&[b"-n", &x]); !x.is_empty() }
            Cond::Un(op, w) => { let x = self.expand_str(w).map_err(|_| 1)?; self.trace_test(&[&[b'-', *op], &x]); self.unary(*op, &x)? }
            Cond::Bin(op, a, b) => {
                let x = self.expand_str(a).map_err(|_| 1)?;
                if self.o.xtrace {
                    let y = match op { COp::Eq | COp::EqEq | COp::Ne => self.expand_pattern(b), COp::Match => self.expand_regex(b), _ => self.expand_str(b) }.map_err(|_| 1)?;
                    let o = crate::print::cond_name(*op);
                    self.trace_test(&[&x, o, &y]);
                }
                match op {
                    COp::Eq | COp::EqEq | COp::Ne => {
                        let r = match &b.parts[..] {
                            [Part::Lit(l)] if b.fl & W_GLOB == 0 && !l.contains(&b'(') && !l.contains(&b'\\') && !self.so[so::nocasematch] => l[..] == x[..],
                            _ => { let p = self.expand_pattern(b).map_err(|_| 1)?; pat_match(self, &p, &x) }
                        };
                        r == (*op != COp::Ne)
                    }
                    COp::Match => { let p = self.expand_regex(b).map_err(|_| 1)?; self.regex(&x, &p)? }
                    COp::Lt | COp::Gt => { let y = self.expand_str(b).map_err(|_| 1)?; let o = self.collate(&x, &y); if *op == COp::Lt { o.is_lt() } else { o.is_gt() } }
                    COp::Nt | COp::Ot | COp::Ef => { let y = self.expand_str(b).map_err(|_| 1)?; self.times_cmp(*op, &x, &y) }
                    _ => {
                        let y = self.expand_str(b).map_err(|_| 1)?;
                        let mut ev = |t: &[u8]| self.str_int(t).map_err(|m| { if !m.is_empty() { self.err(&m); } 1 });
                        let (x, y) = (ev(&x)?, ev(&y)?);
                        Self::num_cmp(*op, x, y)
                    }
                }
            }
        })
    }
    fn collate(&mut self, a: &[u8], b: &[u8]) -> core::cmp::Ordering {
        if self.use_locale(1) { crate::locale::compare(a, b, crate::locale::cur(1)) } else { a.cmp(b) }
    }
    fn regex(&mut self, s: &[u8], p: &[u8]) -> Result<bool, i32> {
        use crate::{locale::{cur, Coll}, regex::{Mode, Regex}};
        self.use_locale(0);
        self.use_locale(1);
        let o = Mode { utf8: cur(0).utf8, coll: if cur(1).iso { Coll::Iso } else { Coll::Code }, icase: self.so[so::nocasematch] };
        let k = match self.reg.iter().position(|r| r.1 == o && r.0 == p) {
            Some(k) => k,
            None => {
                let Some(r) = Regex::new(p, o) else { self.errf(&[b"[[: invalid regular expression `", p, b"'"]); return Err(2); };
                if self.reg.len() >= 16 { self.reg.remove(0); }
                self.reg.push((p.to_vec(), o, r));
                self.reg.len() - 1
            }
        };
        let m = self.reg[k].2.exec(s);
        let v = m.iter().flatten().map(|g| g.map_or(B::new(), |(a, b)| s[a..b].to_vec())).collect();
        self.var(s::BASH_REMATCH).val = Val::Arr(Arr::from_list(v));
        Ok(m.is_some())
    }
    fn t_bin(&mut self, a: &[u8], op: &[u8], b: &[u8]) -> Result<bool, i32> {
        let Some(o) = cond_op(op).filter(|o| *o != COp::Match) else { self.errf(&[b"test: ", op, b": binary operator expected"]); return Err(2); };
        Ok(match o {
            COp::Eq | COp::EqEq => a == b, COp::Ne => a != b, COp::Lt => self.collate(a, b).is_lt(), COp::Gt => self.collate(a, b).is_gt(),
            COp::Nt | COp::Ot | COp::Ef => self.times_cmp(o, a, b),
            _ => {
                let mut n = [0; 2];
                for (i, x) in [a, b].into_iter().enumerate() { match atoi(x) { Some(v) => n[i] = v, None => { self.errf(&[b"test: ", x, b": integer expected"]); return Err(2); } } }
                Self::num_cmp(o, n[0], n[1])
            }
        })
    }
    fn t_args(&mut self, a: &[B]) -> Result<bool, i32> {
        let un = |x: &[u8]| x.len() == 2 && x[0] == b'-' && b"abcdefghknoprstuvwxzGLNORS".contains(&x[1]);
        match a.len() {
            0 => return Ok(false),
            1 => return Ok(!a[0].is_empty()),
            2 => {
                if a[0] == b"!" { return Ok(a[1].is_empty()); }
                if un(&a[0]) { return self.unary(a[0][1], &a[1]); }
                self.errf(&[b"test: ", &a[0], b": unary operator expected"]);
                return Err(2);
            }
            3 => {
                if cond_op(&a[1]).map_or(false, |o| o != COp::Match) { return self.t_bin(&a[0], &a[1], &a[2]); }
                if a[1] == b"-a" { return Ok(!a[0].is_empty() && !a[2].is_empty()); }
                if a[1] == b"-o" { return Ok(!a[0].is_empty() || !a[2].is_empty()); }
                if a[0] == b"!" { return Ok(!self.t_args(&a[1..])?); }
                if a[0] == b"(" && a[2] == b")" { return Ok(!a[1].is_empty()); }
                self.errf(&[b"test: ", &a[1], b": binary operator expected"]);
                return Err(2);
            }
            4 => {
                if a[0] == b"!" { return Ok(!self.t_args(&a[1..])?); }
                if a[0] == b"(" && a[3] == b")" { return self.t_args(&a[1..3]); }
            }
            _ => {}
        }
        let mut i = 0;
        let r = self.t_or(a, &mut i)?;
        if i < a.len() { self.err("test: too many arguments"); return Err(2); }
        Ok(r)
    }
    fn t_or(&mut self, a: &[B], i: &mut usize) -> Result<bool, i32> { let mut r = self.t_and(a, i)?; while a.get(*i).map_or(false, |x| x == b"-o") { *i += 1; r |= self.t_and(a, i)?; } Ok(r) }
    fn t_and(&mut self, a: &[B], i: &mut usize) -> Result<bool, i32> { let mut r = self.t_not(a, i)?; while a.get(*i).map_or(false, |x| x == b"-a") { *i += 1; r &= self.t_not(a, i)?; } Ok(r) }
    fn t_not(&mut self, a: &[B], i: &mut usize) -> Result<bool, i32> {
        let Some(x) = a.get(*i) else { self.err("test: argument expected"); return Err(2) };
        if x == b"!" && *i + 1 < a.len() { *i += 1; return Ok(!self.t_not(a, i)?); }
        if *i + 2 < a.len() && cond_op(&a[*i + 1]).map_or(false, |o| o != COp::Match) { *i += 3; return self.t_bin(&a[*i - 3], &a[*i - 2], &a[*i - 1]); }
        if x == b"(" { *i += 1; let r = self.t_or(a, i)?; if a.get(*i).map_or(true, |x| x != b")") { self.err("test: `)' expected"); return Err(2); } *i += 1; return Ok(r); }
        if x.len() == 2 && x[0] == b'-' && x[1].is_ascii_alphabetic() && *i + 1 < a.len() && x != b"-a" && x != b"-o" { *i += 2; return self.unary(a[*i - 2][1], &a[*i - 1]); }
        *i += 1;
        Ok(!a[*i - 1].is_empty())
    }
}
pub fn test(sh: &mut Shell, a: &[B]) -> i32 {
    let mut e = a.len();
    if a[0] == b"[" { if a.len() < 2 || a[e - 1] != b"]" { sh.err("[: missing `]'"); return 2; } e -= 1; }
    match sh.t_args(&a[1..e]) { Ok(b) => !b as i32, Err(n) => n }
}
