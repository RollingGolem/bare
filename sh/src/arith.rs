// Arithmetic: a small compiler to a tree, and its evaluator.
use crate::prelude::*;
use crate::ast::*;
use crate::parse::{is_name_char, is_name_start, P};
use crate::shell::Shell;
use crate::vars::*;

#[derive(Debug, Clone)]
pub enum AE {
    Num(i64),
    Hole(u32),
    Get(Box<LV>),
    Set(Box<(LV, AE)>),
    Op(u8, Box<(LV, AE)>), // compound assignment
    Inc(Box<LV>, i64, bool), // delta, prefix
    Un(u8, Box<AE>),
    Bin(u8, Box<(AE, AE)>),
    Cond(Box<(AE, AE, AE)>),
}
#[derive(Debug, Clone)]
pub enum LV { V(Sym), E(Sym, Subscript) }
enum Loc { I(Sym, i64), K(Sym, B) }
pub type AR = Result<i64, String>;

const POW: u8 = 1; const SHL: u8 = 2; const SHR: u8 = 3; const LE: u8 = 4; const GE: u8 = 5; const EQ: u8 = 6; const NE: u8 = 7; const AND: u8 = 8; const OR: u8 = 9;

pub fn itoa(n: i64) -> B {
    let mut b = [0u8; 20];
    let mut i = 20;
    let mut u = n.unsigned_abs();
    while u >= 100 { let d = u % 100; u /= 100; i -= 2; b[i] = b'0' + (d / 10) as u8; b[i + 1] = b'0' + (d % 10) as u8; }
    if u >= 10 { i -= 2; b[i] = b'0' + (u / 10) as u8; b[i + 1] = b'0' + (u % 10) as u8; } else { i -= 1; b[i] = b'0' + u as u8; }
    let mut v = B::with_capacity(20 - i + 1);
    if n < 0 { v.push(b'-'); }
    v.extend_from_slice(&b[i..]);
    v
}
/// Parses canonical decimal (no leading zeros or signs except a lone minus when allowed).
fn plain_int(s: &[u8], neg: bool) -> Option<i64> {
    let (d, m) = if neg && s.len() > 1 && s[0] == b'-' { (&s[1..], true) } else { (s, false) };
    if d.is_empty() || d.len() > 18 || d[0] == b'0' && d.len() > 1 { return None; }
    let mut n = 0i64;
    for &c in d { if !c.is_ascii_digit() { return None; } n = n * 10 + (c - b'0') as i64; }
    Some(if m { -n } else { n })
}
pub fn atoi(s: &[u8]) -> Option<i64> {
    let t = s.strip_prefix(b"+").unwrap_or(s);
    core::str::from_utf8(t).ok()?.trim_matches(|c: char| c.is_ascii_whitespace()).parse().ok()
}

