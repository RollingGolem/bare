// Scannerless recursive-descent parser: bytes in, AST out, one complete command at a time.
use crate::prelude::*;
use crate::locale::push_utf8;
use crate::ast::*;
use crate::sys;
use crate::vars::intern;
use core::cell::{OnceCell, RefCell};
use alloc::rc::Rc;

/// `code` is the status bash gives the error: 2, 1 inside an array literal, 127 inside `$(...)`.
pub struct PErr { pub msg: String, pub eof: bool, pub line: u32, pub code: i32 }
type R<T> = Result<T, PErr>;
/// Whether text is parsed by POSIX-mode rules; follows `set -o posix`.
pub static POSIX: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
fn posix() -> bool { POSIX.load(core::sync::atomic::Ordering::Relaxed) }

const META: u8 = 1; // ends a word
const SPECIAL: u8 = 2; // needs handling inside a word
const NAME: u8 = 4;
const DIGIT: u8 = 8;
static CLASS: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let c = i as u8;
        t[i] = match c {
            b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')' => META,
            b'\\' | b'\'' | b'"' | b'$' | b'`' | b'~' | b'{' | b'*' | b'?' | b'[' | b'@' | b'+' | b'!' | b'=' | b':' => SPECIAL,
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => NAME,
            b'0'..=b'9' => NAME | DIGIT,
            _ => 0,
        };
        i += 1;
    }
    t
};
fn cl(c: u8) -> u8 { CLASS[c as usize] }
pub fn is_name_start(c: u8) -> bool { cl(c) & (NAME | DIGIT) == NAME }
pub fn is_name_char(c: u8) -> bool { cl(c) & NAME != 0 }
pub fn is_name(s: &[u8]) -> bool { !s.is_empty() && is_name_start(s[0]) && s.iter().all(|&c| is_name_char(c)) }

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kw { If, Then, Elif, Else, Fi, For, While, Until, Do, Done, Case, Esac, Select, Function, Time, Bang, LBrace, RBrace, Cond, Coproc, In, CondEnd }

fn kw_of(w: &[u8]) -> Option<Kw> {
    Some(match w {
        b"if" => Kw::If, b"then" => Kw::Then, b"elif" => Kw::Elif, b"else" => Kw::Else, b"fi" => Kw::Fi,
        b"for" => Kw::For, b"while" => Kw::While, b"until" => Kw::Until, b"do" => Kw::Do, b"done" => Kw::Done,
        b"case" => Kw::Case, b"esac" => Kw::Esac, b"select" => Kw::Select, b"function" => Kw::Function,
        b"time" => Kw::Time, b"!" => Kw::Bang, b"{" => Kw::LBrace, b"}" => Kw::RBrace, b"[[" => Kw::Cond, b"coproc" => Kw::Coproc, b"in" => Kw::In, b"]]" => Kw::CondEnd,
        _ => return None,
    })
}
pub fn is_keyword(w: &[u8]) -> bool { kw_of(w).is_some() }

#[derive(Clone, Copy, PartialEq)]
enum End { Quote, Inner, Eof, Arith }
#[derive(Clone, Copy, PartialEq)]
enum Mode { Normal, Regex, Pattern }

pub struct P<'a> {
    pub s: B,
    pub i: usize,
    pub extglob: bool,
    alias: Option<&'a [crate::shell::Slot]>,
    pub base_line: u32,
    pub quiet: bool,
    /// Set when input ended inside a here-document.
    pub open_heredoc: bool,
    /// The text before alias substitution, if any happened.
    pub orig: Option<B>,
    active: Vec<(B, usize)>,
    pending: Vec<Rc<HereDoc>>,
    subst: u32,
    /// Directly inside `${ ...; }`, where `}` needs no separator after it.
    fun: bool,
    lpos: usize,
    lcount: u32,
}

pub fn lit_word(s: &[u8]) -> Word { Word { at: 0, raw: s.into(), parts: Box::new([Part::Lit(s.into())]), fl: W_PURE } }

struct WB { parts: Vec<Part>, lit: B, glob: bool }
impl WB {
    fn new() -> WB { WB { parts: Vec::new(), lit: Vec::new(), glob: false } }
    fn flush(&mut self) {
        if !self.lit.is_empty() { self.parts.push(Part::Lit(self.lit.as_slice().into())); self.lit.clear(); }
    }
    fn quoted(&mut self, b: &[u8]) {
        self.flush();
        if let Some(Part::Quoted(q)) = self.parts.last_mut() {
            let mut v = core::mem::take(q).into_vec();
            v.extend_from_slice(b);
            *q = v.into();
        } else { self.parts.push(Part::Quoted(b.into())); }
    }
    fn part(&mut self, p: Part) { self.flush(); self.parts.push(p); }
    fn finish(mut self, raw: &[u8], at: usize) -> Word {
        self.flush();
        let mut fl = 0;
        if self.glob { fl |= W_GLOB; }
        if has_brace(&self.parts) { fl |= W_BRACE; }
        if self.parts.iter().all(pure) { fl |= W_PURE; }
        if let Some(Part::Lit(l)) = self.parts.first() {
            if let Some(n) = sys::find_byte(l, b'=') { if is_name(&l[..n]) { fl |= W_ASSIGN; } }
        }
        Word { at: at as u32, raw: raw.into(), parts: self.parts.into(), fl }
    }
}
fn has_brace(parts: &[Part]) -> bool {
    let (mut open, mut sep) = (false, false);
    for p in parts {
        if let Part::Lit(l) = p {
            for (i, &c) in l.iter().enumerate() {
                match c {
                    b'{' => open = true,
                    b',' if open => sep = true,
                    b'.' if open && l.get(i + 1) == Some(&b'.') => sep = true,
                    b'}' if sep => return true,
                    _ => {}
                }
            }
        }
    }
    false
}
fn pure(p: &Part) -> bool {
    match p {
        Part::Lit(_) | Part::Quoted(_) | Part::Tilde(_) | Part::Special(_) => true,
        Part::DQ(v) => v.iter().all(pure),
        Part::Var(s) => !s.is_dynamic(),
        Part::Param(p) => {
            let n = match p.name { PName::Var(s) => !s.is_dynamic(), _ => true };
            let sub = match &p.sub { Some(Sub::Idx(i)) => pure_arith(&i.arith), _ => true };
            let w = |w: &Word| w.fl & W_PURE != 0;
            n && sub && !p.indirect && match &p.op {
                Op::None | Op::Len | Op::Keys => true,
                Op::Default(k, _, x) => (*k == b'-' || *k == b'+') && w(x),
                Op::Trim(_, _, x) => w(x),
                Op::Repl(_, a, b) => w(a) && b.as_ref().map_or(true, w),
                Op::Substr(a, b) => pure_arith(a) && b.as_ref().map_or(true, pure_arith),
                Op::Case(_, _, x) | Op::Toggle(_, x) => x.as_ref().map_or(true, w),
                _ => false,
            }
        }
        Part::Arith(a) => pure_arith(a),
        _ => false,
    }
}
fn pure_arith(a: &Arith) -> bool {
    a.raw.iter().all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | b' ' | b'*' | b'(' | b')') || c == b'+' || c == b'-')
        && sys::find(&a.raw, b"++").is_none() && sys::find(&a.raw, b"--").is_none() && sys::find(&a.raw, b"$(").is_none()
        && sys::find(&a.raw, b"RANDOM").is_none()
}

