// Word expansion: braces, tilde, parameters, substitutions, splitting and globbing.
use crate::prelude::*;
use crate::locale::decode;
use crate::arith::{atoi, itoa};
use crate::ast::*;
use crate::parse::{ansi_c, is_name, P};
use crate::pattern::*;
use crate::shell::*;
use crate::{locale as loc, sys};
use crate::vars::*;
use alloc::rc::Rc;
use core::cell::OnceCell;

#[derive(Clone, Copy, PartialEq)]
pub enum M { Split, Plain, Pattern, Regex, Rep }
pub struct Sink { mode: M, pub out: Vec<B>, cur: B, q: Vec<(usize, usize)>, has: bool, glob: bool, empty_at: bool, ext: bool, noglob: bool }
type X = Result<(), ()>;

/// True if a regex under construction ends inside a bracket expression, where backslash is literal.
fn in_bracket(r: &[u8]) -> bool {
    let mut i = 0;
    while i < r.len() {
        if r[i] == b'\\' { i += 2; continue; }
        if r[i] == b'[' {
            i += 1;
            if r.get(i) == Some(&b'^') { i += 1; }
            let s = i;
            loop {
                match r.get(i) {
                    None => return true,
                    Some(b']') if i > s => break,
                    Some(b'[') if matches!(r.get(i + 1), Some(b':' | b'.' | b'=')) => { match sys::find(&r[i + 2..], &[r[i + 1], b']']) { Some(n) => i += n + 4, None => return true } }
                    _ => i += 1,
                }
            }
        }
        i += 1;
    }
    false
}
impl Sink {
    pub fn new(mode: M, sh: &Shell) -> Sink { Sink { mode, out: Vec::new(), cur: B::new(), q: Vec::new(), has: false, glob: false, empty_at: false, ext: sh.so[so::extglob], noglob: sh.o.noglob } }
    fn quoted(&mut self, b: &[u8]) {
        self.has = true;
        match self.mode {
            M::Plain => self.cur.extend_from_slice(b),
            M::Split => {
                let n = self.cur.len();
                self.cur.extend_from_slice(b);
                match self.q.last_mut() { Some(l) if l.1 == n => l.1 += b.len(), _ => self.q.push((n, n + b.len())) }
            }
            M::Pattern => for &c in b { if !(c.is_ascii_alphanumeric() || c >= 0x80) { self.cur.push(b'\\'); } self.cur.push(c); },
            M::Regex => for &c in b { if !in_bracket(&self.cur) && b"\\.[]()*+?{}|^$".contains(&c) { self.cur.push(b'\\'); } self.cur.push(c); },
            M::Rep => for &c in b { if matches!(c, b'&' | b'\\') { self.cur.push(b'\\'); } self.cur.push(c); },
        }
    }
    fn lit(&mut self, b: &[u8]) {
        self.has = true;
        if self.mode == M::Split { self.scan(b); }
        self.cur.extend_from_slice(b);
    }
    fn scan(&mut self, b: &[u8]) {
        if !self.glob && !self.noglob { self.glob = b.iter().any(|&c| matches!(c, b'*' | b'?' | b'[') || c == b'(' && self.ext); }
    }
    /// An unquoted expansion result: split on IFS, still glob-active.
    fn split(&mut self, v: &[u8], sh: &Shell) {
        if self.mode != M::Split { self.has = true; self.cur.extend_from_slice(v); return; }
        let t = &sh.ifs_t;
        let (mut i, n) = (0, v.len());
        while i < n {
            let k = t[v[i] as usize];
            if k == 0 {
                let s = i;
                while i < n && t[v[i] as usize] == 0 { i += 1; }
                self.lit(&v[s..i]);
                continue;
            }
            if k == 1 {
                while i < n && t[v[i] as usize] == 1 { i += 1; }
                if i < n && t[v[i] as usize] == 2 { i += 1; self.has = true; self.next(sh); while i < n && t[v[i] as usize] == 1 { i += 1; } }
                else if self.has { self.next(sh); }
            } else {
                i += 1;
                self.has = true;
                self.next(sh);
                while i < n && t[v[i] as usize] == 1 { i += 1; }
            }
        }
    }
    fn val(&mut self, v: &[u8], dq: bool, sh: &Shell) { if dq { self.quoted(v) } else { self.split(v, sh) } }
    /// Ends the current field.
    fn next(&mut self, sh: &Shell) {
        if !self.has { return; }
        self.has = false;
        let f = core::mem::take(&mut self.cur);
        if self.glob {
            self.glob = false;
            let q = core::mem::take(&mut self.q);
            let mut p = B::with_capacity(f.len() + 8);
            let mut i = 0;
            for (a, b) in q {
                p.extend_from_slice(&f[i..a]);
                for &c in &f[a..b] { if matches!(c, b'*' | b'?' | b'[' | b']' | b'\\' | b'(' | b')' | b'|' | b'-' | b'!' | b'^' | b'@' | b'+') { p.push(b'\\'); } p.push(c); }
                i = b;
            }
            p.extend_from_slice(&f[i..]);
            if has_glob(&p, self.ext) {
                let mut po = sh.po(false);
                po.nocase = sh.so[so::nocaseglob];
                let mut r = glob(&p, GO { po, dot: sh.so[so::dotglob] || sh.scalar(s::GLOBIGNORE).map_or(false, |g| !g.is_empty()), star2: sh.so[so::globstar], dots: !sh.so[so::globskipdots] });
                if let Some(g) = sh.scalar(s::GLOBIGNORE) { if !g.is_empty() {
                    let pats: Vec<Pat> = split_ignore(g).into_iter().map(|p| Pat::new(p, po)).collect();
                    r.retain(|x| !pats.iter().any(|p| p.matches(x)));
                } }
                if !r.is_empty() { sort_names(&mut r, sh); self.out.append(&mut r); return; }
                if sh.so[so::failglob] { self.empty_at = true; self.out.push(f); self.mode = M::Rep; return; }
                if sh.so[so::nullglob] { return; }
            }
        }
        self.q.clear();
        self.out.push(f);
    }
}
/// Splits GLOBIGNORE at colons outside brackets.
fn split_ignore(g: &[u8]) -> Vec<&[u8]> {
    let (mut v, mut s, mut i) = (vec![], 0, 0);
    while i < g.len() {
        match g[i] {
            b'\\' => i += 1,
            b'[' => if let Some(e) = bracket_len(&g[i + 1..]) { i += e; },
            b':' => { v.push(&g[s..i]); s = i + 1; }
            _ => {}
        }
        i += 1;
    }
    v.push(&g[s.min(g.len())..]);
    v
}
/// Orders matches as GLOBSORT asks. False if it asks for nothing special.
fn glob_sort(r: &mut [B], how: &[u8], sh: &Shell) -> bool {
    let (rev, k) = match how.first() { Some(b'-') => (true, &how[1..]), Some(b'+') => (false, &how[1..]), _ => (false, how) };
    if k == b"nosort" { return true; }
    let key = |p: &B| -> (i64, i64) {
        if k == b"numeric" { return atoi(p).map_or((1, 0), |n| (0, n)); }
        let Some(s) = sys::do_stat(p, false) else { return (0, 0) };
        match k { b"size" => (s.size, 0), b"blocks" => (s.blocks, 0), b"mtime" => (s.mtime, s.mtimensec), b"atime" => (s.atime, s.atimensec), _ => (s.ctime, s.ctimensec) }
    };
    by_name(r, sh);
    if matches!(k, b"size" | b"blocks" | b"mtime" | b"atime" | b"ctime" | b"numeric") {
        let mut v: Vec<((i64, i64), B)> = r.iter_mut().map(|p| (key(p), core::mem::take(p))).collect();
        if rev { v.sort_by(|a, b| b.0.cmp(&a.0)); } else { v.sort_by(|a, b| a.0.cmp(&b.0)); }
        for (p, x) in r.iter_mut().zip(v) { *p = x.1; }
    } else if rev { r.reverse(); }
    true
}
pub fn sort_names(r: &mut [B], sh: &Shell) {
    if let Some(h) = sh.scalar(s::GLOBSORT) { if !h.is_empty() && glob_sort(r, &h.to_vec(), sh) { return; } }
    by_name(r, sh)
}
fn by_name(r: &mut [B], sh: &Shell) {
    if r.len() < 2 { return; }
    // Locale tables are process-global state in libc, so this is safe to reach through a shared reference.
    #[allow(invalid_reference_casting)]
    let coll = unsafe { (*(sh as *const Shell as *mut Shell)).use_locale(1) };
    if !coll { r.sort_unstable(); return; }
    let l = loc::cur(1);
    if !l.iso { r.sort_unstable(); return; }
    if !r.iter().all(|x| x.is_ascii()) {
        let mut keyed: Vec<(B, B)> = r.iter_mut().map(|x| { let mut k = B::new(); loc::key(x, l, &mut k); (k, core::mem::take(x)) }).collect();
        keyed.sort_unstable();
        for (x, k) in r.iter_mut().zip(keyed) { *x = k.1; }
        return;
    }
    // Past their common start, the first few letters almost always decide. Only ties need whole keys.
    let same = r[1..].iter().fold(r[0].len(), |n, x| r[0][..n].iter().zip(x).take_while(|(a, b)| a == b).count());
    let mut keyed: Vec<(u128, B)> = r.iter_mut().map(|x| (loc::head(&x[same..]), core::mem::take(x))).collect();
    keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| loc::compare(&a.1, &b.1, l).then_with(|| a.1.cmp(&b.1))));
    for (x, k) in r.iter_mut().zip(keyed) { *x = k.1; }
}