/// `maps`: arrays whose subscript only makes sense as an associative key.
struct Ap<'a> { s: &'a [u8], i: usize, holed: Vec<Sym>, maps: Vec<Sym>, fail: bool }
type PR = Result<AE, String>;
impl<'a> Ap<'a> {
    fn ws(&mut self) { while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() { self.i += 1; } }
    fn c(&self) -> u8 { *self.s.get(self.i).unwrap_or(&0) }
    fn at(&self, o: usize) -> u8 { *self.s.get(self.i + o).unwrap_or(&0) }
    fn err<T>(&self, m: &str) -> Result<T, String> {
        Err(format!("{}: {} (error token is \"{}\")", String::from_utf8_lossy(self.s), m, String::from_utf8_lossy(&self.s[self.i.min(self.s.len())..])))
    }
    fn comma(&mut self) -> PR {
        let mut l = self.assign()?;
        loop {
            self.ws();
            if self.c() != b',' { return Ok(l); }
            self.i += 1;
            l = AE::Bin(b',', Box::new((l, self.assign()?)));
        }
    }
    fn assign(&mut self) -> PR {
        let l = self.cond()?;
        self.ws();
        let (op, n) = match (self.c(), self.at(1), self.at(2)) {
            (b'=', c, _) if c != b'=' => (0, 1),
            (b'<', b'<', b'=') => (SHL, 3),
            (b'>', b'>', b'=') => (SHR, 3),
            (c, b'=', _) if b"+-*/%&|^".contains(&c) => (c, 2),
            _ => return Ok(l),
        };
        let lv = match l { AE::Get(lv) => *lv, _ => return self.err("attempted assignment to non-variable") };
        self.i += n;
        let r = self.assign()?;
        Ok(if op == 0 { AE::Set(Box::new((lv, r))) } else { AE::Op(op, Box::new((lv, r))) })
    }
    fn cond(&mut self) -> PR {
        let c = self.bin(0)?;
        self.ws();
        if self.c() != b'?' { return Ok(c); }
        self.i += 1;
        let a = self.comma()?;
        self.ws();
        if self.c() != b':' { return self.err("`:' expected for conditional expression"); }
        self.i += 1;
        let b = self.assign_or_cond()?;
        Ok(AE::Cond(Box::new((c, a, b))))
    }
    fn assign_or_cond(&mut self) -> PR { self.cond() }
    /// Next binary operator as (op, precedence, length).
    fn op(&mut self) -> Option<(u8, u8, usize)> {
        self.ws();
        let (a, b, c) = (self.c(), self.at(1), self.at(2));
        Some(match (a, b) {
            (b'|', b'|') => (OR, 1, 2),
            (b'&', b'&') => (AND, 2, 2),
            (b'|', _) if b != b'=' => (b'|', 3, 1),
            (b'^', _) if b != b'=' => (b'^', 4, 1),
            (b'&', _) if b != b'=' => (b'&', 5, 1),
            (b'=', b'=') => (EQ, 6, 2),
            (b'!', b'=') => (NE, 6, 2),
            (b'<', b'<') if c != b'=' => (SHL, 8, 2),
            (b'>', b'>') if c != b'=' => (SHR, 8, 2),
            (b'<', b'=') => (LE, 7, 2),
            (b'>', b'=') => (GE, 7, 2),
            (b'<', _) if b != b'<' => (b'<', 7, 1),
            (b'>', _) if b != b'>' => (b'>', 7, 1),
            (b'*', b'*') => (POW, 11, 2),
            (b'+' | b'-', _) if b != b'=' => (a, 9, 1),
            (b'*' | b'/' | b'%', _) if b != b'=' => (a, 10, 1),
            _ => return None,
        })
    }
    fn bin(&mut self, min: u8) -> PR {
        let mut l = self.unary()?;
        while let Some((op, p, n)) = self.op() {
            if p < min || p == 0 { break; }
            self.i += n;
            let r = self.bin(if op == POW { p } else { p + 1 })?;
            l = AE::Bin(op, Box::new((l, r)));
        }
        Ok(l)
    }
    fn unary(&mut self) -> PR {
        self.ws();
        let c = self.c();
        match c {
            b'+' | b'-' if self.at(1) == c => {
                let save = self.i;
                self.i += 2;
                self.ws();
                if is_name_start(self.c()) { match self.primary()? { AE::Get(lv) => return Ok(AE::Inc(lv, if c == b'+' { 1 } else { -1 }, true)), AE::Inc(..) => return self.err("assignment requires lvalue"), _ => {} } }
                self.i = save + 1;
                Ok(AE::Un(c, Box::new(self.unary()?)))
            }
            b'!' | b'~' | b'-' | b'+' => { self.i += 1; Ok(AE::Un(c, Box::new(self.unary()?))) }
            _ => self.primary(),
        }
    }
    fn primary(&mut self) -> PR {
        self.ws();
        let c = self.c();
        if c == b'(' {
            self.i += 1;
            let e = self.comma()?;
            self.ws();
            if self.c() != b')' { return self.err("missing `)'"); }
            self.i += 1;
            return Ok(e);
        }
        if c == 1 && self.i < self.s.len() {
            let n = self.at(1) as u32 - 2;
            if self.i > 0 && glue(self.s[self.i - 1]) || glue(self.at(2)) || self.at(2) == 1 { self.fail = true; }
            self.i += 2;
            return Ok(AE::Hole(n));
        }
        if c.is_ascii_digit() { return self.number(); }
        if is_name_start(c) {
            let s = self.i;
            while is_name_char(self.c()) { self.i += 1; }
            if self.c() == 1 { self.fail = true; }
            let v = intern(&self.s[s..self.i]);
            let mut lv = LV::V(v);
            if self.c() == b'[' {
                let (mut d, mut j) = (0, self.i);
                while j < self.s.len() { match self.s[j] { b'[' => d += 1, b']' => { d -= 1; if d == 0 { break; } } _ => {} } j += 1; }
                if j >= self.s.len() { return self.err("bad array subscript"); }
                let sub = &self.s[self.i + 1..j];
                if sub.contains(&1) { self.holed.push(v); }
                let sb = Subscript::new(sub);
                // Compiled in place so that holes refer to the enclosing expression.
                let mut p = Ap { s: sub, i: 0, holed: vec![], maps: vec![], fail: false };
                let mut key_only = sub.contains(&1);
                if let Ok(e) = p.comma() { p.ws(); if p.i >= sub.len() && !p.fail {
                    key_only = false;
                    self.holed.append(&mut p.holed);
                    self.maps.append(&mut p.maps);
                    let _ = sb.arith.code.set(alloc::rc::Rc::new(ACode { parts: Box::new([]), ae: Some(e), holed: vec![], maps: vec![] }));
                } }
                if key_only { self.maps.push(v); }
                lv = LV::E(v, sb);
                self.i = j + 1;
            }
            let save = self.i;
            self.ws();
            if matches!(self.c(), b'+' | b'-') && self.at(1) == self.c() {
                let d = if self.c() == b'+' { 1 } else { -1 };
                self.i += 2;
                return Ok(AE::Inc(Box::new(lv), d, false));
            }
            self.i = save;
            return Ok(AE::Get(Box::new(lv)));
        }
        if self.i >= self.s.len() { self.err("syntax error: operand expected") } else { self.err("arithmetic syntax error: operand expected") }
    }
    fn number(&mut self) -> PR {
        let s = self.i;
        while { let c = self.c(); c.is_ascii_alphanumeric() || matches!(c, b'#' | b'@' | b'_') } { self.i += 1; }
        if self.c() == 1 { self.fail = true; }
        let t = &self.s[s..self.i];
        let (base, d) = if let Some(h) = t.iter().position(|&c| c == b'#') {
            let b = atoi(&t[..h]).unwrap_or(0);
            if !(2..=64).contains(&b) { self.i = s; return self.err("invalid arithmetic base"); }
            if h + 1 == t.len() { self.i = s; return self.err("invalid integer constant"); }
            (b, &t[h + 1..])
        } else if t.len() > 1 && t[0] == b'0' && matches!(t[1], b'x' | b'X') { (16, &t[2..]) }
        else if t.len() > 1 && t[0] == b'0' { (8, &t[1..]) } else { (10, t) };
        let mut n = 0i64;
        for &c in d {
            let v = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'z' => c - b'a' + 10,
                b'A'..=b'Z' => if base <= 36 { c - b'A' + 10 } else { c - b'A' + 36 },
                b'@' => 62, b'_' => 63, _ => 99,
            } as i64;
            if v >= base { self.i = s; return self.err("value too great for base"); }
            n = n.wrapping_mul(base).wrapping_add(v);
        }
        Ok(AE::Num(n))
    }
}
fn glue(c: u8) -> bool { is_name_char(c) || c == b'#' || c == b'@' || c == b'.' }