impl<'a> P<'a> {
    pub fn new(s: B) -> P<'a> {
        P { s, i: 0, extglob: false, alias: None, base_line: 1, quiet: false, open_heredoc: false, orig: None, active: Vec::new(), pending: Vec::new(), subst: 0, fun: false, lpos: 0, lcount: 0 }
    }
    fn at(&self, o: usize) -> u8 { *self.s.get(self.i + o).unwrap_or(&0) }
    fn c(&self) -> u8 { self.at(0) }
    pub fn eof(&self) -> bool { self.i >= self.s.len() }
    fn starts(&self, p: &[u8]) -> bool { self.s[self.i.min(self.s.len())..].starts_with(p) }
    pub fn line(&mut self) -> u32 {
        let i = self.i.min(self.s.len());
        if i >= self.lpos {
            let mut p = self.lpos;
            while let Some(n) = sys::find_byte(&self.s[p..i], b'\n') { self.lcount += 1; p += n + 1; }
        } else {
            self.lcount -= self.s[i..self.lpos].iter().filter(|&&c| c == b'\n').count() as u32;
        }
        self.lpos = i;
        self.base_line + self.lcount
    }
    fn err<T>(&mut self, m: &str) -> R<T> {
        let line = self.line();
        Err(PErr { msg: m.into(), eof: false, line, code: 2 })
    }
    fn eof_err<T>(&mut self, m: &str) -> R<T> {
        let line = self.line();
        Err(PErr { msg: m.into(), eof: true, line, code: 2 })
    }
    fn unexpected<T>(&mut self) -> R<T> {
        if self.eof() { return self.eof_err("syntax error: unexpected end of file"); }
        let j = self.i;
        let mut e = j + 1;
        if cl(self.s[j]) & META == 0 { while e < self.s.len() && cl(self.s[e]) & META == 0 { e += 1; } }
        else { while e < self.s.len() && self.s[e] == self.s[j] && self.s[j] != b'\n' && e < j + 2 { e += 1; } }
        let t = if self.s[j] == b'\n' { "newline".into() } else { String::from_utf8_lossy(&self.s[j..e]).into_owned() };
        self.err(&format!("syntax error near unexpected token `{}'", t))
    }

    /// Skips blanks, line continuations and comments; stops at a newline.
    fn blanks(&mut self) {
        loop {
            match self.c() {
                b' ' | b'\t' => self.i += 1,
                b'\\' if self.at(1) == b'\n' => self.i += 2,
                b'#' if self.i == 0 || cl(self.s[self.i - 1]) & META != 0 || self.s[self.i - 1] == b'`' => {
                    self.i = sys::find_byte(&self.s[self.i..], b'\n').map_or(self.s.len(), |n| self.i + n);
                }
                _ => return,
            }
        }
    }
    fn newline(&mut self) -> R<()> {
        self.i += 1;
        if !self.pending.is_empty() { self.read_heredocs()?; }
        Ok(())
    }
    fn newlines(&mut self) -> R<()> {
        loop {
            self.blanks();
            if self.c() == b'\n' && !self.eof() { self.newline()?; } else { return Ok(()); }
        }
    }
    fn read_heredocs(&mut self) -> R<()> {
        for h in core::mem::take(&mut self.pending) {
            let strip = h.raw.borrow().first() == Some(&1);
            let mut body = B::new();
            let mut cont = false;
            let mut found = false;
            let delim = if strip { let n = h.delim.iter().take_while(|&&c| c == b'\t').count(); &h.delim[n..] } else { &h.delim[..] };
            let mut joined = B::new(); // an unquoted line so far, its continuations removed
            while self.i < self.s.len() {
                let e = sys::find_byte(&self.s[self.i..], b'\n').map(|n| self.i + n);
                let end = e.unwrap_or(self.s.len());
                let mut b = self.i;
                if strip && !cont { while b < end && self.s[b] == b'\t' { b += 1; } }
                let mut l = &self.s[b..end];
                if !h.quoted && e.is_some() && l.last() == Some(&b'\\') && l.iter().rev().take_while(|&&c| c == b'\\').count() % 2 == 1 {
                    joined.extend_from_slice(&l[..l.len() - 1]);
                    cont = true;
                    self.i = end + 1;
                    continue;
                }
                if cont { joined.extend_from_slice(l); l = &joined; }
                if l == delim { self.i = (end + 1).min(self.s.len()); found = true; break; }
                if !cont && self.subst > 0 && !h.delim.is_empty() && l.starts_with(&h.delim) && l[h.delim.len()..].contains(&b')') {
                    self.i = b + h.delim.len();
                    break;
                }
                body.extend_from_slice(l);
                body.push(b'\n');
                cont = false;
                joined.clear();
                self.i = (end + 1).min(self.s.len());
            }
            if !found { self.open_heredoc = true; }
            if !found && !self.quiet {
                let m = format!("agentsh: line {}: warning: here-document delimited by end-of-file (wanted `{}')\n", self.line(), String::from_utf8_lossy(&h.delim));
                let _ = sys::write_all(2, m.as_bytes());
            }
            *h.raw.borrow_mut() = body;
        }
        Ok(())
    }

    /// Borrow the command table for parsing only. Execution may change aliases.
    pub fn next_in(&mut self, sh: &crate::shell::Shell) -> R<Option<Cmd>> {
        if !sh.so[crate::shell::so::expand_aliases] { return self.next(); }
        let old = core::mem::replace(self, P::new(vec![]));
        let mut p = P { alias: Some(&sh.cmds), ..old };
        let cmd = p.next();
        *self = P { alias: None, ..p };
        cmd
    }

    /// Parses the next line's worth of commands. None at end of input.
    pub fn next(&mut self) -> R<Option<Cmd>> {
        self.newlines()?;
        if self.eof() { return Ok(None); }
        let mut v = Vec::new();
        loop {
            self.blanks();
            if self.eof() { break; }
            if self.c() == b'\n' { self.newline()?; break; }
            let c = self.and_or()?;
            self.blanks();
            match self.c() {
                b';' if self.at(1) != b';' && self.at(1) != b'&' => { self.i += 1; v.push(c); }
                b'&' => { self.i += 1; v.push(bg(c)); }
                b'\n' => { v.push(c); }
                _ if self.eof() => v.push(c),
                _ => return self.unexpected(),
            }
        }
        if !self.pending.is_empty() { self.read_heredocs()?; }
        Ok(Some(seq(v)))
    }

    /// True if only blanks, comments and newlines remain.
    pub fn at_end(&mut self) -> R<bool> { self.newlines()?; Ok(self.eof()) }

    /// Moves past the current line, to resume after an error.
    pub fn skip_line(&mut self) { self.pending.clear(); self.subst = 0; self.i = sys::find_byte(&self.s[self.i.min(self.s.len())..], b'\n').map_or(self.s.len(), |n| self.i + n + 1); }
    fn peek_kw(&self) -> Option<Kw> {
        let c = self.c();
        if self.fun && c == b'}' && !self.eof() { return Some(Kw::RBrace); }
        if !(c.is_ascii_lowercase() || matches!(c, b'!' | b'{' | b'}' | b'[' | b']')) { return None; }
        let mut e = self.i + 1;
        while e < self.s.len() && cl(self.s[e]) & META == 0 { if e - self.i > 8 { return None; } e += 1; }
        kw_of(&self.s[self.i..e])
    }
    fn kw_len(k: Kw) -> usize {
        match k { Kw::Bang | Kw::LBrace | Kw::RBrace => 1, Kw::If | Kw::Fi | Kw::Do | Kw::Cond | Kw::In | Kw::CondEnd => 2, Kw::For => 3,
            Kw::While | Kw::Until => 5, Kw::Select | Kw::Coproc => 6, Kw::Function => 8, _ => 4 }
    }
    fn expect_kw(&mut self, k: Kw) -> R<()> {
        self.newlines()?;
        if self.peek_kw() == Some(k) { self.i += Self::kw_len(k); Ok(()) } else { self.unexpected() }
    }
    fn at_list_end(&self) -> bool {
        match self.c() {
            0 => self.eof(),
            b')' => true,
            b';' => matches!(self.at(1), b';' | b'&'),
            _ => matches!(self.peek_kw(), Some(Kw::Then | Kw::Elif | Kw::Else | Kw::Fi | Kw::Do | Kw::Done | Kw::Esac | Kw::RBrace)),
        }
    }
    fn list(&mut self, empty_ok: bool) -> R<Cmd> {
        let mut v = Vec::new();
        loop {
            self.newlines()?;
            if self.at_list_end() { break; }
            let c = self.and_or()?;
            self.blanks();
            match self.c() {
                b';' if self.at(1) != b';' && self.at(1) != b'&' => { self.i += 1; v.push(c); }
                b'&' => { self.i += 1; v.push(bg(c)); }
                b'\n' => { v.push(c); }
                _ => { v.push(c); if !self.at_list_end() { return self.unexpected(); } break; }
            }
        }
        if v.is_empty() && !empty_ok { return self.unexpected(); }
        Ok(seq(v))
    }
    fn and_or(&mut self) -> R<Cmd> {
        let mut l = self.pipeline()?;
        loop {
            self.blanks();
            let and = if self.starts(b"&&") { true } else if self.starts(b"||") { false } else { return Ok(l); };
            self.i += 2;
            self.newlines()?;
            let r = self.pipeline()?;
            let line = l.line;
            let b = Box::new((l, r));
            l = Rc::new(Command { kind: if and { K::And(b) } else { K::Or(b) }, redirs: vec![], line });
        }
    }
    fn pipeline(&mut self) -> R<Cmd> {
        self.blanks();
        let line = self.line();
        match self.peek_kw() {
            Some(Kw::Bang) => {
                self.i += 1;
                self.blanks();
                let b = if self.pipe_end() { nop(line) } else { self.pipeline()? };
                return Ok(Rc::new(Command { kind: K::Not(b), redirs: vec![], line }));
            }
            Some(Kw::Time) => {
                self.i += 4;
                self.blanks();
                let mut p = false;
                if self.starts(b"-p") && cl(self.at(2)) & META != 0 { p = true; self.i += 2; self.blanks(); }
                if self.starts(b"--") && cl(self.at(2)) & META != 0 { self.i += 2; self.blanks(); }
                let b = if self.pipe_end() { nop(line) } else { self.pipeline()? };
                return Ok(Rc::new(Command { kind: K::Time(p, b), redirs: vec![], line }));
            }
            _ => {}
        }
        let first = self.command()?;
        self.blanks();
        if self.c() != b'|' || self.at(1) == b'|' { return Ok(first); }
        let mut v = vec![first];
        while self.c() == b'|' && self.at(1) != b'|' {
            self.i += 1;
            if self.c() == b'&' {
                self.i += 1;
                Rc::make_mut(v.last_mut().unwrap()).redirs.push(Redir { fd: RFd::Num(2), op: ROp::DupOut, word: lit_word(b"1"), here: None });
            }
            self.newlines()?;
            v.push(self.command()?);
            self.blanks();
        }
        Ok(Rc::new(Command { kind: K::Pipe(v), redirs: vec![], line }))
    }
    fn pipe_end(&self) -> bool { self.eof() || matches!(self.c(), b';' | b'\n' | b'&' | b'|' | b')') }

    fn command(&mut self) -> R<Cmd> {
        self.blanks();
        let line = self.line();
        let mut cmd = Command { kind: K::Nop, redirs: vec![], line };
        if self.c() == b'(' {
            if self.at(1) == b'(' {
                if let Some(e) = self.arith_end(self.i + 2) {
                    let a = Arith::new(&self.s[self.i + 2..e]);
                    self.i = e + 2;
                    cmd.kind = K::Arith(Box::new(a));
                    return self.redirs(cmd);
                }
            }
            self.i += 1;
            let l = self.list(false)?;
            if self.c() != b')' || self.eof() { return self.unexpected(); }
            self.i += 1;
            cmd.kind = K::Subshell(l);
            return self.redirs(cmd);
        }
        let k = match self.peek_kw() { None | Some(Kw::Time) => return self.simple(cmd), Some(k) => k };
        let start = self.i;
        self.i += Self::kw_len(k);
        cmd.kind = match k {
            Kw::If => {
                let mut arms = Vec::new();
                let mut els = None;
                loop {
                    let c = self.list(false)?;
                    self.expect_kw(Kw::Then)?;
                    let b = self.list(false)?;
                    arms.push((c, b));
                    match self.peek_kw() {
                        Some(Kw::Elif) => { self.i += 4; }
                        Some(Kw::Else) => { self.i += 4; els = Some(self.list(false)?); break; }
                        _ => break,
                    }
                }
                self.expect_kw(Kw::Fi)?;
                K::If(Box::new((arms, els)))
            }
            Kw::While | Kw::Until => {
                let c = self.list(false)?;
                self.expect_kw(Kw::Do)?;
                let b = self.list(false)?;
                self.expect_kw(Kw::Done)?;
                K::While(k == Kw::Until, Box::new((c, b)))
            }
            Kw::For | Kw::Select => self.for_cmd(k == Kw::Select)?,
            Kw::Case => self.case_cmd()?,
            Kw::LBrace => {
                let l = self.list(false)?;
                self.expect_kw(Kw::RBrace)?;
                K::Group(l)
            }
            Kw::Cond => {
                let c = self.cond_or()?;
                self.newlines()?;
                if !self.starts(b"]]") { return self.unexpected(); }
                self.i += 2;
                K::Cond(Box::new(c))
            }
            Kw::Function => {
                self.blanks();
                let s = self.i;
                while !self.eof() && cl(self.c()) & META == 0 { self.i += 1; }
                let name = self.s[s..self.i].to_vec();
                if name.is_empty() { return self.unexpected(); }
                self.blanks();
                if self.c() == b'(' {
                    let save = self.i;
                    self.i += 1;
                    self.blanks();
                    if self.c() == b')' { self.i += 1; } else { self.i = save; }
                }
                return self.func(name, cmd);
            }
            Kw::Coproc => {
                self.blanks();
                let mut name = b"COPROC".to_vec();
                let s = self.i;
                let mut e = s;
                while e < self.s.len() && is_name_char(self.s[e]) { e += 1; }
                if e > s && matches!(self.s.get(e), Some(b' ' | b'\t')) && kw_of(&self.s[s..e]).is_none() {
                    self.i = e;
                    self.blanks();
                    if self.c() == b'(' || matches!(self.peek_kw(), Some(Kw::LBrace | Kw::If | Kw::While | Kw::Until | Kw::For | Kw::Case | Kw::Cond | Kw::Select)) {
                        name = self.s[s..e].to_vec();
                    } else { self.i = s; }
                }
                let b = self.command()?;
                cmd.kind = K::Coproc(Rc::new((name, b)));
                return Ok(Rc::new(cmd));
            }
            _ => { self.i = start; return self.unexpected(); }
        };
        self.redirs(cmd)
    }
    fn redirs(&mut self, mut cmd: Command) -> R<Cmd> {
        loop {
            self.blanks();
            match self.redir()? { Some(r) => cmd.redirs.push(r), None => return Ok(Rc::new(cmd)) }
        }
    }
    fn func(&mut self, name: B, mut cmd: Command) -> R<Cmd> {
        self.newlines()?;
        let ok = self.c() == b'(' || matches!(self.peek_kw(), Some(Kw::LBrace | Kw::If | Kw::While | Kw::Until | Kw::For | Kw::Case | Kw::Cond | Kw::Select));
        if !ok { return self.unexpected(); }
        let body = self.command()?;
        cmd.kind = K::Func(Rc::new(FuncDef { name: Rc::new(name), body }));
        Ok(Rc::new(cmd))
    }
    fn do_body(&mut self) -> R<Cmd> {
        self.newlines()?;
        if self.peek_kw() == Some(Kw::LBrace) {
            self.i += 1;
            let l = self.list(false)?;
            self.expect_kw(Kw::RBrace)?;
            return Ok(l);
        }
        self.expect_kw(Kw::Do)?;
        let l = self.list(false)?;
        self.expect_kw(Kw::Done)?;
        Ok(l)
    }
    fn for_cmd(&mut self, select: bool) -> R<K> {
        self.blanks();
        if !select && self.starts(b"((") {
            let e = match self.arith_end(self.i + 2) { Some(e) => e, None => return self.unexpected() };
            let t = self.s[self.i + 2..e].to_vec();
            let mut parts = vec![];
            let (mut d, mut s) = (0, 0);
            for (i, &c) in t.iter().enumerate() {
                match c { b'(' => d += 1, b')' => d -= 1, b';' if d == 0 => { parts.push(Arith::new(trim(&t[s..i]))); s = i + 1; } _ => {} }
            }
            parts.push(Arith::new(trim(&t[s..])));
            if parts.len() != 3 { return self.err("syntax error: arithmetic expression required"); }
            self.i = e + 2;
            self.blanks();
            if self.c() == b';' { self.i += 1; }
            let b = self.do_body()?;
            let mut it = parts.into_iter();
            return Ok(K::ForArith(Box::new(([it.next().unwrap(), it.next().unwrap(), it.next().unwrap()], b))));
        }
        let s = self.i;
        while cl(self.c()) & META == 0 && !self.eof() { self.i += 1; }
        if s == self.i { return self.unexpected(); }
        let name = self.s[s..self.i].to_vec();
                self.newlines()?;
        let mut words = None;
        if self.starts(b"in") && (self.i + 2 >= self.s.len() || cl(self.at(2)) & META != 0) {
            self.i += 2;
            let mut v = Vec::new();
            loop {
                self.blanks();
                match self.c() {
                    b'\n' if !self.eof() => break,
                    b';' => { self.i += 1; break; }
                    b'<' | b'>' if self.at(1) == b'(' => v.push(self.word(Mode::Normal)?),
                    _ if self.eof() || cl(self.c()) & META != 0 => return self.unexpected(),
                    _ => v.push(self.word(Mode::Normal)?),
                }
            }
            words = Some(v);
        } else {
            self.blanks();
            if self.c() == b';' { self.i += 1; }
        }
        let b = self.do_body()?;
        Ok(K::For(Box::new((intern(&name), words, b, select))))
    }
    fn case_cmd(&mut self) -> R<K> {
        self.blanks();
        if self.eof() || cl(self.c()) & META != 0 && !matches!((self.c(), self.at(1)), (b'<' | b'>', b'(')) { return self.unexpected(); }
        let w = self.word(Mode::Normal)?;
        self.newlines()?;
        if !(self.starts(b"in") && cl(self.at(2)) & META != 0) { return self.unexpected(); }
        self.i += 2;
        let mut items = Vec::new();
        loop {
            self.newlines()?;
            if self.peek_kw() == Some(Kw::Esac) { self.i += 4; break; }
            if self.c() == b'(' { self.i += 1; self.blanks(); }
            let mut pats = Vec::new();
            loop {
                self.blanks();
                if self.eof() || cl(self.c()) & META != 0 { return self.unexpected(); }
                pats.push(self.word(Mode::Normal)?);
                self.blanks();
                match self.c() { b'|' => self.i += 1, b')' => { self.i += 1; break; } _ => return self.unexpected() }
            }
            let body = self.list(true)?;
            let term = if self.starts(b";;&") { self.i += 3; 2 } else if self.starts(b";;") { self.i += 2; 0 } else if self.starts(b";&") { self.i += 2; 1 }
                else if self.peek_kw() == Some(Kw::Esac) { 0 } else { return self.unexpected(); };
            items.push(CaseItem { pats, body, term });
        }
        Ok(K::Case(Box::new((w, items))))
    }

    fn cond_or(&mut self) -> R<Cond> {
        let mut l = self.cond_and()?;
        loop {
            self.newlines()?;
            if !self.starts(b"||") { return Ok(l); }
            self.i += 2;
            l = Cond::Or(Box::new(l), Box::new(self.cond_and()?));
        }
    }
    fn cond_and(&mut self) -> R<Cond> {
        let mut l = self.cond_not()?;
        loop {
            self.newlines()?;
            if !self.starts(b"&&") { return Ok(l); }
            self.i += 2;
            l = Cond::And(Box::new(l), Box::new(self.cond_not()?));
        }
    }
    fn cond_not(&mut self) -> R<Cond> {
        self.newlines()?;
        if self.c() == b'!' && cl(self.at(1)) & META != 0 {
            self.i += 1;
            return Ok(Cond::Not(Box::new(self.cond_not()?)));
        }
        if self.c() == b'(' {
            self.i += 1;
            let c = self.cond_or()?;
            self.newlines()?;
            if self.c() != b')' { return self.unexpected(); }
            self.i += 1;
            return Ok(Cond::Group(Box::new(c)));
        }
        let w = self.cond_word(Mode::Normal)?;
        if w.text() == b"]]" { self.i -= 2; return self.unexpected(); }
        self.blanks();
        if w.text().len() == 2 && w.text()[0] == b'-' && b"abcdefghknoprstuvwxzGLNORS".contains(&w.text()[1]) && self.starts(b"]]") { return self.unexpected(); }
        let end = |p: &P| p.eof() || p.starts(b"]]") || p.starts(b"&&") || p.starts(b"||") || p.c() == b')' || p.c() == b'\n';
        if w.text().len() == 2 && w.text()[0] == b'-' && b"abcdefghknoprstuvwxzGLNORS".contains(&w.text()[1]) && !end(self) {
            // `-x op word` can still be a binary comparison of the literal "-x".
            let save = self.i;
            if self.cond_op().is_none() {
                self.i = save;
                let a = self.cond_word(Mode::Normal)?;
                return Ok(Cond::Un(w.text()[1], a));
            }
            self.i = save;
        }
        if end(self) { return Ok(Cond::Str(w)); }
        let op = match self.cond_op() { Some(o) => o, None => return self.unexpected() };
        self.blanks();
        let m = match op { COp::Match => Mode::Regex, COp::Eq | COp::EqEq | COp::Ne => Mode::Pattern, _ => Mode::Normal };
        let r = self.cond_word(m)?;
        Ok(Cond::Bin(op, w, r))
    }
    fn cond_word(&mut self, m: Mode) -> R<Word> {
        self.blanks();
        if self.eof() { return self.unexpected(); }
        let c = self.c();
        if cl(c) & META != 0 && !(m == Mode::Regex && c == b'(') && !(matches!(c, b'<' | b'>') && self.at(1) == b'(') { return self.unexpected(); }
        self.word(m)
    }
    fn cond_op(&mut self) -> Option<COp> {
        let mut e = self.i;
        if matches!(self.c(), b'<' | b'>') { e += 1; } else { while e < self.s.len() && cl(self.s[e]) & META == 0 { e += 1; } }
        let o = cond_op(&self.s[self.i..e])?;
        self.i = e;
        Some(o)
    }

    fn redir(&mut self) -> R<Option<Redir>> {
        let start = self.i;
        let mut fd = RFd::Def;
        let c = self.c();
        let mut j = self.i;
        if c.is_ascii_digit() {
            while self.s.get(j).map_or(false, |c| c.is_ascii_digit()) { j += 1; }
            if !matches!(self.s.get(j), Some(b'<' | b'>')) { return Ok(None); }
            match core::str::from_utf8(&self.s[self.i..j]).unwrap().parse() { Ok(n) => fd = RFd::Num(n), _ => return Ok(None) }
        } else if c == b'{' {
            j += 1;
            while self.s.get(j).map_or(false, |&c| is_name_char(c)) { j += 1; }
            let n = self.s[self.i + 1..j].to_vec();
            let mut sub = None;
            if self.s.get(j) == Some(&b'[') {
                let e = match self.bracket_end(j + 1) { Some(e) => e, None => return Ok(None) };
                sub = Some(Subscript::new(&self.s[j + 1..e]));
                j = e + 1;
            }
            if self.s.get(j) != Some(&b'}') || !matches!(self.s.get(j + 1), Some(b'<' | b'>')) || !is_name(&n) { return Ok(None); }
            fd = RFd::Var(Rc::new((intern(&n), sub)));
            j += 1;
        } else if c == b'&' {
            if self.at(1) != b'>' { return Ok(None); }
        } else if c != b'<' && c != b'>' { return Ok(None); }
        self.i = j;
        let ops: [(&[u8], ROp); 13] = [(b"&>>", ROp::AndAppend), (b"&>", ROp::AndOut), (b"<<<", ROp::HereStr), (b"<<-", ROp::HereStrip), (b"<<", ROp::Here),
            (b"<&", ROp::DupIn), (b"<>", ROp::RW), (b"<", ROp::In), (b">>", ROp::Append), (b">&", ROp::DupOut), (b">|", ROp::Clobber), (b">", ROp::Out), (b"", ROp::In)];
        let (t, op) = ops.iter().find(|(t, _)| self.starts(t)).unwrap();
        self.i += t.len();
        if matches!(op, ROp::In | ROp::Out) && self.c() == b'(' && t.len() == 1 { self.i = start; return Ok(None); }
        self.blanks();
        if self.eof() || cl(self.c()) & META != 0 && !(matches!(self.c(), b'<' | b'>') && self.at(1) == b'(') { return self.unexpected(); }
        // `> 2> x`: the digits belong to the next redirection, so this one has no target.
        let d = self.s[self.i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if d > 0 && matches!(self.at(d), b'<' | b'>') && !matches!(op, ROp::DupIn | ROp::DupOut) { return self.unexpected(); }
        if matches!(op, ROp::Here | ROp::HereStrip) {
            let s = self.i;
            let (delim, quoted) = self.heredoc_delim()?;
            let h = Rc::new(HereDoc { delim, quoted, raw: RefCell::new(if *op == ROp::HereStrip { vec![1] } else { vec![] }), body: OnceCell::new() });
            self.pending.push(h.clone());
            let raw = self.s[s..self.i].to_vec();
            return Ok(Some(Redir { fd, op: *op, word: Word { at: 0, raw: raw.into(), parts: Box::new([]), fl: W_PURE }, here: Some(h) }));
        }
        let word = self.word(Mode::Normal)?;
        Ok(Some(Redir { fd, op: *op, word, here: None }))
    }
    fn heredoc_delim(&mut self) -> R<(B, bool)> {
        let mut d = B::new();
        let mut q = false;
        while !self.eof() {
            let c = self.c();
            match c {
                b'\'' | b'"' => {
                    q = true;
                    self.i += 1;
                    while self.c() != c {
                        if self.eof() { return self.eof_err("unexpected EOF while looking for matching quote"); }
                        if c == b'"' && self.c() == b'\\' && matches!(self.at(1), b'"' | b'\\') { self.i += 1; }
                        d.push(self.c());
                        self.i += 1;
                    }
                    self.i += 1;
                }
                b'\\' if self.at(1) == b'\n' => self.i += 2,
                b'\\' => { q = true; self.i += 1; if !self.eof() { d.push(self.c()); self.i += 1; } }
                b'$' if matches!(self.at(1), b'\'' | b'"') => self.i += 1,
                _ if cl(c) & META != 0 => break,
                _ => { d.push(c); self.i += 1; }
            }
        }
        Ok((d, q))
    }

    fn simple(&mut self, mut cmd: Command) -> R<Cmd> {
        let mut sc = Simple { assigns: vec![], words: vec![] };
        let mut alias_ok = self.alias.is_some();
        let (mut decl, mut lax) = (false, false);
        loop {
            self.blanks();
            if self.eof() { break; }
            let c = self.c();
            if c.is_ascii_digit() || matches!(c, b'<' | b'>' | b'&' | b'{') {
                if let Some(r) = self.redir()? { cmd.redirs.push(r); continue; }
            }
            if cl(c) & META != 0 && !(matches!(c, b'<' | b'>') && self.at(1) == b'(') {
                if c == b'(' && sc.words.len() == 1 && sc.assigns.is_empty() && cmd.redirs.is_empty() {
                    if let Arg::W(w) = &sc.words[0] {
                        let name = w.text().to_vec();
                        let save = self.i;
                        self.i += 1;
                        self.blanks();
                        if self.c() == b')' { self.i += 1; return self.func(name, cmd); }
                        self.i = save;
                    }
                }
                break;
            }
            if alias_ok {
                alias_ok = false;
                match self.try_alias() {
                    Some(()) => {
                        // An alias ending in a blank lets the next word be an alias, even a reserved word.
                        loop { let more = self.alias_continues(); self.blanks(); if !(more && self.try_alias().is_some()) { break; } }
                        if sc.words.is_empty() && sc.assigns.is_empty() && cmd.redirs.is_empty() { return if self.eof() || self.c() == b'\n' { Ok(Rc::new(cmd)) } else { self.command() }; }
                        alias_ok = true;
                        continue;
                    }
                    None => {}
                }
            }
            if (sc.words.is_empty() || decl || (lax && self.array_assign())) && is_name_start(c) {
                let s = self.i;
                if let Some(a) = self.assignment()? {
                    if decl { let raw = self.s[s..self.i].into(); sc.words.push(Arg::A(Box::new(a), raw)); }
                    else if lax {
                        // `eval a=(...)`: one word, blanks included.
                        let mut w = P::parse_key(&self.s[s..self.i], self.extglob)?;
                        w.parts = Box::new([Part::DQ(w.parts)]);
                        w.fl = 0;
                        sc.words.push(Arg::W(w));
                    } else { sc.assigns.push(a); alias_ok = self.alias.is_some(); }
                    continue;
                }
            }
            let w = self.word(Mode::Normal)?;
            if sc.words.is_empty() || (decl_prefix(&sc.words)) { decl = is_decl(&w); lax = matches!(w.text(), b"eval" | b"let" | b"alias" | b"\\eval"); }
            alias_ok = self.alias_continues();
            sc.words.push(Arg::W(w));
        }
        if sc.words.is_empty() && sc.assigns.is_empty() && cmd.redirs.is_empty() { return self.unexpected(); }
        cmd.kind = K::Simple(sc);
        Ok(Rc::new(cmd))
    }
    /// After a word that ended an alias expansion with a trailing blank, the next word is alias-checked too.
    fn alias_continues(&self) -> bool {
        self.alias.is_some() && self.active.iter().any(|(_, rem)| {
            let e = self.s.len() - rem;
            e > 0 && self.i < e && matches!(self.s[e - 1], b' ' | b'\t') && self.s[self.i..e].iter().all(|c| matches!(c, b' ' | b'\t'))
        })
    }
    fn try_alias(&mut self) -> Option<()> {
        let mut e = self.i;
        while e < self.s.len() && cl(self.s[e]) & META == 0 {
            if matches!(self.s[e], b'\\' | b'\'' | b'"' | b'$' | b'`') { return None; }
            e += 1;
        }
        if e == self.i { return None; }
        let name = &self.s[self.i..e];
        let len = self.s.len();
        let pos = self.i;
        self.active.retain(|(_, rem)| pos < len - rem);
        if self.active.iter().any(|(n, _)| n == name) { return None; }
        let v = self.alias?.get(intern(name).0 as usize)?.alias.as_ref()?;
        let name = name.to_vec();
        self.line();
        if self.quiet && self.orig.is_none() { self.orig = Some(self.s.clone()); }
        let i = self.i;
        // The alias text is a word of its own: `0` before `>` isn't a descriptor.
        let gap = v.last().map_or(false, |c| c.is_ascii_digit()) && matches!(self.s.get(e), Some(b'<' | b'>'));
        self.s.splice(i..e, v.iter().copied().chain(gap.then_some(b' ')));
        self.active.push((name, len - e));
        Some(())
    }

    /// `name=(` or `name+=(` ahead.
    fn array_assign(&self) -> bool {
        let mut j = self.i;
        while j < self.s.len() && is_name_char(self.s[j]) { j += 1; }
        self.s[j..].starts_with(b"=(") || self.s[j..].starts_with(b"+=(")
    }
    fn assignment(&mut self) -> R<Option<Assign>> {
        let s = self.i;
        let mut j = s;
        while j < self.s.len() && is_name_char(self.s[j]) { j += 1; }
        let ne = j;
        let mut sub = None;
        if self.s.get(j) == Some(&b'[') {
            let e = match self.bracket_end(j + 1) { Some(e) => e, None => return self.eof_err("unexpected EOF while looking for matching `]'") };
            if !matches!(self.s.get(e + 1), Some(b'=')) && !(self.s.get(e + 1) == Some(&b'+') && self.s.get(e + 2) == Some(&b'=')) { return Ok(None); }
            sub = Some(Subscript::new(&self.s[j + 1..e]));
            j = e + 1;
        }
        let append = self.s.get(j) == Some(&b'+') && self.s.get(j + 1) == Some(&b'=');
        if append { j += 1; }
        if self.s.get(j) != Some(&b'=') { return Ok(None); }
        let name = intern(&self.s[s..ne]);
        self.i = j + 1;
        let val = if self.c() == b'(' { self.i += 1; AVal::Array(self.array_elems().map_err(|mut e| { if e.code == 2 { e.code = 1; } e })?) } else { AVal::Word(self.value_word()?) };
        Ok(Some(Assign { name, sub, append, val }))
    }
    fn array_elems(&mut self) -> R<Vec<Elem>> {
        let mut v = Vec::new();
        loop {
            self.newlines()?;
            if self.eof() { return self.eof_err("unexpected EOF while looking for matching `)'"); }
            if self.c() == b')' { self.i += 1; return Ok(v); }
            if self.c() == b'[' {
                if self.bracket_end(self.i + 1).is_none() { return self.eof_err("unexpected EOF while looking for matching `]'"); }
                if let Some(e) = self.bracket_end(self.i + 1) {
                    let append = self.s.get(e + 1) == Some(&b'+') && self.s.get(e + 2) == Some(&b'=');
                    if append || self.s.get(e + 1) == Some(&b'=') {
                        let key = Some(Subscript::new(&self.s[self.i + 1..e]));
                        self.i = e + 2 + append as usize;
                        let val = self.value_word()?;
                        v.push(Elem { key, append, val });
                        continue;
                    }
                }
            }
            if cl(self.c()) & META != 0 && !(matches!(self.c(), b'<' | b'>') && self.at(1) == b'(') { return self.unexpected(); }
            let val = self.word(Mode::Normal)?;
            v.push(Elem { key: None, append: false, val });
        }
    }
    /// Parses a whole word as an assignment (`set -k`).
    pub fn parse_assign(s: &[u8], extglob: bool) -> R<Option<Assign>> { let mut p = P::new(s.to_vec()); p.extglob = extglob; p.assignment() }
    /// Parses text as the inside of `name=( ... )`, for run-time compound assignment.
    pub fn parse_array_text(s: B, extglob: bool) -> R<Vec<Elem>> {
        let mut p = P::new(s);
        p.extglob = extglob;
        p.i = 1;
        p.array_elems()
    }
    /// The right-hand side of an assignment: tilde after `:` too, possibly empty.
    fn value_word(&mut self) -> R<Word> {
        if self.eof() || cl(self.c()) & META != 0 && !(matches!(self.c(), b'<' | b'>') && self.at(1) == b'(') {
            return Ok(Word { at: 0, raw: Box::new([]), parts: Box::new([]), fl: W_PURE });
        }
        self.word_inner(Mode::Normal, true)
    }
    fn word(&mut self, m: Mode) -> R<Word> { self.word_inner(m, false) }

    fn tilde(&mut self, wb: &mut WB, assign: bool) {
        let mut e = self.i + 1;
        while e < self.s.len() && cl(self.s[e]) & META == 0 && self.s[e] != b'/' && !(assign && self.s[e] == b':') {
            if matches!(self.s[e], b'\\' | b'\'' | b'"' | b'$' | b'`' | b'{') { wb.lit.push(b'~'); self.i += 1; return; }
            e += 1;
        }
        wb.part(Part::Tilde(self.s[self.i + 1..e].into()));
        self.i = e;
    }

    fn word_inner(&mut self, m: Mode, mut assign: bool) -> R<Word> {
        let start = self.i;
        // Fast path: a run of ordinary characters.
        let mut e = start;
        while e < self.s.len() && cl(self.s[e]) & (META | SPECIAL) == 0 { e += 1; }
        if e > start && (e >= self.s.len() || cl(self.s[e]) & META != 0 && !(m == Mode::Regex && matches!(self.s[e], b'(' | b')' | b'|' | b'<' | b'>' | b'&' | b';'))) {
            self.i = e;
            let l = &self.s[start..e];
            return Ok(Word { at: 0, raw: Box::new([]), parts: Box::new([Part::Lit(l.into())]), fl: W_PURE });
        }
        let mut wb = WB::new();
        wb.lit.extend_from_slice(&self.s[start..e]);
        self.i = e;
        let mut depth = 0;
        let extglob = self.extglob || m == Mode::Pattern;
        while !self.eof() {
            let c = self.c();
            let k = cl(c);
            if k & (META | SPECIAL) == 0 {
                let s = self.i;
                while !self.eof() && cl(self.c()) & (META | SPECIAL) == 0 { self.i += 1; }
                wb.lit.extend_from_slice(&self.s[s..self.i]);
                continue;
            }
            if k & META != 0 {
                if (c == b'<' || c == b'>') && self.at(1) == b'(' && m != Mode::Regex {
                    self.i += 2;
                    let l = self.subst_body()?;
                    wb.part(Part::ProcSub(Rc::new((c == b'>', l))));
                    continue;
                }
                if m == Mode::Regex {
                    match c {
                        b'(' => depth += 1,
                        b')' if depth == 0 => break,
                        b')' => depth -= 1,
                        b'\n' => break,
                        b' ' | b'\t' if depth == 0 => break,
                        _ => {}
                    }
                    wb.lit.push(c);
                    self.i += 1;
                    continue;
                }
                break;
            }
            match c {
                b'\\' => {
                    if self.at(1) == b'\n' { self.i += 2; continue; }
                    if self.i + 1 >= self.s.len() { wb.lit.push(b'\\'); self.i += 1; continue; }
                    let ch = [self.at(1)];
                    self.i += 2;
                    wb.quoted(&ch);
                }
                b'\'' => { let q = self.squote()?; wb.quoted(&q); }
                b'"' => { self.i += 1; let p = self.dq(End::Quote)?; wb.part(Part::DQ(p)); }
                b'$' => self.dollar(&mut wb, false)?,
                b'`' => { let p = self.backtick(false)?; wb.part(p); }
                b'~' if self.i == start => self.tilde(&mut wb, assign),
                b'=' => {
                    wb.lit.push(c);
                    self.i += 1;
                    if !assign && !posix() && wb.parts.is_empty() && is_name(&wb.lit[..wb.lit.len() - 1]) {
                        assign = true;
                        if self.c() == b'~' { self.tilde(&mut wb, true); }
                    }
                }
                b':' => {
                    wb.lit.push(c);
                    self.i += 1;
                    if assign && self.c() == b'~' { self.tilde(&mut wb, true); }
                }
                b'?' | b'*' | b'@' | b'+' | b'!' if extglob && self.at(1) == b'(' && m != Mode::Regex => {
                    wb.glob = true;
                    wb.lit.push(c);
                    self.i += 1;
                    self.ext_group(&mut wb)?;
                }
                b'*' | b'?' | b'[' => {
                    wb.glob = true;
                    wb.lit.push(c);
                    self.i += 1;
                }
                _ => { wb.lit.push(c); self.i += 1; }
            }
        }
        if self.i == start { return self.unexpected(); }
        let raw = self.s[start..self.i].to_vec();
        Ok(wb.finish(&raw, start))
    }
    /// The parenthesised part of an extglob, including nested ones; blanks and `|` are ordinary inside.
    fn ext_group(&mut self, wb: &mut WB) -> R<()> {
        let mut depth = 0;
        loop {
            if self.eof() { return self.eof_err("unexpected EOF while looking for matching `)'"); }
            let c = self.c();
            match c {
                b'(' => { depth += 1; wb.lit.push(c); self.i += 1; }
                b')' => { depth -= 1; wb.lit.push(c); self.i += 1; if depth == 0 { return Ok(()); } }
                b'\\' => { let ch = [self.at(1)]; self.i += 2; wb.quoted(&ch); }
                b'\'' => { let q = self.squote()?; wb.quoted(&q); }
                b'"' => { self.i += 1; let p = self.dq(End::Quote)?; wb.part(Part::DQ(p)); }
                b'$' => self.dollar(wb, false)?,
                b'`' => { let p = self.backtick(false)?; wb.part(p); }
                _ => { wb.lit.push(c); self.i += 1; }
            }
        }
    }
    fn squote(&mut self) -> R<B> {
        match sys::find_byte(&self.s[self.i + 1..], b'\'') {
            Some(n) => { let r = self.s[self.i + 1..self.i + 1 + n].to_vec(); self.i += n + 2; Ok(r) }
            None => self.eof_err("unexpected EOF while looking for matching `''"),
        }
    }
    fn dq(&mut self, end: End) -> R<Box<[Part]>> {
        let mut wb = WB::new();
        loop {
            let s = self.i;
            while self.i < self.s.len() && !matches!(self.s[self.i], b'"' | b'$' | b'`' | b'\\') { self.i += 1; }
            wb.lit.extend_from_slice(&self.s[s..self.i]);
            if self.eof() {
                if matches!(end, End::Quote | End::Inner) { return self.eof_err("unexpected EOF while looking for matching `\"'"); }
                wb.flush();
                return Ok(wb.parts.into());
            }
            match self.c() {
                b'"' => {
                    self.i += 1;
                    match end { End::Quote | End::Inner => { wb.flush(); return Ok(wb.parts.into()); } End::Eof => wb.lit.push(b'"'), End::Arith => {} }
                }
                b'\\' => {
                    let n = self.at(1);
                    match n {
                        b'\n' if self.i + 1 < self.s.len() => self.i += 2,
                        b'$' | b'`' | b'\\' => { wb.lit.push(n); self.i += 2; }
                        b'"' if end != End::Eof => { wb.lit.push(n); self.i += 2; }
                        _ if end == End::Inner && self.i + 1 < self.s.len() => { wb.lit.push(n); self.i += 2; }
                        _ => { wb.lit.push(b'\\'); self.i += 1; }
                    }
                }
                b'$' => self.dollar(&mut wb, true)?,
                _ => { let p = self.backtick(true)?; wb.part(p); }
            }
        }
    }
    /// Parses text with double-quote rules (heredoc bodies, PS4, ...). In arithmetic, inner `"` vanish.
    pub fn parse_dq_text(s: &[u8], extglob: bool, arith: bool) -> R<Word> {
        let mut p = P::new(s.to_vec());
        p.extglob = extglob;
        let parts = p.dq(if arith { End::Arith } else { End::Eof })?;
        Ok(Word { at: 0, raw: Box::new([]), parts: Box::new([Part::DQ(parts)]), fl: 0 })
    }
    /// Parses text as one word in which blanks are ordinary (associative subscripts).
    pub fn parse_key(s: &[u8], extglob: bool) -> R<Word> {
        let mut p = P::new(s.to_vec());
        p.extglob = extglob;
        p.param_word(false, true, 0)
    }
    fn backtick(&mut self, dq: bool) -> R<Part> {
        let line = self.line();
        let s = self.i + 1;
        let mut i = s;
        let mut t = B::new();
        loop {
            if i >= self.s.len() { self.i = i; return self.eof_err("unexpected EOF while looking for matching ``'"); }
            match self.s[i] {
                b'`' => break,
                b'\\' if i + 1 < self.s.len() => {
                    let n = self.s[i + 1];
                    if n == b'\n' { i += 2; continue; }
                    if !(matches!(n, b'$' | b'`' | b'\\') || dq && n == b'"') { t.push(b'\\'); }
                    t.push(n);
                    i += 2;
                }
                c => { t.push(c); i += 1; }
            }
        }
        self.i = i + 1;
        Ok(Part::Cmd(Rc::new(CmdSub { body: OnceCell::new(), backtick: Some(t.into()), line, span: (0, 0) })))
    }
    fn subst_body(&mut self) -> R<Cmd> { self.subst_body1().map_err(|mut e| { if !e.eof { e.code = 127; } e }) }
    fn subst_body1(&mut self) -> R<Cmd> {
        let outer = core::mem::take(&mut self.pending);
        self.subst += 1;
        let fun = core::mem::replace(&mut self.fun, false);
        let l = self.list(true)?;
        self.fun = fun;
        self.subst -= 1;
        let inner = core::mem::replace(&mut self.pending, outer);
        self.pending.extend(inner);
        if self.eof() { return self.eof_err("unexpected EOF while looking for matching `)'"); }
        if self.c() != b')' { return self.unexpected(); }
        self.i += 1;
        Ok(l)
    }
    fn dollar(&mut self, wb: &mut WB, dq: bool) -> R<()> {
        let n = self.at(1);
        match n {
            b'(' => {
                if self.at(2) == b'(' {
                    if let Some(e) = self.arith_end(self.i + 3) {
                        let a = Arith::new(&self.s[self.i + 3..e]);
                        self.i = e + 2;
                        wb.part(Part::Arith(Rc::new(a)));
                        return Ok(());
                    }
                }
                let line = self.line();
                let at = self.i as u32;
                self.i += 2;
                let l = self.subst_body()?;
                let body = OnceCell::new();
                let _ = body.set(l);
                wb.part(Part::Cmd(Rc::new(CmdSub { body, backtick: None, line, span: (at, self.i as u32) })));
            }
            b'[' => {
                match self.bracket_end(self.i + 2) {
                    Some(e) => { let a = Arith::new(&self.s[self.i + 2..e]); self.i = e + 1; wb.part(Part::Arith(Rc::new(a))); }
                    None => return self.eof_err("unexpected EOF while looking for matching `]'"),
                }
            }
            b'{' => { let p = self.brace_param(dq)?; let sep = matches!(p, Part::Var(_)) && self.c() == b'{' && !dq; wb.part(p); if sep { wb.parts.push(Part::Lit(Box::new([]))); } }
            b'\'' if !dq => {
                let s = self.i + 2;
                let mut i = s;
                while i < self.s.len() && self.s[i] != b'\'' { if self.s[i] == b'\\' { i += 1; } i += 1; }
                if i >= self.s.len() { return self.eof_err("unexpected EOF while looking for matching `''"); }
                let v = ansi_c(&self.s[s..i]);
                self.i = i + 1;
                wb.quoted(&v);
            }
            b'"' if !dq => { self.i += 2; let p = self.dq(End::Quote)?; wb.part(Part::DQ(p)); }
            b'?' | b'#' | b'$' | b'!' | b'-' | b'*' | b'@' | b'0'..=b'9' => { self.i += 2; wb.part(Part::Special(n)); }
            _ if is_name_start(n) => {
                let s = self.i + 1;
                let mut e = s;
                while e < self.s.len() && is_name_char(self.s[e]) { e += 1; }
                let v = intern(&self.s[s..e]);
                self.i = e;
                wb.part(Part::Var(v));
            }
            _ => { wb.lit.push(b'$'); self.i += 1; }
        }
        Ok(())
    }
    fn brace_param(&mut self, dq: bool) -> R<Part> {
        let start = self.i;
        self.i += 2;
        if matches!(self.c(), b' ' | b'\t' | b'\n' | b'|') && !self.eof() {
            let reply = self.c() == b'|';
            if reply { self.i += 1; }
            let fun = core::mem::replace(&mut self.fun, true);
            let l = self.list(true)?;
            self.fun = fun;
            if self.c() != b'}' { return self.unexpected(); }
            self.i += 1;
            return Ok(Part::FunSub(Rc::new((reply, l))));
        }
        let mut indirect = false;
        let mut len = false;
        if self.c() == b'#' && self.at(1) != b'}' {
            // ${#x} is a length; ${#-..}, ${#%..} and friends operate on $#.
            let n = self.at(1);
            if is_name_char(n) || matches!(n, b'@' | b'*') || (matches!(n, b'?' | b'!' | b'$' | b'-' | b'#') && self.at(2) == b'}') { len = true; self.i += 1; }
        }
        if !len && self.c() == b'!' && (is_name_char(self.at(1)) || matches!(self.at(1), b'@' | b'*' | b'#' | b'?' | b'!' | b'$')) && self.at(1) != b'}' { indirect = true; self.i += 1; }
        let c = self.c();
        let s = self.i;
        let bad = |p: &mut P<'a>| -> R<Part> {
            p.i = start + 2;
            p.param_word(dq, false, b'}')?;
            if p.eof() { return p.eof_err("unexpected EOF while looking for matching `}'"); }
            p.i += 1;
            Ok(Part::Param(Rc::new(Param { name: PName::Pos(0), sub: None, indirect: false, op: Op::Bad, raw: p.s[start..p.i].into(), pat: Default::default() })))
        };
        let name = if is_name_start(c) {
            while is_name_char(self.c()) { self.i += 1; }
            PName::Var(intern(&self.s[s..self.i]))
        } else if c.is_ascii_digit() {
            while self.c().is_ascii_digit() { self.i += 1; }
            let n = core::str::from_utf8(&self.s[s..self.i]).unwrap().parse().unwrap_or(u32::MAX);
            if n < 10 { PName::Special(b'0' + n as u8) } else { PName::Pos(n) }
        } else if matches!(c, b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!') && !self.eof() { self.i += 1; PName::Special(c) }
        else if self.eof() { return self.eof_err("unexpected EOF while looking for matching `}'"); }
        else { return bad(self); };
        let mut sub = None;
        if self.c() == b'[' && matches!(name, PName::Var(_)) {
            let e = match self.bracket_end(self.i + 1) { Some(e) => e, None => return bad(self) };
            sub = Some(match &self.s[self.i + 1..e] { b"@" => Sub::At, b"*" => Sub::Star, b"" => return bad(self), r => Sub::Idx(Subscript::new(r)) });
            self.i = e + 1;
        }
        let c = self.c();
        let mk = |p: &mut P<'a>, op: Op| -> R<Part> {
            if p.eof() { return p.eof_err("unexpected EOF while looking for matching `}'"); }
            if p.c() != b'}' { return bad(p); }
            p.i += 1;
            Ok(Part::Param(Rc::new(Param { name, sub: sub.clone(), indirect, op, raw: p.s[start..p.i].into(), pat: Default::default() })))
        };
        if len { return mk(self, Op::Len); }
        if c == b'}' {
            if indirect && matches!(sub, Some(Sub::At | Sub::Star)) { indirect = false; self.i += 1;
                return Ok(Part::Param(Rc::new(Param { name, sub, indirect, op: Op::Keys, raw: self.s[start..self.i].into(), pat: Default::default() }))); }
            if !indirect && sub.is_none() {
                self.i += 1;
                match name { PName::Var(v) => return Ok(Part::Var(v)), PName::Special(c) => return Ok(Part::Special(c)), _ => { self.i -= 1; } }
            }
            return mk(self, Op::None);
        }
        if indirect && matches!(c, b'*' | b'@') && self.at(1) == b'}' {
            let pre: Bytes = self.s[s..self.i].into();
            let star = c;
            self.i += 2;
            return Ok(Part::Param(Rc::new(Param { name: PName::Special(star), sub: None, indirect: false, op: Op::Prefix(pre), raw: self.s[start..self.i].into(), pat: Default::default() })));
        }
        self.i += 1;
        let op = match c {
            b':' | b'/' | b'%' | b'=' | b'+' if name == PName::Special(b'#') && self.c() == b'}' => return bad(self),
            b':' if matches!(self.c(), b'-' | b'=' | b'?' | b'+') => { let k = self.c(); self.i += 1; Op::Default(k, true, self.param_word(dq, false, b'}')?) }
            b'-' | b'=' | b'?' | b'+' => Op::Default(c, false, self.param_word(dq, false, b'}')?),
            b':' => {
                let a = self.substr_part()?;
                let b = if self.c() == b':' { self.i += 1; Some(self.substr_part()?) } else { None };
                Op::Substr(a, b)
            }
            b'#' | b'%' => {
                let long = self.c() == c;
                if long { self.i += 1; }
                Op::Trim(c == b'%', long, self.param_word(dq, true, b'}')?)
            }
            b'/' => {
                let mut k = 0;
                if matches!(self.c(), b'/' | b'#' | b'%') { k = self.c(); self.i += 1; }
                let pat = self.param_word(dq, true, b'/')?;
                let rep = if self.c() == b'/' { self.i += 1; Some(self.param_word(dq, true, b'}')?) } else { None };
                Op::Repl(k, pat, rep)
            }
            b'^' | b',' | b'~' => {
                let all = self.c() == c;
                if all { self.i += 1; }
                let w = self.param_word(dq, true, b'}')?;
                let w = if w.parts.is_empty() { None } else { Some(w) };
                if c == b'~' { Op::Toggle(all, w) } else { Op::Case(c == b'^', all, w) }
            }
            b'@' => {
                let t = self.c();
                if self.at(1) != b'}' || !t.is_ascii_alphabetic() { return bad(self); }
                self.i += 1;
                Op::Transform(t)
            }
            _ => return bad(self),
        };
        mk(self, op)
    }
    fn substr_part(&mut self) -> R<Arith> {
        let s = self.i;
        let (mut paren, mut tern) = (0, 0);
        loop {
            if self.eof() { return self.eof_err("unexpected EOF while looking for matching `}'"); }
            match self.c() {
                b'(' => paren += 1,
                b')' => paren -= 1,
                b'?' if paren == 0 => tern += 1,
                b':' if paren == 0 && tern == 0 => break,
                b':' if paren == 0 => tern -= 1,
                b'}' => break,
                b'\\' => self.i = (self.i + 1).min(self.s.len() - 1),
                b'\'' => { self.squote()?; continue; }
                b'"' => { self.i += 1; self.dq(End::Quote)?; continue; }
                b'$' => { let mut w = WB::new(); self.dollar(&mut w, true)?; continue; }
                b'`' => { self.backtick(true)?; continue; }
                b'[' => { if let Some(e) = self.bracket_end(self.i + 1) { self.i = e; } }
                _ => {}
            }
            self.i += 1;
        }
        Ok(Arith::new(&self.s[s..self.i]))
    }
    /// The word after an operator in `${...}`. stop: b'}', b'/' (also stops at `}`), or 0 for end of text.
    fn param_word(&mut self, dq: bool, pattern: bool, stop: u8) -> R<Word> {
        let s = self.i;
        let mut wb = WB::new();
        // Inside double quotes a pair of single quotes stays literal but still hides `}`.
        let mut sq = false;
        if (!dq || pattern) && self.c() == b'~' && stop != 0 { let e = self.s[self.i + 1..].iter().position(|&c| !is_name_char(c)).map_or(self.s.len(), |n| n + self.i + 1);
            if matches!(self.s.get(e), Some(b'/' | b'}')) { wb.part(Part::Tilde(self.s[self.i + 1..e].into())); self.i = e; } }
        loop {
            if self.eof() {
                if sq { return self.eof_err("unexpected EOF while looking for matching `''"); }
                if stop != 0 { return self.eof_err("unexpected EOF while looking for matching `}'"); }
                break;
            }
            let c = self.c();
            match c {
                b'}' if stop != 0 && !sq => break,
                b'\'' if dq && !pattern && stop != 0 && !posix() => { sq = !sq; wb.lit.push(c); self.i += 1; }
                b'$' if dq && !pattern && !sq && self.at(1) == b'\'' && !posix() => self.dollar(&mut wb, false)?,
                b'$' if sq => { let i = self.i; if self.dollar(&mut wb, true).is_err() { self.i = i + 1; wb.lit.push(c); } }
                b'/' if stop == b'/' && (self.i > s || matches!(self.s[s - 1], b'#' | b'%')) => break,
                b'\\' => {
                    let n = self.at(1);
                    if n == b'\n' { self.i += 2; continue; }
                    if self.i + 1 >= self.s.len() { wb.lit.push(b'\\'); self.i += 1; continue; }
                    if dq && !pattern && !matches!(n, b'$' | b'`' | b'"' | b'\\' | b'}') { wb.lit.push(b'\\'); self.i += 1; if n == b'\'' { wb.lit.push(n); self.i += 1; } continue; }
                    self.i += 2;
                    wb.quoted(&[n]);
                }
                b'\'' if !dq || pattern => { let q = self.squote()?; wb.quoted(&q); }
                b'"' if sq => self.i += 1,
                b'"' => { self.i += 1; let p = self.dq(if dq && !pattern { End::Inner } else { End::Quote })?; wb.part(Part::DQ(p)); }
                b'$' => self.dollar(&mut wb, dq && !pattern)?,
                b'`' => { let p = self.backtick(dq)?; wb.part(p); }
                b'<' | b'>' if self.at(1) == b'(' => {
                    self.i += 2;
                    let l = self.subst_body()?;
                    wb.part(Part::ProcSub(Rc::new((c == b'>', l))));
                }
                _ => { if matches!(c, b'*' | b'?' | b'[') { wb.glob = true; } wb.lit.push(c); self.i += 1; }
            }
        }
        let raw = self.s[s..self.i].to_vec();
        Ok(wb.finish(&raw, s))
    }

    /// Skips a quoted or substituted item starting at i, returning the index after it.
    fn skip_item(&self, mut i: usize) -> usize {
        let s = &self.s;
        match s[i] {
            b'\\' => i + 2,
            b'\'' => sys::find_byte(&s[i + 1..], b'\'').map_or(s.len(), |n| i + n + 2),
            b'"' => {
                i += 1;
                while i < s.len() && s[i] != b'"' { i = if matches!(s[i], b'\\' | b'$' | b'`') { self.skip_item(i) } else { i + 1 }; }
                i + 1
            }
            b'`' => { i += 1; while i < s.len() && s[i] != b'`' { if s[i] == b'\\' { i += 1; } i += 1; } i + 1 }
            b'$' if matches!(s.get(i + 1), Some(b'(' | b'{')) => {
                let from = i;
                let (o, c) = if s[i + 1] == b'(' { (b'(', b')') } else { (b'{', b'}') };
                let mut d = 0;
                i += 1;
                while i < s.len() {
                    if s[i] == o { d += 1; } else if s[i] == c { d -= 1; if d == 0 {
                        // The `)` of a case pattern isn't the end; only a real parse can tell.
                        if sys::find(&s[from..i], b"case ").is_some() && s.get(from + 2) != Some(&b'(') {
                            let mut p = P::new(s[from..].to_vec());
                            p.extglob = self.extglob;
                            p.quiet = true;
                            let mut w = WB::new();
                            if p.dollar(&mut w, false).is_ok() { return from + p.i; }
                        }
                        return i + 1;
                    } }
                    i = if matches!(s[i], b'\\' | b'\'' | b'"' | b'`' | b'$') { self.skip_item(i) } else { i + 1 };
                }
                i
            }
            _ => i + 1,
        }
    }
    /// Index of the `))` closing arithmetic that starts at i, or None if it isn't arithmetic.
    fn arith_end(&self, mut i: usize) -> Option<usize> {
        let mut d = 0;
        while i < self.s.len() {
            match self.s[i] {
                b'(' => { d += 1; i += 1; }
                b')' if d > 0 => { d -= 1; i += 1; }
                b')' => return if self.s.get(i + 1) == Some(&b')') { Some(i) } else { None },
                b'\\' | b'\'' | b'"' | b'`' | b'$' => i = self.skip_item(i),
                _ => i += 1,
            }
        }
        None
    }
    fn bracket_end(&self, mut i: usize) -> Option<usize> {
        let mut d = 0;
        while i < self.s.len() {
            match self.s[i] {
                b'[' => { d += 1; i += 1; }
                b']' if d > 0 => { d -= 1; i += 1; }
                b']' => return Some(i),
                b'\\' | b'\'' | b'"' | b'`' | b'$' => i = self.skip_item(i),
                _ => i += 1,
            }
        }
        None
    }
}