/// mode: 0 lower, 1 upper, 2 toggle.
pub fn case_map(s: &[u8], mode: u8, all: bool, pat: Option<&Pat>, utf8: bool) -> B {
    let mut o = B::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let (c, n) = decode(s, i, utf8);
        if (i > 0 && !all) || pat.map_or(false, |p| !p.matches(&s[i..i + n])) { o.extend_from_slice(&s[i..i + n]); i += n; continue; }
        match if c < 128 || n > 1 { char::from_u32(c) } else { None } {
            Some(ch) => {
                let up = match mode { 0 => false, 1 => true, _ => loc::is(loc::LOWER, c) };
                let r = char::from_u32(if up { loc::upper(c) } else { loc::lower(c) }).unwrap_or(ch);
                o.extend_from_slice(r.encode_utf8(&mut [0; 4]).as_bytes());
            }
            None => o.extend_from_slice(&s[i..i + n]),
        }
        i += n;
    }
    o
}

enum SubV { None, I(i64), K(B) }
enum EOp { Trim(bool, bool, Rc<Pat>), Repl(u8, Rc<Pat>, Option<B>, B), Case(u8, bool, Option<Rc<Pat>>), Trans(u8) }

impl Shell {
    pub fn expand_words(&mut self, ws: &[Word]) -> Result<Vec<B>, ()> {
        let mut sk = Sink::new(M::Split, self);
        sk.out.reserve(ws.len());
        for w in ws { self.expand_into(w, &mut sk)?; }
        Ok(sk.out)
    }
    pub fn expand_into(&mut self, w: &Word, sk: &mut Sink) -> X {
        if let ([Part::Lit(l)], 0) = (&w.parts[..], w.fl & (W_GLOB | W_BRACE)) { if !(sk.ext && l.contains(&b'(')) { sk.out.push(l.to_vec()); return Ok(()); } }
        if w.fl & W_BRACE != 0 && self.o.brace {
            if let [Part::Lit(l)] = &w.parts[..] { if let Some(r) = simple_range(l) { sk.out.extend(r); return Ok(()); } }
            for parts in brace(&w.parts) { self.expand_parts(&parts, false, sk)?; sk.next(self); self.failglob(sk)?; }
            return Ok(());
        }
        self.expand_parts(&w.parts, false, sk)?;
        sk.next(self);
        self.failglob(sk)
    }
    fn failglob(&mut self, sk: &mut Sink) -> X {
        if sk.mode != M::Rep { return Ok(()); }
        let f = sk.out.pop().unwrap_or_default();
        self.errf(&[b"no match: ", &f]);
        self.discard(1)
    }
    /// Aborts the current top-level command.
    pub fn discard(&mut self, st: i32) -> X { self.status = st; self.uw = Uw::Discard; Err(()) }
    /// Unset-variable errors end the shell: 127 straight from -c, otherwise 1.
    fn fatal(&mut self) -> X {
        let st = if self.cstring && !self.o.errexit && !self.in_sub { 127 } else { 1 };
        self.status = st; self.exit_code = st; self.uw = Uw::Exit; Err(()) }
    fn mode_str(&mut self, parts: &[Part], m: M) -> Result<B, ()> {
        let mut sk = Sink::new(m, self);
        self.expand_parts(parts, false, &mut sk)?;
        Ok(sk.cur)
    }
    /// Expansion without splitting or globbing (assignments, case words, redirections).
    pub fn expand_str(&mut self, w: &Word) -> Result<B, ()> {
        match &w.parts[..] { [] => Ok(B::new()), [Part::Lit(l)] | [Part::Quoted(l)] => Ok(l.to_vec()), p => self.mode_str(p, M::Plain) }
    }
    pub fn expand_part_str(&mut self, p: &Part) -> Result<B, ()> { self.mode_str(core::slice::from_ref(p), M::Plain) }
    pub fn expand_pattern(&mut self, w: &Word) -> Result<B, ()> { self.mode_str(&w.parts, M::Pattern) }
    pub fn expand_regex(&mut self, w: &Word) -> Result<B, ()> { self.mode_str(&w.parts, M::Regex) }
    pub fn expand_dq_text(&mut self, s: &[u8]) -> Result<B, ()> {
        match P::parse_dq_text(s, self.so[so::extglob], false) { Ok(w) => self.expand_str(&w), Err(e) => { self.err(&e.msg); Err(()) } }
    }
    pub fn heredoc_body(&mut self, h: &HereDoc) -> Result<B, ()> {
        if h.quoted { return Ok(h.raw.borrow().clone()); }
        if h.body.get().is_none() {
            let raw = h.raw.borrow();
            if !raw.iter().any(|c| matches!(c, b'$' | b'`' | b'\\')) { return Ok(raw.clone()); }
            match P::parse_dq_text(&raw, self.so[so::extglob], false) { Ok(w) => { let _ = h.body.set(w); } Err(e) => { self.err(&e.msg); return Err(()); } }
        }
        self.expand_str(h.body.get().unwrap())
    }