fn compile(s: &[u8]) -> Result<(Option<AE>, Vec<Sym>, Vec<Sym>), String> {
    let mut p = Ap { s, i: 0, holed: vec![], maps: vec![], fail: false };
    p.ws();
    if p.i >= s.len() { return Ok((Some(AE::Num(0)), vec![], vec![])); }
    let e = p.comma()?;
    p.ws();
    if p.i < s.len() { return p.err("arithmetic syntax error in expression"); }
    Ok((if p.fail { None } else { Some(e) }, p.holed, p.maps))
}
fn acode(a: &Arith) -> Result<&alloc::rc::Rc<ACode>, String> {
    if let Some(c) = a.code.get() { return Ok(c); }
    let r = if a.raw.iter().any(|c| matches!(c, b'$' | b'`' | b'"' | b'\\')) {
        let w = P::parse_dq_text(&a.raw, false, true).map_err(|e| e.msg)?;
        let parts = match w.parts.into_vec().pop() { Some(Part::DQ(p)) => p, _ => Box::new([]) };
        let mut t = B::new();
        let mut n = 0u32;
        for p in parts.iter() { match p { Part::Lit(l) => t.extend_from_slice(l), _ => { t.push(1); t.push((n + 2).min(255) as u8); n += 1; } } }
        // A failure here may be an artefact of the holes; the text path then reports the real error.
        let (ae, holed, maps) = if n > 200 { (None, vec![], vec![]) } else { compile(&t).unwrap_or((None, vec![], vec![])) };
        ACode { parts, ae, holed, maps }
    } else {
        let (ae, holed, maps) = compile(&a.raw)?;
        ACode { parts: Box::new([]), ae, holed, maps }
    };
    Ok(a.code.get_or_init(|| alloc::rc::Rc::new(r)))
}