fn trim(s: &[u8]) -> &[u8] {
    let a = s.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(s.len());
    let b = s.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(a, |n| n + 1);
    &s[a..b]
}
pub fn cond_op(o: &[u8]) -> Option<COp> {
    Some(match o {
        b"=" => COp::Eq, b"==" => COp::EqEq, b"!=" => COp::Ne, b"=~" => COp::Match, b"<" => COp::Lt, b">" => COp::Gt,
        b"-eq" => COp::NumEq, b"-ne" => COp::NumNe, b"-lt" => COp::NumLt, b"-le" => COp::NumLe, b"-gt" => COp::NumGt, b"-ge" => COp::NumGe,
        b"-nt" => COp::Nt, b"-ot" => COp::Ot, b"-ef" => COp::Ef,
        _ => return None,
    })
}
fn nop(line: u32) -> Cmd { Rc::new(Command { kind: K::Nop, redirs: vec![], line }) }
fn seq(mut v: Vec<Cmd>) -> Cmd {
    if v.len() == 1 { return v.pop().unwrap(); }
    if v.is_empty() { return nop(0); }
    v.shrink_to_fit();
    Rc::new(Command { line: v[0].line, kind: K::Seq(v), redirs: vec![] })
}
fn bg(c: Cmd) -> Cmd { Rc::new(Command { line: c.line, kind: K::Bg(c), redirs: vec![] }) }
fn is_decl(w: &Word) -> bool {
    let n: Option<B> = match &w.parts[..] {
        [Part::Lit(l)] => Some(l.to_vec()),
        [Part::Quoted(q), Part::Lit(l)] => Some([&q[..], &l[..]].concat()),
        _ => None,
    };
    matches!(n.as_deref(), Some(b"declare" | b"typeset" | b"local" | b"export" | b"readonly"))
}
fn decl_prefix(ws: &[Arg]) -> bool {
    ws.iter().all(|a| if let Arg::W(w) = a { matches!(&w.parts[..], [Part::Lit(l)] if matches!(&l[..], b"command" | b"builtin"))
        || matches!(&w.parts[..], [Part::Quoted(q), Part::Lit(l)] if matches!((&q[..], &l[..]), (b"b", b"uiltin") | (b"c", b"ommand"))) } else { false })
}