    pub fn expand_parts(&mut self, parts: &[Part], dq: bool, sk: &mut Sink) -> X {
        for p in parts {
            match p {
                Part::Lit(l) => if dq { sk.quoted(l) } else { sk.lit(l) },
                Part::Quoted(q) => sk.quoted(q),
                Part::DQ(v) => {
                    let (n, l) = (sk.out.len(), sk.cur.len());
                    let had = sk.has;
                    sk.empty_at = false;
                    self.expand_parts(v, true, sk)?;
                    // "$unset$@" with no parameters vanishes, like "$@" itself.
                    if sk.empty_at && !had && sk.out.len() == n && sk.cur.len() == l { sk.has = false; }
                    if had || !(sk.empty_at && sk.out.len() == n && sk.cur.len() == l) { sk.has = true; }
                    if v.is_empty() { sk.quoted(b""); }
                }
                Part::Var(v) => {
                    let mut v = *v;
                    if v.is_dynamic() { self.refresh(v); }
                    if self.at(v) & NAMEREF != 0 {
                        if self.ref_sub(v).is_some() { if let Some(x) = self.get_var(v).map(|s| s.to_vec()) { sk.val(&x, dq, self); } continue; }
                        v = self.deref(v);
                        if v.is_dynamic() { self.refresh(v); }
                    }
                    match self.scalar(v) {
                        Some(x) => sk.val(x, dq, self),
                        None => if self.o.nounset { return self.unbound(v.name()); } else if dq { sk.has = true; },
                    }
                }
                Part::Special(c) => self.special(*c, dq, sk)?,
                Part::Param(p) => self.param(p, dq, sk)?,
                Part::Cmd(c) => { let o = self.cmdsub(c)?; sk.val(&o, dq, self); }
                Part::Arith(a) => match self.arith(a) {
                    Ok(n) => { let b = itoa(n); sk.val(&b, dq, self); }
                    Err(m) => { if m.is_empty() { if self.uw == Uw::None { return self.discard(1); } return Err(()); } self.err(&m); return self.discard(1); }
                },
                Part::ProcSub(b) => { let path = self.procsub(b)?; sk.quoted(&path); }
                Part::FunSub(b) => { let o = self.funsub(b)?; sk.val(&o, dq, self); }
                Part::Tilde(n) => match self.tilde(n) { Some(t) => sk.quoted(&t), None => { sk.lit(b"~"); sk.lit(n); } },
            }
        }
        Ok(())
    }
    pub fn unbound(&mut self, n: &[u8]) -> X { self.errf(&[n, b": unbound variable"]); self.fatal() }
    fn tilde(&mut self, n: &[u8]) -> Option<B> {
        match n {
            b"" => { if let Some(h) = self.get_var(s::HOME) { return Some(h.to_vec()); }
                unsafe { let p = sys::getpwuid(sys::getuid()); if p.is_null() { None } else { Some(sys::from_c((*p).dir)) } } }
            b"+" => self.get_var(s::PWD).map(|s| s.to_vec()),
            b"-" => self.get_var(s::OLDPWD).map(|s| s.to_vec()),
            _ => {
                if let Some(i) = atoi(n) { let l = self.dirs.len() as i64; let k = if n[0] == b'-' { l + i } else { i }; return if k == 0 { self.get_var(s::PWD).map(|s| s.to_vec()) } else { self.dirs.get(k as usize - 1).cloned() }; }
                unsafe { let p = sys::getpwnam(sys::cstr(n).as_ptr()); if p.is_null() { None } else { Some(sys::from_c((*p).dir)) } }
            }
        }
    }
    fn join_sep(&self) -> &[u8] { if self.ifs.is_empty() { b"" } else { &self.ifs[..1] } }
    /// Emits a list the way $@ / $* do.
    fn list<'a>(&self, it: impl ExactSizeIterator<Item = &'a [u8]>, star: bool, dq: bool, sk: &mut Sink) {
        if it.len() == 0 { sk.empty_at = true; if star && dq { sk.has = true; } return; }
        let split = sk.mode == M::Split;
        let mut first = true;
        for x in it {
            if !first {
                if split && !(star && dq) { if dq { sk.has = true; } sk.next(self); }
                else if star { let s = self.join_sep(); if dq { sk.quoted(s) } else { sk.cur.extend_from_slice(s) } }
                else { sk.cur.push(b' '); }
            }
            first = false;
            if dq || split { sk.val(x, dq, self); if dq { sk.has = true; } } else { sk.cur.extend_from_slice(x); sk.has = true; }
        }
    }
    fn special(&mut self, c: u8, dq: bool, sk: &mut Sink) -> X {
        if matches!(c, b'@' | b'*') {
            self.list(self.params.iter().map(|p| &p[..]), c == b'*', dq, sk);
            return Ok(());
        }
        match self.special_val(c) {
            Some(v) => { sk.val(&v, dq, self); Ok(()) }
            None if self.o.nounset => self.unbound(&[b'$', c]),
            None => { if dq { sk.has = true; } Ok(()) }
        }
    }
    fn special_val(&mut self, c: u8) -> Option<B> {
        Some(match c {
            b'?' => itoa(self.status as i64),
            b'#' => itoa(self.params.len() as i64),
            b'$' => itoa(self.pid as i64),
            b'!' => if self.last_bg == 0 { return None; } else { itoa(self.last_bg as i64) },
            b'-' => self.flags(),
            b'0' => self.arg0.clone(),
            _ => return self.params.get((c - b'1') as usize).cloned(),
        })
    }
    pub fn key_word(&mut self, sb: &Subscript) -> Result<B, ()> {
        if sb.key.get().is_none() {
            match P::parse_key(&sb.arith.raw, self.so[so::extglob]) { Ok(w) => { let _ = sb.key.set(w); } Err(_) => return Ok(sb.arith.raw.to_vec()) }
        }
        self.expand_str(sb.key.get().unwrap())
    }
    pub fn index(&mut self, sb: &Subscript) -> Result<i64, ()> {
        match self.arith(&sb.arith) { Ok(n) => Ok(n), Err(m) => { if !m.is_empty() { self.err(&m); } if self.uw == Uw::None { let _ = self.discard(1); } Err(()) } }
    }
    fn sub_scalar(&self, name: PName, sub: &SubV) -> Option<&[u8]> {
        match name {
            PName::Var(v) => match (sub, self.vars_val(v)) {
                (SubV::None, _) => self.scalar(v),
                (SubV::I(i), Val::Arr(a)) => a.get(if *i < 0 { i + a.next() } else { *i }).map(|b| &b[..]),
                (SubV::I(0 | -1), _) => self.scalar(v),
                (SubV::K(k), Val::Map(m)) => m.get(k).map(|b| &b[..]),
                _ => None,
            },
            PName::Pos(n) => self.params.get(n as usize - 1).map(|b| &b[..]),
            PName::Special(_) => if self.tmp.first() == Some(&0) { None } else { Some(&self.tmp[1..]) },
        }
    }
    fn param(&mut self, p: &Param, dq: bool, sk: &mut Sink) -> X {
        let mut name = p.name;
        let mut sub = p.sub.clone();
        match &p.op {
            Op::Bad => { self.errf(&[&p.raw, b": bad substitution"]); return self.discard(1); }
            Op::Prefix(pre) => {
                let mut l: Vec<B> = (0..self.vars.len()).filter(|&i| { let v = &self.vars[i]; !matches!(v.val, Val::Unset) || v.at & DYN != 0 }).map(|i| Sym(i as u32).name()).filter(|n| n.starts_with(pre)).map(|n| n.to_vec()).collect();
                l.sort();
                self.list(l.iter().map(|b| &b[..]), p.name == PName::Special(b'*'), dq, sk);
                return Ok(());
            }
            _ => {}
        }
        if p.indirect {
            if let (PName::Var(v), None, Op::None) = (name, &sub, &p.op) {
                if self.at(v) & NAMEREF != 0 { if let Val::Str(s) = self.vars_val(v) { let s = s.clone(); sk.val(&s, dq, self); return Ok(()); } }
            }
            let target = match self.simple_value(name, &sub)? { Some(t) if !t.is_empty() => t, _ => { if self.o.nounset { return self.unbound(&p.raw); }
                if let Op::Default(b'-', _, w) = &p.op { return self.expand_parts(&w.parts, dq, sk); }
                self.errf(&[&p.raw[3..p.raw.len() - 1], b": invalid indirect expansion"]); return self.discard(1); } };
            let e = sys::find_byte(&target, b'[').filter(|_| target.ends_with(b"]"));
            let base = &target[..e.unwrap_or(target.len())];
            sub = e.map(|e| match &target[e + 1..target.len() - 1] { b"@" => Sub::At, b"*" => Sub::Star, r => Sub::Idx(Subscript::new(r)) });
            name = if is_name(base) { PName::Var(intern(base)) }
                else if base.iter().all(|c| c.is_ascii_digit()) { match atoi(base) { Some(0) => PName::Special(b'0'), Some(n) => PName::Pos(n as u32), None => PName::Special(b'0') } }
                else if base.len() == 1 && b"@*#?-$!".contains(&base[0]) { PName::Special(base[0]) }
                else { self.errf(&[base, b": invalid variable name"]); return self.discard(1); };
        }
        if let PName::Var(v) = name {
            if v.is_dynamic() { self.refresh(v); }
            if self.at(v) & NAMEREF != 0 {
                if sub.is_none() { if let Some(k) = self.ref_sub(v) { sub = Some(match &k[..] { b"@" => Sub::At, b"*" => Sub::Star, k => Sub::Idx(Subscript::new(k)) }); } }
                let t = self.deref(v);
                name = PName::Var(t);
                if t.is_dynamic() { self.refresh(t); }
            }
        }
        // Whole-list forms.
        let list_star = match (name, &sub) { (PName::Special(c @ (b'@' | b'*')), _) => Some(c == b'*'), (_, Some(Sub::At)) => Some(false), (_, Some(Sub::Star)) => Some(true), _ => None };
        if let Some(star) = list_star { return self.param_list(p, name, star, dq, sk); }
        let sv = match &sub {
            None => SubV::None,
            Some(Sub::Idx(sb)) => { let PName::Var(v) = name else { return Ok(()) };
                if let Val::Map(_) = self.vars_val(v) { SubV::K(self.key_word(sb)?) } else {
                    let i = self.index(sb)?;
                    if i < 0 { let n = match self.vars_val(v) { Val::Arr(a) => a.next(), Val::Unset => 0, _ => 1 }; if i + n < 0 { self.errf(&[v.name(), b": bad array subscript"]); } }
                    SubV::I(i) } }
            _ => unreachable!(),
        };
        if let PName::Special(c) = name { let v = self.special_val(c); self.tmp.clear(); match v { Some(v) => { self.tmp.push(1); self.tmp.extend_from_slice(&v); } None => self.tmp.push(0) } }
        if let Op::Default(k, colon, w) = &p.op {
            let v = self.sub_scalar(name, &sv);
            let set = v.map_or(false, |v| !colon || !v.is_empty());
            return match (k, set) {
                (b'+', true) => self.default_word(w, dq, sk),
                (b'+', false) => { if dq { sk.has = true; } Ok(()) }
                (_, true) => { sk.val(v.unwrap(), dq, self); Ok(()) }
                (b'-', _) => { self.default_word(w, dq, sk)?; if dq { sk.empty_at = false; sk.has = true; } Ok(()) }
                (b'=', _) => {
                    let val = self.mode_str(&w.parts, M::Plain)?;
                    let PName::Var(n) = name else { self.errf(&[&p.raw, b": cannot assign in this way"]); return self.discard(1); };
                    let r = match &sv { SubV::None => self.set_var(n, val), SubV::I(i) => self.set_idx(n, *i, val, false), SubV::K(k) => self.set_key(n, k, val, false) };
                    if r.is_err() { return self.discard(1); }
                    let val = match &sv { SubV::None => self.get_var(n).map(|s| s.to_vec()), SubV::I(i) => self.get_idx(n, *i), SubV::K(k) => self.get_key(n, k) }.unwrap_or_default();
                    sk.val(&val, dq, self);
                    Ok(())
                }
                _ => {
                    let m = if w.parts.is_empty() { if *colon { b"parameter null or not set".to_vec() } else { b"parameter not set".to_vec() } } else { self.expand_str(w)? };
                    let nm = param_name(&p.raw);
                    self.errf(&[&nm, b": ", &m]);
                    self.fatal()
                }
            };
        }
        if self.o.nounset && self.sub_scalar(name, &sv).is_none() && !(matches!(p.op, Op::Transform(b'a' | b'A')) && matches!(name, PName::Var(v) if !matches!(self.vars_val(v), Val::Unset | Val::Arr(Arr(_)) | Val::Map(_)) || matches!(self.vars_val(v), Val::Arr(a) if !a.0.is_empty()))) { return self.unbound(&param_name(&p.raw)); }
        match &p.op {
            Op::None => { match self.sub_scalar(name, &sv) { Some(v) => sk.val(v, dq, self), None => if dq { sk.has = true; } } }
            Op::Len => { let n = self.sub_scalar(name, &sv).map_or(0, |v| char_count(v, self.utf8)); sk.val(&itoa(n as i64), dq, self); }
            Op::Keys => {}
            Op::Transform(t) if !b"UuLQEPAKak".contains(t) => if self.sub_scalar(name, &sv).is_some() { self.errf(&[&p.raw, b": bad substitution"]); return self.discard(1); },
            Op::Substr(a, b) => {
                if self.sub_scalar(name, &sv).is_none() { if dq { sk.has = true; } return Ok(()); }
                let (o, l) = self.substr_args(a, b.as_ref())?;
                let Some(v) = self.sub_scalar(name, &sv) else { if dq { sk.has = true; } return Ok(()) };
                let u = self.utf8 && !v.is_ascii();
                let n = char_count(v, u) as i64;
                let s = if o < 0 { n + o } else { o };
                if s < 0 || s > n { if dq { sk.has = true; } return Ok(()); }
                let e = match l { None => n, Some(l) if l < 0 => n + l, Some(l) => s.saturating_add(l).min(n) };
                if e < s { self.err(&format!("{}: substring expression < 0", l.unwrap_or(0))); return self.discard(1); }
                let i = char_offset(v, s as usize, u);
                let j = i + char_offset(&v[i..], (e - s) as usize, u);
                sk.val(&v[i..j], dq, self);
            }
            Op::Transform(b'a') => {
                let PName::Var(v) = name else { return Ok(()) };
                let f = attr_flags(self.vars.get(v.0 as usize));
                sk.val(&f, dq, self);
            }
            Op::Transform(b'A') => {
                if let PName::Var(v) = name { if self.sub_scalar(name, &sv).is_none() && self.at(v) & !DYN != 0 {
                    let l = crate::builtins::decl_line(v, &Var { val: if let Val::Str(_) = self.vars_val(v) { Val::Unset } else { self.vars_val(v).clone() }, at: self.at(v) | BARE }, self.utf8);
                    sk.val(&l, dq, self);
                } else if let Some(x) = self.sub_scalar(name, &sv) {
                    let f = attr_flags(self.vars.get(v.0 as usize));
                    let q = quote_q(x, self.utf8);
                    let r = if f.is_empty() { [v.name(), b"=", &q].concat() } else { [b"declare -", &f[..], b" ", v.name(), b"=", &q].concat() };
                    sk.val(&r, dq, self);
                } }
            }
            op => {
                let e = self.eval_op(op, &p.pat)?;
                match self.sub_scalar(name, &sv) {
                    Some(v) => {
                        if let EOp::Trans(b'P') = e { let v = v.to_vec(); let r = self.prompt(&v); sk.val(&r, dq, self); return Ok(()); }
                        let r = apply(&e, v, self.utf8);
                        sk.val(&r, dq, self);
                    }
                    None => if dq { sk.has = true; },
                }
            }
        }
        Ok(())
    }
    fn default_word(&mut self, w: &Word, dq: bool, sk: &mut Sink) -> X {
        if w.parts.is_empty() && dq { sk.has = true; }
        // A bare $@ here is joined with spaces and split again.
        if let ([Part::Special(b'@')], false, M::Split, false) = (&w.parts[..], dq, sk.mode, self.ifs.is_empty()) { let v = self.params.join(&b' '); sk.split(&v, self); return Ok(()); }
        for p in w.parts.iter() {
            // Literal text here is an expansion result: it splits when unquoted.
            if let (Part::Lit(l), false) = (p, dq) { sk.split(l, self); } else { self.expand_parts(core::slice::from_ref(p), dq, sk)?; }
        }
        Ok(())
    }
    fn simple_value(&mut self, name: PName, sub: &Option<Sub>) -> Result<Option<B>, ()> {
        Ok(match (name, sub) {
            (PName::Var(v), Some(Sub::Idx(sb))) => if let Val::Map(_) = self.vars_val(v) { let k = self.key_word(sb)?; self.get_key(v, &k) } else { let i = self.index(sb)?; self.get_idx(v, i) },
            (PName::Var(v), _) => self.get_var(v).map(|s| s.to_vec()),
            (PName::Pos(n), _) => self.params.get(n as usize - 1).cloned(),
            (PName::Special(c), _) => self.special_val(c),
        })
    }
    fn substr_args(&mut self, a: &Arith, b: Option<&Arith>) -> Result<(i64, Option<i64>), ()> {
        let mut ev = |a: &Arith| match self.arith(a) { Ok(n) => Ok(n), Err(m) => { if !m.is_empty() { self.err(&m); } if self.uw == Uw::None { let _ = self.discard(1); } Err(()) } };
        let o = ev(a)?;
        Ok((o, match b { Some(b) => Some(ev(b)?), None => None }))
    }
    /// The compiled pattern of an operator, kept when its text is constant.
    fn op_pat(&mut self, w: &Word, po: PO, kept: &OnceCell<Rc<Pat>>) -> Result<Rc<Pat>, ()> {
        if let Some(p) = kept.get() { if p.o == po { return Ok(p.clone()); } }
        let p = Rc::new(Pat::new(&self.expand_pattern(w)?, po));
        if w.parts.iter().all(|p| matches!(p, Part::Lit(_) | Part::Quoted(_))) { let _ = kept.set(p.clone()); }
        Ok(p)
    }
    fn eval_op(&mut self, op: &Op, kept: &OnceCell<Rc<Pat>>) -> Result<EOp, ()> {
        let po = self.po(false);
        Ok(match op {
            Op::Trim(s, l, w) => EOp::Trim(*s, *l, self.op_pat(w, po, kept)?),
            Op::Repl(k, p, r) => {
                let mut po = po;
                po.nocase = self.so[so::nocasematch];
                let p = self.op_pat(p, po, kept)?;
                let mut rep = None;
                let mut plain = B::new();
                if let Some(r) = r {
                    if self.so[so::patsub_replacement] {
                        let t = self.mode_str(&r.parts, M::Rep)?;
                        let (mut i, mut amp) = (0, false);
                        while i < t.len() { if t[i] == b'\\' { i += 1; } else if t[i] == b'&' { amp = true; } i += 1; }
                        if amp { rep = Some(t); } else {
                            let mut i = 0;
                            while i < t.len() { if t[i] == b'\\' && matches!(t.get(i + 1), Some(b'&' | b'\\')) { i += 1; } plain.push(t[i]); i += 1; }
                        }
                    } else { plain = self.expand_str(r)?; }
                }
                EOp::Repl(*k, p, rep, plain)
            }
            Op::Case(up, all, w) => { let p = match w { Some(w) => Some(self.op_pat(w, po, kept)?), None => None }; EOp::Case(*up as u8, *all, p) }
            Op::Toggle(all, w) => { let p = match w { Some(w) => Some(self.op_pat(w, po, kept)?), None => None }; EOp::Case(2, *all, p) }
            Op::Transform(c) => EOp::Trans(*c),
            _ => unreachable!(),
        })
    }
    /// Values of an array-ish parameter in order.
    pub fn values(&mut self, name: PName) -> Vec<B> {
        match name {
            PName::Var(v) => { if v.is_dynamic() { self.refresh(v); } match self.vars_val(v) { Val::Arr(a) => a.0.iter().map(|e| e.1.clone()).collect(), Val::Map(m) => m.iter().map(|e| e.1.clone()).collect(), Val::Str(s) => vec![s.clone()], Val::Unset => vec![] } }
            _ => self.params.clone(),
        }
    }
    fn param_list(&mut self, p: &Param, name: PName, star: bool, dq: bool, sk: &mut Sink) -> X {
        let count = match name { PName::Var(v) => match self.vars_val(v) { Val::Arr(a) => a.0.len(), Val::Map(m) => m.len(), Val::Str(_) => 1, Val::Unset => 0 }, _ => self.params.len() };
        match &p.op {
            Op::Len => { sk.val(&itoa(count as i64), dq, self); return Ok(()); }
            Op::Keys => {
                let l: Vec<B> = match name { PName::Var(v) => match self.vars_val(v) { Val::Arr(a) => a.0.iter().map(|e| itoa(e.0)).collect(), Val::Map(m) => m.iter().map(|e| e.0.clone()).collect(), Val::Str(_) => vec![b"0".to_vec()], Val::Unset => vec![] }, _ => vec![] };
                self.list(l.iter().map(|b| &b[..]), star, dq, sk);
                return Ok(());
            }
            Op::Default(k, colon, w) => {
                let l = self.values(name);
                let null = count == 0 || *colon && (if star && dq { l.iter().all(|x| x.is_empty()) && (l.len() < 2 || self.ifs.is_empty()) } else { l.len() == 1 && l[0].is_empty() });
                match (k, !null) {
                    (b'+', true) | (b'-', false) => return self.default_word(w, dq, sk),
                    (b'+', false) => { sk.empty_at = true; return Ok(()); }
                    (_, true) => { self.list(l.iter().map(|b| &b[..]), star, dq, sk); return Ok(()); }
                    _ => { let m = self.expand_str(w)?; let n = param_name(&p.raw); self.errf(&[&n, b": ", &m]); return self.fatal(); }
                }
            }
            Op::None => if let PName::Var(v) = name { if let Val::Arr(a) = self.vars_val(v) { self.list(a.0.iter().map(|e| &e.1[..]), star, dq, sk); return Ok(()); } },
            _ => {}
        }
        let mut l = self.values(name);
        match &p.op {
            Op::None => {}
            Op::Substr(a, b) => {
                let (o, n) = self.substr_args(a, b.as_ref())?;
                let mut keys: Vec<i64> = vec![];
                if let PName::Var(v) = name { if let Val::Arr(a) = self.vars_val(v) { keys = a.0.iter().map(|e| e.0).collect(); } }
                else { l.insert(0, self.arg0.clone()); }
                if keys.is_empty() { keys = (0..l.len() as i64).collect(); }
                let top = keys.last().map_or(0, |k| k + 1);
                let s = if o < 0 { top + o } else { o };
                if let Some(n) = n { if n < 0 { self.err(&format!("{}: substring expression < 0", n)); return self.discard(1); } }
                if s < 0 { l.clear(); } else {
                    let i = keys.partition_point(|&k| k < s);
                    l.drain(..i);
                    if let Some(n) = n { l.truncate(n as usize); }
                }
            }
            Op::Transform(c @ (b'K' | b'k' | b'A' | b'a')) => {
                let PName::Var(v) = name else { let q: Vec<B> = l.iter().map(|x| quote_q(x, self.utf8)).collect(); match c { b'A' => { let r = [b"set -- ", &q.join(&b' ')[..]].concat(); sk.val(&r, dq, self); } b'a' => {} _ => self.list(q.iter().map(|b| &b[..]), star, dq, sk) } return Ok(()) };
                let pairs: Vec<(B, B)> = match self.vars_val(v) { Val::Arr(a) => a.0.iter().map(|e| (itoa(e.0), e.1.clone())).collect(), Val::Map(m) => m.iter().map(|e| (e.0.clone(), e.1.clone())).collect(), Val::Str(s) => vec![(b"0".to_vec(), s.clone())], _ => vec![] };
                let u = self.utf8;
                match c {
                    b'a' if pairs.is_empty() => { l = vec![attr_flags(self.vars.get(v.0 as usize))]; if l[0].is_empty() { l.clear(); } }
                    b'a' => { let f = attr_flags(self.vars.get(v.0 as usize)); l = pairs.iter().map(|_| f.clone()).collect(); }
                    b'k' => l = pairs.into_iter().flat_map(|(a, b)| [a, b]).collect(),
                    b'K' => { let r: Vec<B> = pairs.iter().map(|(a, b)| [&quote_key(a, u)[..], b" ", &quote_dq(b, u)].concat()).collect(); let mut r = r.join(&b' '); if let Val::Map(_) = self.vars_val(v) { r.push(b' '); } sk.val(&r, dq, self); return Ok(()); }
                    _ if pairs.is_empty() && matches!(self.vars_val(v), Val::Unset) && self.at(v) & !DYN == 0 => { sk.empty_at = true; return Ok(()); }
                    _ => { let r = crate::builtins::decl_line(v, &self.vars[v.0 as usize], u); sk.val(&r, dq, self); return Ok(()); }
                }
            }
            op => {
                let e = self.eval_op(op, &p.pat)?;
                for x in l.iter_mut() { *x = if let EOp::Trans(b'P') = e { self.prompt(x) } else { apply(&e, x, self.utf8) }; }
            }
        }
        self.list(l.iter().map(|b| &b[..]), star, dq, sk);
        Ok(())
    }
    /// Prompt-style decoding for ${x@P} and PS4.
    pub fn prompt(&mut self, s: &[u8]) -> B {
        let mut o = B::new();
        let mut i = 0;
        while i < s.len() {
            if s[i] != b'\\' || i + 1 >= s.len() { o.push(s[i]); i += 1; continue; }
            i += 2;
            match s[i - 1] {
                b'u' => unsafe { let p = sys::getpwuid(sys::geteuid()); if !p.is_null() { o.extend(sys::from_c((*p).name)); } },
                b'h' | b'H' => { let mut b = [0u8; 256]; unsafe { sys::gethostname(b.as_mut_ptr(), 255); let h = sys::from_c(b.as_ptr()); let e = if s[i - 1] == b'h' { sys::find_byte(&h, b'.').unwrap_or(h.len()) } else { h.len() }; o.extend(&h[..e]); } }
                b'w' | b'W' => { let p = self.get_str(s::PWD); let h = self.get_str(s::HOME);
                    let t = if !h.is_empty() && p.starts_with(&h) && matches!(p.get(h.len()), None | Some(b'/')) { [b"~", &p[h.len()..]].concat() } else { p };
                    if s[i - 1] == b'W' && t.len() > 1 { o.extend(t.rsplit(|&c| c == b'/').next().unwrap()); } else { o.extend(t); } }
                b'n' => o.push(b'\n'), b'r' => o.push(b'\r'), b'a' => o.push(7), b'e' => o.push(27), b's' => o.extend(b"agentsh"), b'v' => o.extend(b"5.3"), b'V' => o.extend(b"5.3.0"),
                b'$' => o.push(if unsafe { sys::geteuid() } == 0 { b'#' } else { b'$' }),
                b'\\' => o.push(b'\\'), b'[' | b']' => {}, b'j' => o.extend(itoa(self.jobs.len() as i64)), b'!' | b'#' => o.push(b'1'),
                c @ (b't' | b'T' | b'@' | b'A' | b'd') => { let f: &[u8] = match c { b't' => b"%H:%M:%S", b'T' => b"%I:%M:%S", b'@' => b"%I:%M %p", b'A' => b"%H:%M", _ => b"%a %b %d" }; let t = self.strftime(f, sys::now(0).sec); o.extend(t); }
                b'D' if s.get(i) == Some(&b'{') => { let e = sys::find_byte(&s[i..], b'}').map_or(s.len(), |n| i + n); let f = s[i + 1..e].to_vec(); let t = self.strftime(if f.is_empty() { b"%X" } else { &f }, sys::now(0).sec); o.extend(t); i = (e + 1).min(s.len()); }
                c @ b'0'..=b'7' => { let mut n = (c - b'0') as u32; let mut k = 1; while k < 3 && i < s.len() && (b'0'..=b'7').contains(&s[i]) { n = n * 8 + (s[i] - b'0') as u32; i += 1; k += 1; } o.push(n as u8); }
                c => { o.push(b'\\'); o.push(c); }
            }
        }
        self.expand_dq_text(&o).unwrap_or(o)
    }
    pub fn strftime(&mut self, f: &[u8], t: i64) -> B {
        self.use_locale(2);
        unsafe {
            let mut tm: sys::Tm = core::mem::zeroed();
            sys::tzset();
            sys::localtime_r(&t, &mut tm);
            let mut b = vec![0u8; 512 + f.len() * 8];
            let n = sys::strftime(b.as_mut_ptr(), b.len(), sys::cstr(f).as_ptr(), &tm);
            b.truncate(n);
            b
        }
    }
}
fn param_name(raw: &[u8]) -> B {
    let s = raw.strip_prefix(b"${").unwrap_or(raw);
    let s = s.strip_prefix(b"#").unwrap_or(s);
    let mut e = s.iter().position(|&c| !crate::parse::is_name_char(c)).unwrap_or(s.len()).max(1);
    if s.get(e) == Some(&b'[') { e = sys::find_byte(s, b']').map_or(e, |n| n + 1); }
    s[..e].to_vec()
}
pub fn attr_flags(v: Option<&Var>) -> B {
    let mut o = B::new();
    let Some(v) = v else { return o };
    match v.val { Val::Arr(_) => o.push(b'a'), Val::Map(_) => o.push(b'A'), _ => {} }
    for (f, c) in [(INT, b'i'), (NAMEREF, b'n'), (RO, b'r'), (TRACE, b't'), (EXPORT, b'x'), (CAPS, b'c'), (LOWER, b'l'), (UPPER, b'u')] { if v.at & f != 0 { o.push(c); } }
    o
}
pub fn quote_key(k: &[u8], utf8: bool) -> B {
    if k.iter().all(|&c| c.is_ascii_alphanumeric() || c >= 0x80 || b"_-./:,%+=".contains(&c)) && !k.is_empty() { k.to_vec() } else { quote_dq(k, utf8) }
}
fn apply(e: &EOp, v: &[u8], utf8: bool) -> B {
    match e {
        EOp::Trim(false, long, p) => p.prefix(v, *long).map_or(v, |n| &v[n..]).to_vec(),
        EOp::Trim(true, long, p) => p.suffix(v, *long).map_or(v, |n| &v[..n]).to_vec(),
        EOp::Case(m, all, p) => case_map(v, *m, *all, p.as_deref(), utf8),
        EOp::Repl(k, p, rep, plain) => {
            let mut o = B::with_capacity(v.len());
            let put = |o: &mut B, m: &[u8]| match rep {
                None => o.extend_from_slice(plain),
                Some(t) => { let mut i = 0; while i < t.len() { match t[i] { b'&' => o.extend_from_slice(m), b'\\' if matches!(t.get(i + 1), Some(b'&' | b'\\')) => { i += 1; o.push(t[i]); } c => o.push(c) } i += 1; } }
            };
            if p.toks.is_empty() && !matches!(k, b'#' | b'%') { return v.to_vec(); }
            match k {
                b'#' => { if let Some(n) = p.prefix(v, true) { put(&mut o, &v[..n]); o.extend_from_slice(&v[n..]); } else { o.extend_from_slice(v); } }
                b'%' => { if let Some(n) = p.suffix(v, true) { o.extend_from_slice(&v[..n]); put(&mut o, &v[n..]); } else { o.extend_from_slice(v); } }
                _ => {
                    let mut i = 0;
                    if let Some(l) = &p.lit {
                        while let Some(n) = sys::find(&v[i..], l) { o.extend_from_slice(&v[i..i + n]); put(&mut o, l); i += n + l.len(); if *k == 0 { break; } }
                        o.extend_from_slice(&v[i..]);
                        return o;
                    }
                    if v.is_empty() { if p.matches(v) { put(&mut o, v); } return o; }
                    while i < v.len() {
                        match p.prefix(&v[i..], true) {
                            Some(n) if n > 0 => { put(&mut o, &v[i..i + n]); i += n; if *k == 0 { break; } }
                            _ => { let n = decode(v, i, utf8).1; o.extend_from_slice(&v[i..i + n]); i += n; }
                        }
                    }
                    o.extend_from_slice(&v[i..]);
                }
            }
            o
        }
        EOp::Trans(c) => match c {
            b'Q' => quote_q(v, utf8), b'E' => ansi_c(v), b'U' => case_map(v, 1, true, None, utf8), b'u' => case_map(v, 1, false, None, utf8), b'L' => case_map(v, 0, true, None, utf8),
            b'K' | b'k' => quote_q(v, utf8),
            _ => v.to_vec(),
        },
    }
}