fn binop(op: u8, a: i64, b: i64) -> Result<i64, &'static str> {
    Ok(match op {
        b'+' => a.wrapping_add(b), b'-' => a.wrapping_sub(b), b'*' => a.wrapping_mul(b),
        b'/' => { if b == 0 { return Err("division by 0"); } a.wrapping_div(b) }
        b'%' => { if b == 0 { return Err("division by 0"); } a.wrapping_rem(b) }
        SHL => a.wrapping_shl(b as u32), SHR => a.wrapping_shr(b as u32),
        LE => (a <= b) as i64, GE => (a >= b) as i64, EQ => (a == b) as i64, NE => (a != b) as i64,
        b'<' => (a < b) as i64, b'>' => (a > b) as i64, b'&' => a & b, b'|' => a | b, b'^' => a ^ b,
        POW => {
            if b < 0 { return Err("exponent less than 0"); }
            let (mut r, mut x, mut e) = (1i64, a, b);
            while e > 0 { if e & 1 == 1 { r = r.wrapping_mul(x); } x = x.wrapping_mul(x); e >>= 1; }
            r
        }
        _ => b,
    })
}

impl Shell {
    pub fn arith(&mut self, a: &Arith) -> AR {
        let code = acode(a)?;
        if code.parts.is_empty() {
            if let Some(e) = &code.ae { return self.ae(e).map_err(|m| ctx(m, &a.raw)); }
        }
        if code.ae.is_some() && !(code.holed.is_empty() && code.maps.is_empty()) && code.maps.iter().all(|&v| self.is_assoc(v)) && code.holed.iter().chain(&code.maps).any(|&v| self.is_assoc(v)) { return self.arith_keys(a, code); }
        let base = self.holes.len();
        let mut texts: Vec<B> = Vec::new();
        let mut plain = code.ae.is_some() && code.maps.is_empty();
        for p in code.parts.iter() {
            if let Part::Lit(_) = p { continue; }
            if let (Part::Var(v), true) = (p, plain && texts.is_empty()) {
                if let Val::Str(s) = self.vars_val(*v) { if let Some(n) = plain_int(s, false) { self.holes.push(n); continue; } }
            }
            // First non-trivial operand: recover the texts of the earlier ones.
            if texts.is_empty() { for h in &self.holes[base..] { texts.push(itoa(*h)); } }
            let t = match self.expand_part_str(p) { Ok(t) => t, Err(_) => { self.holes.truncate(base); return Err(String::new()); } };
            match plain_int(&t, false) { Some(n) => self.holes.push(n), None => { plain = false; self.holes.push(0) } }
            texts.push(t);
        }
        if plain {
            let r = self.ae_based(code.ae.as_ref().unwrap(), base);
            self.holes.truncate(base);
            return r.map_err(|m| ctx(m, &a.raw));
        }
        if texts.is_empty() { for h in &self.holes[base..] { texts.push(itoa(*h)); } }
        self.holes.truncate(base);
        let mut s = B::new();
        let mut it = texts.iter();
        for p in code.parts.iter() { match p { Part::Lit(l) => s.extend_from_slice(l), _ => s.extend_from_slice(it.next().unwrap()) } }
        self.arith_text(&s)
    }
    fn is_assoc(&self, v: Sym) -> bool { matches!(self.vars_val(self.deref(v)), Val::Map(_)) }
    /// Evaluates an expression that uses expansions as associative keys: a key is taken as it is, never parsed again.
    fn arith_keys(&mut self, a: &Arith, code: &ACode) -> AR {
        let base = self.holes.len();
        let mut t = Vec::new();
        for p in code.parts.iter() {
            if let Part::Lit(_) = p { continue; }
            match self.expand_part_str(p) { Ok(x) => { self.holes.push(0); t.push(x); } Err(_) => { self.holes.truncate(base); return Err(String::new()); } }
        }
        let old = core::mem::replace(&mut self.hole_txt, t);
        let r = self.ae_based(code.ae.as_ref().unwrap(), base);
        self.hole_txt = old;
        self.holes.truncate(base);
        r.map_err(|m| ctx(m, &a.raw))
    }
    /// The key named by a subscript inside arithmetic.
    fn arith_key(&mut self, sb: &Subscript) -> Result<B, String> {
        let raw = &sb.arith.raw;
        if raw.contains(&1) {
            let mut o = B::new();
            let mut i = 0;
            while i < raw.len() { if raw[i] == 1 { if let Some(t) = self.hole_txt.get(raw[i + 1] as usize - 2) { o.extend_from_slice(t); } i += 2; } else { o.push(raw[i]); i += 1; } }
            return Ok(o);
        }
        if raw.iter().any(|c| matches!(c, b'"' | b'\'' | b'$' | b'`' | b'\\')) { return self.key_word(sb).map_err(|_| String::new()); }
        Ok(raw.to_vec())
    }
    fn ae_based(&mut self, e: &AE, base: usize) -> AR {
        let old = core::mem::replace(&mut self.hole_base, base);
        let r = self.ae(e);
        self.hole_base = old;
        r
    }
    /// Evaluates text that has already been expanded.
    pub fn arith_text(&mut self, s: &[u8]) -> AR {
        if let Some(n) = plain_int(s, true) { return Ok(n); }
        let (ae, ..) = compile(s)?;
        self.arith_depth += 1;
        let r = if self.arith_depth > 512 { Err("expression recursion level exceeded".into()) } else { self.ae(&ae.unwrap_or(AE::Num(0))) };
        self.arith_depth -= 1;
        r.map_err(|m| ctx(m, s))
    }
    pub fn str_int(&mut self, s: &[u8]) -> AR {
        if let Some(n) = plain_int(s, true) { return Ok(n); }
        if s.is_empty() { return Ok(0); }
        self.arith_text(s)
    }
    /// Works out an element's subscript once, for operators that both read and write it.
    fn locate(&mut self, lv: &LV) -> Result<Loc, String> {
        let LV::E(v, sub) = lv else { unreachable!() };
        let v = self.deref(*v);
        Ok(if let Val::Map(_) = self.vars_val(v) { Loc::K(v, self.arith_key(sub)?) } else { Loc::I(v, self.arith(&sub.arith)?) })
    }
    fn get_loc(&mut self, l: &Loc) -> AR {
        let (v, s) = match l { Loc::I(v, i) => (*v, self.get_idx(*v, *i)), Loc::K(v, k) => (*v, self.get_key(*v, k)) };
        match s { Some(s) => self.str_int(&s), None if self.o.nounset => { let _ = self.unbound(v.name()); Err(String::new()) } None => Ok(0) }
    }
    fn put_loc(&mut self, l: &Loc, n: i64) -> AR {
        match l { Loc::I(v, i) => self.set_idx(*v, *i, itoa(n), false), Loc::K(v, k) => self.set_key(*v, k, itoa(n), false) }.map_err(|_| String::new())?;
        Ok(n)
    }
    fn get(&mut self, lv: &LV) -> AR {
        let v = match lv { LV::V(v) | LV::E(v, _) => self.deref(*v) };
        if let LV::V(_) = lv {
            if let Val::Str(s) = self.vars_val(v) {
                if let Some(n) = plain_int(s, true) { return Ok(n); }
            }
            let s = self.get_var(v).map(|s| s.to_vec());
            return match s {
                Some(s) => self.str_int(&s),
                None if self.o.nounset => { let _ = self.unbound(v.name()); Err(String::new()) }
                None => Ok(0),
            };
        }
        let l = self.locate(lv)?;
        self.get_loc(&l)
    }
    fn put(&mut self, lv: &LV, n: i64) -> AR {
        match lv {
            LV::V(v) => { let v = self.deref(*v); self.set_int(v, n)?; }
            _ => { let l = self.locate(lv)?; self.put_loc(&l, n)?; }
        }
        Ok(n)
    }
    fn ae(&mut self, e: &AE) -> AR {
        Ok(match e {
            AE::Num(n) => *n,
            AE::Hole(i) => match self.hole_txt.get(*i as usize) { None => self.holes[self.hole_base + *i as usize], Some(t) => { let t = t.clone(); self.str_int(&t)? } },
            AE::Get(lv) => self.get(lv)?,
            AE::Set(b) => { let n = self.ae(&b.1)?; self.put(&b.0, n)? }
            AE::Op(op, b) if matches!(b.0, LV::E(..)) => { let l = self.locate(&b.0)?; let x = self.get_loc(&l)?; let r = self.ae(&b.1)?; let n = binop(*op, x, r)?; self.put_loc(&l, n)? }
            AE::Inc(lv, d, pre) if matches!(**lv, LV::E(..)) => { let l = self.locate(lv)?; let a = self.get_loc(&l)?; self.put_loc(&l, a.wrapping_add(*d))?; if *pre { a.wrapping_add(*d) } else { a } }
            AE::Op(op, b) => {
                let a = self.get(&b.0)?;
                let r = self.ae(&b.1)?;
                let n = binop(*op, a, r)?;
                self.put(&b.0, n)?
            }
            AE::Inc(lv, d, pre) => { let a = self.get(lv)?; self.put(lv, a.wrapping_add(*d))?; if *pre { a.wrapping_add(*d) } else { a } }
            AE::Un(op, a) => { let a = self.ae(a)?; match op { b'!' => (a == 0) as i64, b'~' => !a, b'-' => a.wrapping_neg(), _ => a } }
            AE::Bin(AND, b) => (self.ae(&b.0)? != 0 && self.ae(&b.1)? != 0) as i64,
            AE::Bin(OR, b) => (self.ae(&b.0)? != 0 || self.ae(&b.1)? != 0) as i64,
            AE::Bin(op, b) => { let x = self.ae(&b.0)?; let y = self.ae(&b.1)?; binop(*op, x, y)? }
            AE::Cond(b) => if self.ae(&b.0)? != 0 { self.ae(&b.1)? } else { self.ae(&b.2)? },
        })
    }
}
fn ctx(m: String, raw: &[u8]) -> String {
    if m == "division by 0" || m.starts_with("exponent") { format!("{}: {}", String::from_utf8_lossy(raw), m) } else { m }
}