/// Decodes the escapes of $'...' and ${x@E}.
pub fn ansi_c(s: &[u8]) -> B {
    let mut o = B::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'\\' || i + 1 >= s.len() { o.push(s[i]); i += 1; continue; }
        i += 1;
        let c = s[i];
        i += 1;
        match c {
            b'n' => o.push(b'\n'), b't' => o.push(b'\t'), b'r' => o.push(b'\r'), b'a' => o.push(7), b'b' => o.push(8),
            b'e' | b'E' => o.push(27), b'f' => o.push(12), b'v' => o.push(11),
            b'\\' | b'\'' | b'"' | b'?' => o.push(c),
            b'0'..=b'7' => {
                let mut n = (c - b'0') as u32;
                let mut k = 1;
                while k < 3 && i < s.len() && (b'0'..=b'7').contains(&s[i]) { n = n * 8 + (s[i] - b'0') as u32; i += 1; k += 1; }
                if n & 255 == 0 { break; }
                o.push(n as u8);
            }
            b'x' if s.get(i) == Some(&b'{') => {
                // Any number of digits; the closing brace is optional.
                i += 1;
                let mut n = 0u32;
                while let Some(d) = s.get(i).and_then(|&c| (c as char).to_digit(16)) { n = n << 4 | d; i += 1; }
                if s.get(i) == Some(&b'}') { i += 1; }
                if n & 255 == 0 { break; }
                o.push(n as u8);
            }
            b'x' | b'u' | b'U' => {
                let max = match c { b'x' => 2, b'u' => 4, _ => 8 };
                let (mut n, mut k) = (0u32, 0);
                while k < max && i < s.len() { match (s[i] as char).to_digit(16) { Some(d) => { n = n << 4 | d; i += 1; k += 1; } None => break } }
                if k == 0 { o.push(b'\\'); o.push(c); }
                else if n == 0 { break; }
                else if c == b'x' { o.push(n as u8); } else { push_utf8(&mut o, n); }
            }
            b'c' if i < s.len() => { o.push(if s[i] == b'?' { 127 } else { s[i].to_ascii_uppercase() & 0x1f }); i += if s[i] == b'\\' && s.get(i + 1) == Some(&b'\\') { 2 } else { 1 }; }
            _ => { o.push(b'\\'); o.push(c); }
        }
    }
    o
}