// ---- brace expansion ----
/// `{1..n}` as a whole word, without going through AST parts.
fn simple_range(l: &[u8]) -> Option<Vec<B>> { if l.first() == Some(&b'{') && l.last() == Some(&b'}') && !l[1..].contains(&b'{') { range(&l[1..l.len() - 1]) } else { None } }
fn range(s: &[u8]) -> Option<Vec<B>> {
    let a = sys::find(s, b"..")?;
    let rest = &s[a + 2..];
    let (b, st) = match sys::find(rest, b"..") { Some(n) => (&rest[..n], Some(&rest[n + 2..])), None => (rest, None) };
    let a = &s[..a];
    let step = match st { Some(x) => int(x)?.unsigned_abs().max(1), None => 1 };
    let single = |x: &[u8]| x.len() == 1 && x[0].is_ascii_alphabetic();
    if single(a) && single(b) {
        let (x, y) = (a[0] as i64, b[0] as i64);
        return Some(steps(x, y, step).map(|n| if n == 92 { vec![] } else { vec![n as u8] }).collect());
    }
    let (x, y) = (int(a)?, int(b)?);
    let zero = |s: &[u8]| { let d = s.strip_prefix(b"-").unwrap_or(s); d.len() > 1 && d[0] == b'0' };
    let width = if zero(a) || zero(b) { a.len().max(b.len()) } else { 0 };
    Some(steps(x, y, step).map(|n| {
        let mut v = itoa(n);
        if v.len() < width { let neg = n < 0; if neg { v.remove(0); } let mut z = if neg { b"-".to_vec() } else { B::new() }; while z.len() + v.len() < width { z.push(b'0'); } z.extend(v); v = z; }
        v
    }).collect())
}
fn int(s: &[u8]) -> Option<i64> { if s.is_empty() || !s.last()?.is_ascii_digit() || s.contains(&b' ') { None } else { atoi(s) } }
fn steps(a: i64, b: i64, st: u64) -> impl Iterator<Item = i64> { let n = a.abs_diff(b) / st; (0..=n).map(move |i| if a <= b { a.wrapping_add((i * st) as i64) } else { a.wrapping_sub((i * st) as i64) }) }

#[derive(Clone)]
enum T { C(u8), P(Part), V(Sym) }
fn brace(parts: &[Part]) -> Vec<Vec<Part>> {
    let mut t = Vec::new();
    for (i, p) in parts.iter().enumerate() { match p {
        Part::Lit(l) => t.extend(l.iter().map(|&c| T::C(c))),
        // Braces expand first, so `$v{a,b}` names $va and $vb.
        Part::Var(v) if matches!(parts.get(i + 1), Some(Part::Lit(l)) if l.first() == Some(&b'{')) => t.push(T::V(*v)),
        p => t.push(T::P(p.clone())),
    } }
    let r = bx(&t);
    r.into_iter().map(|v| {
        let mut o: Vec<Part> = Vec::new();
        let mut l = B::new();
        let mut v = v.into_iter().peekable();
        while let Some(x) = v.next() { match x { T::C(c) => l.push(c),
            T::V(s) => {
                let mut n = s.name().to_vec();
                while let Some(T::C(c)) = v.peek() { if !crate::parse::is_name_char(*c) { break; } n.push(*c); v.next(); }
                if !l.is_empty() { o.push(Part::Lit(core::mem::take(&mut l).into())); }
                o.push(Part::Var(intern(&n)));
            }
            T::P(p) => { if !l.is_empty() { o.push(Part::Lit(core::mem::take(&mut l).into())); } o.push(p); } } }
        if !l.is_empty() { o.push(Part::Lit(l.into())); }
        if let Some(Part::Lit(l)) = o.first() { if l[0] == b'~' { let e = l.iter().position(|&c| c == b'/').unwrap_or(l.len()); let (n, r) = (Bytes::from(&l[1..e]), Bytes::from(&l[e..])); if o.len() == 1 || e < l.len() { o[0] = Part::Tilde(n); if !r.is_empty() { o.insert(1, Part::Lit(r)); } } } }
        o
    }).filter(|v| !v.is_empty()).collect()
}
fn bx(t: &[T]) -> Vec<Vec<T>> {
    let mut i = 0;
    while i < t.len() {
        if let T::C(b'{') = t[i] {
            let (mut d, mut commas, mut end) = (0, vec![], None);
            for j in i + 1..t.len() {
                match t[j] {
                    T::C(b'{') => d += 1,
                    T::C(b'}') if d == 0 => { end = Some(j); break; }
                    T::C(b'}') => d -= 1,
                    T::C(b',') if d == 0 => commas.push(j),
                    _ => {}
                }
            }
            if let Some(e) = end {
                let alts: Option<Vec<Vec<T>>> = if !commas.is_empty() {
                    let mut v = Vec::new();
                    let mut s = i + 1;
                    for c in commas.into_iter().chain([e]) { v.extend(bx(&t[s..c])); s = c + 1; }
                    Some(v)
                } else {
                    let raw: Option<B> = t[i + 1..e].iter().map(|x| if let T::C(c) = x { Some(*c) } else { None }).collect();
                    raw.and_then(|r| range(&r)).map(|v| v.into_iter().map(|b| if b.is_empty() { vec![T::P(Part::Quoted(Box::new([])))] } else { b.into_iter().map(T::C).collect() }).collect())
                };
                if let Some(alts) = alts {
                    let tails = bx(&t[e + 1..]);
                    let mut r = Vec::with_capacity(alts.len() * tails.len());
                    for a in &alts { for tl in &tails { let mut v = t[..i].to_vec(); v.extend_from_slice(a); v.extend_from_slice(tl); r.push(v); } }
                    return r;
                }
            }
        }
        i += 1;
    }
    vec![t.to_vec()]
}
pub fn rc_bytes(b: &[u8]) -> Rc<[u8]> { b.into() }
