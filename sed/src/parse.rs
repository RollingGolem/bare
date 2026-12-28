// Reads scripts.
use crate::Opts;
use bare::{cli, locale::{self as loc, decode, Coll}, prelude::*, regex::{Mode, Regex, Syn, Whole}, sys};

#[derive(Clone, Copy)]
pub enum Addr { Line(usize), Step(usize, usize), Last, Re(Option<usize>), /** 0, which only starts a range up to a regex. */ Zero }
#[derive(Clone, Copy)]
pub enum To { Line(usize), Step(usize, usize), Last, Re(Option<usize>), Plus(usize), Multiple(usize) }
pub enum Part { Text(Vec<u8>), Group(usize), Case(u8) }
pub struct Subst { pub re: Option<usize>, pub parts: Vec<Part>, pub global: bool, pub nth: usize, pub print: u32, pub eval: bool, pub file: Option<usize>, /** The replacement, if it never varies. */ pub fixed: Option<Vec<u8>>, /** The highest group used. */ pub groups: usize }
impl Subst {
    #[cold]
    pub fn invalid(&self) -> String { format!("invalid reference \\{} on 's' command's RHS", self.groups) }
}
pub enum Do {
    Open(usize), Close, Append(Vec<u8>), Insert(Vec<u8>), Change(Vec<u8>), Branch(usize), Test(usize), TestNot(usize), Delete, DeleteFirst, Eval(Vec<u8>), Name, Get, GetAdd, Hold, HoldAdd, List(Option<usize>), Next, NextAdd, Print, PrintFirst,
    Quit(Option<usize>), QuitNow(Option<usize>), Read(Vec<u8>, bool), ReadLine(usize), Subst(Box<Subst>), Write(usize), WriteFirst(usize), Swap, Map(Box<Map>), Zap, Number, Label(usize),
}
pub struct Map { pub bytes: Option<[u8; 256]>, pub from: Vec<u32>, pub to: Vec<Vec<u8>> }
/// `on`: within its range; `end`: the line it ends at, if known.
pub struct Cmd { pub a: Option<Addr>, pub to: Option<To>, pub not: bool, pub act: Do, pub on: bool, pub end: usize }
#[derive(PartialEq)]
pub struct Pattern { pub bytes: Vec<u8>, pub display: Option<Vec<u8>>, pub icase: bool, pub multi: bool, pub ere: bool }
pub struct Script { pub cmds: Vec<Cmd>, pub res: Vec<Regex>, pub files: Vec<Vec<u8>>, /** Files for R, by the same index as in ReadLine. */ pub inputs: Vec<Vec<u8>>, open: Vec<(usize, Source)>, pub labels: Vec<(Vec<u8>, usize)>, jumps: Vec<(usize, Vec<u8>)>, pub keys: Vec<Pattern>, first: bool, quiet: bool, count: usize, source: Source, unsafe_cmd: Option<(Source, usize)>,
    /** An a, i or c that waits for its text in the next piece. */ waits: bool }
#[derive(Clone, Copy)]
enum Source { Expression(usize), File(&'static [u8], usize) }
impl Source {
    #[cold]
    fn bad(self, at: usize, m: &[&[u8]]) -> ! {
        match self {
            Self::Expression(n) => cli::die(1, &[format!("-e expression #{n}, char {at}: ").as_bytes(), &m.concat()]),
            Self::File(f, line) => cli::die(1, &[b"file ", f, format!(" line {line}: ").as_bytes(), &m.concat()]),
        }
    }
}
struct P<'a> { s: &'a [u8], i: usize, source: Source, counted: usize, o: &'a Opts }
impl P<'_> {
    fn here(&self) -> Source {
        match self.source {
            Source::File(f, n) => Source::File(f, n + bare::rt::count(&self.s[self.counted..self.i.min(self.s.len())], b'\n')),
            s => s,
        }
    }
    fn mark(&mut self) -> Source { self.source = self.here(); self.counted = self.i; self.source }
    fn bad(&self, m: &[&[u8]]) -> ! { self.here().bad(self.i, m) }
    fn peek(&self) -> Option<u8> { self.s.get(self.i).copied() }
    fn next(&mut self) -> Option<u8> { let c = self.peek(); self.i += 1; if c.is_none() { self.i = self.s.len(); } c }
    fn blanks(&mut self) { while matches!(self.peek(), Some(b' ' | b'\t' | 11..=13)) { self.i += 1; } }
    fn space(&mut self) { while matches!(self.peek(), Some(b' ' | b'\t'..=b'\r')) { self.i += 1; } }
    fn number(&mut self) -> usize { let mut n = 0usize; while let Some(c @ b'0'..=b'9') = self.peek() { n = n.saturating_mul(10).saturating_add((c - b'0') as usize); self.i += 1; } n }
    /// Up to a delimiter that isn't escaped or, in a regex, in brackets. Escaped delimiters lose the backslash.
    fn until(&mut self, d: u8, re: bool, subst: bool) -> Option<Vec<u8>> {
        let mut o = vec![];
        loop {
            let c = self.next_raw()?;
            if c == b'\n' { self.i -= 1; return None; }
            if c == d { return Some(o); }
            if c == b'[' && re && d != b'[' {
                // Up to the bracket's end, everything is ordinary.
                o.push(c);
                if self.peek() == Some(b'^') { o.push(self.next_raw()?); }
                if self.peek() == Some(b']') { o.push(self.next_raw()?); }
                loop {
                    let c = self.next_raw()?;
                    if c == b'\n' { self.i -= 1; return None; }
                    o.push(c);
                    if c == b']' { break; }
                    if c == b'[' { if let Some(k @ (b':' | b'.' | b'=')) = self.peek() { let e = sys::find(&self.s[self.i + 1..], &[k, b']'])? + self.i + 3; o.extend_from_slice(&self.s[self.i..e]); self.i = e; } }
                }
                continue;
            }
            if c == b'\\' {
                let e = self.next_raw()?;
                if self.o.posix && subst && e != d && !matches!(e, b'\n' | b'\\' | b'&' | b'0'..=b'9') {
                    cli::say(&[b"warning: using \"\\", &[e], b"\" in the 's' command is not portable"]);
                }
                if e == d {
                    if !re && e == b'&' { o.push(b'\\'); }
                    o.push(e);
                } else if e == b'\n' || e == b'n' && re { o.push(b'\n'); } else { o.push(b'\\'); o.push(e); }
                continue;
            }
            o.push(c);
        }
    }
    fn next_raw(&mut self) -> Option<u8> { let c = self.s.get(self.i).copied()?; self.i += 1; Some(c) }
    fn word(&mut self) -> &[u8] {
        self.blanks();
        let start = self.i;
        while self.peek().is_some_and(|c| !c.is_ascii_whitespace() && !matches!(c, b';' | b'}' | b'#')) { self.i += 1; }
        &self.s[start..self.i]
    }
    fn line(&mut self) -> Vec<u8> { let e = sys::find_byte(&self.s[self.i..], b'\n').map_or(self.s.len(), |k| self.i + k); let r = self.s[self.i..e].to_vec(); self.i = e + (e < self.s.len()) as usize; r }
}
/// (the character, its length, whether it was given by its number) for what \a, \f, \n, \r, \t, \v, \cX, \dNNN, \oNNN and \xHH stand for, after the backslash, and its length.
fn escape(s: &[u8]) -> Option<(u8, usize, bool)> {
    let num = |radix: u32, max: usize| { let (mut n, mut k) = (0u32, 0); while k < max { let Some(d) = s.get(1 + k).and_then(|c| (*c as char).to_digit(radix)) else { break }; n = n * radix + d; k += 1; } if k == 0 { None } else { Some((n as u8, 1 + k, true)) } };
    match s.first()? { b'a' => Some((7, 1, false)), b'f' => Some((12, 1, false)), b'r' => Some((13, 1, false)), b't' => Some((9, 1, false)), b'v' => Some((11, 1, false)), b'c' if s.len() > 1 => Some((s[1].to_ascii_uppercase() ^ 64, 2, false)), b'd' => num(10, 3), b'o' => num(8, 3), b'x' => num(16, 2), _ => None }
}
/// Normalize escapes before compiling or displaying a regex.
fn escapes(s: &[u8], opts: &Opts, display: bool) -> Vec<u8> {
    let (mut o, mut i, mut set) = (vec![], 0, false);
    while i < s.len() {
        let c = s[i];
        if c == b'\\' && i + 1 < s.len() && !(set && opts.posix) {
            if set && s[i + 1] == b'n' { o.push(b'\n'); i += 2; continue; }
            if let Some((c, n, _)) = escape(&s[i + 1..]) { o.push(c); i += n + 1; continue; }
            // In strict mode GNU regex operators stand for the literal character.
            let next = s[i + 1];
            if opts.posix && !display && (b"wWsSbB<>\x60'".contains(&next) || !opts.ere && b"+?|".contains(&next)) {
                o.push(next); i += 2; continue;
            }
            if set { o.push(c); i += 1; } else { o.extend([c, s[i + 1]]); i += 2; }
            continue;
        }
        if set { if c == b'[' && matches!(s.get(i + 1), Some(b':' | b'.' | b'=')) { if let Some(k) = sys::find(&s[i + 2..], &[s[i + 1], b']']) { o.extend_from_slice(&s[i..i + k + 4]); i += k + 4; continue; } } if c == b']' { set = false; } }
        else if c == b'[' { set = true; o.push(c); i += 1; if s.get(i) == Some(&b'^') { o.push(b'^'); i += 1; } if s.get(i) == Some(&b']') { o.push(b']'); i += 1; } continue; }
        o.push(c);
        i += 1;
    }
    o
}
impl Script {
    pub fn new() -> Script { Script { cmds: vec![], res: vec![], files: vec![], inputs: vec![], open: vec![], labels: vec![], jumps: vec![], keys: vec![], first: true, quiet: false, count: 0, source: Source::Expression(0), unsafe_cmd: None, waits: false } }
    pub fn runtime_error(&self, msg: &[u8]) -> ! { self.source.bad(0, &[msg]) }
    // --sandbox applies even if it follows the script. No files have been opened for writing yet.
    pub fn sandbox(&self) {
        if let Some((source, at)) = self.unsafe_cmd { source.bad(at, &[b"e/r/w commands disabled in sandbox mode"]); }
    }
    fn restricted(&mut self, p: &P) {
        if self.unsafe_cmd.is_none() { self.unsafe_cmd = Some((p.here(), p.i)); }
        if p.o.sandbox { self.sandbox(); }
    }
    pub fn text(&mut self, o: &Opts, t: &[u8]) {
        self.count += 1;
        self.source = Source::Expression(self.count);
        self.read(P { s: t, i: 0, source: self.source, counted: 0, o });
    }
    pub fn file(&mut self, o: &Opts, f: &'static [u8]) {
        let mut t = vec![];
        let r = if f == b"-" { sys::read_all(0, &mut t) } else { sys::read_file(f).map(|v| t = v) };
        if let Err(e) = r { if e != 21 { cli::die(4, &[b"couldn't open file ", f, b": ", &sys::strerr(e)]) } }
        self.source = Source::File(f, 1 + bare::rt::count(&t, b'\n'));
        self.read(P { s: &t, i: 0, source: Source::File(f, 1), counted: 0, o });
    }
    /// Checks what can only be checked at the end. True if the script starts with #n.
    pub fn finish(&mut self) -> bool {
        if let Some((_, source)) = self.open.pop() { source.bad(0, &[b"unmatched '{'"]); }
        for (k, l) in core::mem::take(&mut self.jumps) {
            let to = if l.is_empty() { self.cmds.len() } else { match self.labels.iter().rev().find(|x| x.0 == l) { Some(x) => x.1, None => cli::die(4, &[b"can't find label for jump to '", &l, b"'"]) } };
            match &mut self.cmds[k].act { Do::Branch(t) | Do::Test(t) | Do::TestNot(t) => *t = to, _ => {} }
        }
        self.quiet
    }
    fn regex(&mut self, p: &mut P, d: u8) -> Option<usize> {
        let Some(t) = p.until(d, true, false) else { p.bad(&[b"unterminated address regex"]) };
        let (mut icase, mut multi) = (false, false);
        while !p.o.posix { match p.peek() { Some(b'I') => icase = true, Some(b'M') => multi = true, _ => break } p.i += 1; }
        self.compile(p, t, icase, multi)
    }
    /// The number of a regex; None if it's empty, which means the last one used.
    fn compile(&mut self, p: &P, t: Vec<u8>, icase: bool, multi: bool) -> Option<usize> {
        if t.is_empty() { if icase || multi { p.bad(&[b"cannot specify modifiers on empty regexp"]) } return None; }
        let (bytes, display) = if t.contains(&b'\\') {
            (escapes(&t, p.o, false), p.o.posix.then(|| escapes(&t, p.o, true)))
        } else { (t, None) };
        let key = Pattern { bytes, display, icase, multi, ere: p.o.ere };
        if let Some(k) = self.keys.iter().position(|k| *k == key) { return Some(k); }
        let l = loc::cur(0);
        let m = Mode { utf8: l.utf8, coll: if loc::cur(1).iso { Coll::Iso } else { Coll::Code }, icase };
        let mut r = match Regex::any(&[&key.bytes], m, if p.o.ere { Syn::Sed } else { Syn::Bre }, Whole::No) { Ok(r) => r, Err(e) => p.bad(&[e[0].1.as_bytes()]) };
        if multi { r.lines(); }
        self.res.push(r);
        self.keys.push(key);
        Some(self.res.len() - 1)
    }
    fn address(&mut self, p: &mut P) -> Option<Addr> {
        Some(match p.peek()? {
            b'0'..=b'9' => {
                let n = p.number();
                p.blanks();
                let step = if p.peek() == Some(b'~') && !p.o.posix { p.i += 1; p.blanks(); p.number() } else { 0 };
                if step > 0 { Addr::Step(n, step) } else if n == 0 { Addr::Zero } else { Addr::Line(n) }
            }
            b'$' => { p.i += 1; Addr::Last }
            b'/' => { p.i += 1; Addr::Re(self.regex(p, b'/')) }
            b'\\' => { p.i += 1; let Some(d) = p.next() else { p.bad(&[b"unexpected ','"]) }; Addr::Re(self.regex(p, d)) }
            _ => return None,
        })
    }
    /// After a command only a separator may follow.
    fn end(&mut self, p: &mut P) {
        p.blanks();
        match p.peek() { None | Some(b'}' | b'#') => {} Some(b'\n' | b';') => p.i += 1, _ => { p.i += 1; p.bad(&[b"extra characters after command"]) } }
    }
    fn out(&mut self, p: &mut P) -> usize {
        p.blanks();
        let f = p.line();
        if f.is_empty() { p.bad(&[b"missing filename in r/R/w/W commands"]) }
        self.files.iter().position(|x| *x == f).unwrap_or_else(|| { self.files.push(f); self.files.len() - 1 })
    }
    /// The text of a, i and c.
    fn words(&mut self, p: &mut P) -> Vec<u8> {
        p.blanks();
        let mut o = vec![];
        if p.peek() == Some(b'\\') {
            p.i += 1;
            match p.peek() {
                None if p.o.posix => p.bad(&[b"incomplete command"]),
                None => { self.waits = true; return o; }
                Some(b'\n') => p.i += 1,
                _ => {}
            }
        } else if p.o.posix || p.peek().is_none() {
            p.next();
            p.bad(&[b"expected \\ after 'a', 'c' or 'i'"]);
        }
        self.body(p, &mut o);
        o
    }
    fn body(&mut self, p: &mut P, o: &mut Vec<u8>) {
        while let Some(c) = p.next() {
            if c == b'\n' { break; }
            if c == b'\\' {
                if let Some((c, n, _)) = escape(&p.s[p.i..]) { o.push(c); p.i += n; continue; }
                match p.next() { Some(b'n') => o.push(b'\n'), Some(c) => o.push(c), None if p.o.posix => p.bad(&[b"incomplete command"]), None => { self.waits = true; o.push(b'\n'); return; } }
                continue;
            }
            o.push(c);
        }
        o.push(b'\n');
    }
    fn read(&mut self, mut p: P) {
        if core::mem::take(&mut self.waits) {
            let mut o = vec![];
            self.body(&mut p, &mut o);
            if let Some(Cmd { act: Do::Append(t) | Do::Insert(t) | Do::Change(t), .. }) = self.cmds.last_mut() { t.extend(o); }
        }
        if core::mem::replace(&mut self.first, false) && p.s.starts_with(b"#n") { self.quiet = true; }
        loop {
            while matches!(p.peek(), Some(b' ' | b'\t'..=b'\r' | b';')) { p.i += 1; }
            if p.peek().is_none() { return; }
            if p.peek() == Some(b'#') { p.line(); continue; }
            let mut a = self.address(&mut p);
            let mut to = None;
            if a.is_some() {
                p.blanks();
                if p.peek() == Some(b',') {
                    p.i += 1;
                    p.blanks();
                    to = Some(match p.peek() {
                        Some(b'+') if !p.o.posix => { p.i += 1; To::Plus(p.number()) }
                        Some(b'~') if !p.o.posix => { p.i += 1; To::Multiple(p.number()) }
                        _ => match self.address(&mut p) { Some(Addr::Line(n)) => To::Line(n), Some(Addr::Step(n, s)) => To::Step(n, s), Some(Addr::Zero) => To::Line(0), Some(Addr::Last) => To::Last, Some(Addr::Re(r)) => To::Re(r), None => { p.i += 1; p.bad(&[b"unexpected ','"]) } },
                    });
                }
                if matches!(a, Some(Addr::Zero)) && (p.o.posix || !(matches!(to, Some(To::Re(_))) || to.is_none() && p.peek() == Some(b'r'))) { p.i += 1; p.bad(&[b"invalid usage of line address 0"]) }
            }
            p.space();
            let mut not = false;
            if p.peek() == Some(b'!') {
                not = true; p.i += 1; p.space();
                if p.peek() == Some(b'!') { p.i += 1; p.bad(&[b"multiple '!'s"]) }
            }
            let Some(c) = p.next() else { p.bad(&[b"missing command"]) };
            if p.o.posix {
                if b"eFQRTWvz".contains(&c) { p.bad(&[b"unknown command: '", &[c], b"'"]) }
                if to.is_some() && b"ailr=".contains(&c) { p.bad(&[b"command only uses one address"]) }
            }
            if b"erRwW".contains(&c) { self.restricted(&p); }
            let k = self.cmds.len();
            let none = |p: &P, a: bool| if a { p.bad(&[b"comments don't accept any addresses"]) };
            let act = match c {
                b'#' => { none(&p, a.is_some()); p.line(); continue; }
                b':' => {
                    if a.is_some() { p.bad(&[b": doesn't want any addresses"]) }
                    let l = p.word().to_vec();
                    if l.is_empty() { p.bad(&[b"\":\" lacks a label"]) }
                    self.labels.push((l, k));
                    Do::Label(self.labels.len() - 1)
                }
                b'{' => { self.open.push((k, p.mark())); Do::Open(0) }
                b'}' => {
                    let Some((o, _)) = self.open.pop() else { p.bad(&[b"unexpected '}'"]) };
                    if a.is_some() { p.bad(&[b"} doesn't want any addresses"]) }
                    if let Do::Open(e) = &mut self.cmds[o].act { *e = k; }
                    self.end(&mut p);
                    Do::Close
                }
                b'a' | b'i' | b'c' => { let t = self.words(&mut p); match c { b'a' => Do::Append(t), b'i' => Do::Insert(t), _ => Do::Change(t) } }
                b'b' | b't' | b'T' => {
                    self.jumps.push((k, p.word().to_vec()));
                    match c { b'b' => Do::Branch(0), b't' => Do::Test(0), _ => Do::TestNot(0) }
                }
                b'r' => { p.blanks(); let f = p.line(); if f.is_empty() { p.bad(&[b"missing filename in r/R/w/W commands"]) }
                    let before = matches!(a, Some(Addr::Zero)) && to.is_none();
                    if before { a = Some(Addr::Line(1)); }
                    Do::Read(f, before)
                }
                b'R' => { p.blanks(); let f = p.line(); if f.is_empty() { p.bad(&[b"missing filename in r/R/w/W commands"]) } let k = self.inputs.iter().position(|x| *x == f).unwrap_or_else(|| { self.inputs.push(f); self.inputs.len() - 1 }); Do::ReadLine(k) }
                b'w' => Do::Write(self.out(&mut p)), b'W' => Do::WriteFirst(self.out(&mut p)),
                b'e' => { p.blanks(); Do::Eval(p.line()) }
                b's' => self.subst(&mut p), b'y' => self.map(&mut p),
                b'q' | b'Q' | b'l' => {
                    if c != b'l' && to.is_some() { p.bad(&[b"command only uses one address"]) }
                    p.blanks();
                    let n = if !p.o.posix && p.peek().is_some_and(|c| c.is_ascii_digit()) { Some(p.number()) } else { None };
                    self.end(&mut p);
                    match c { b'q' => Do::Quit(n), b'Q' => Do::QuitNow(n), _ => Do::List(n) }
                }
                b'v' => {
                    let v = p.word().split(|c| *c == b'.').map(|n| core::str::from_utf8(n).ok().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0));
                    if v.cmp([4, 10]).is_gt() { p.bad(&[b"expected newer version of sed"]) }
                    continue;
                }
                _ => {
                    let d = match c { b'd' => Do::Delete, b'D' => Do::DeleteFirst, b'F' => Do::Name, b'g' => Do::Get, b'G' => Do::GetAdd, b'h' => Do::Hold, b'H' => Do::HoldAdd, b'n' => Do::Next, b'N' => Do::NextAdd, b'p' => Do::Print, b'P' => Do::PrintFirst, b'x' => Do::Swap, b'z' => Do::Zap, b'=' => Do::Number, _ => p.bad(&[b"unknown command: '", &[c], b"'"]) };
                    self.end(&mut p);
                    d
                }
            };
            let on = matches!(a, Some(Addr::Zero));
            self.cmds.push(Cmd { a, to, not, act, on, end: usize::MAX });
        }
    }
    fn subst(&mut self, p: &mut P) -> Do {
        let lost = |p: &P| -> ! { p.bad(&[b"unterminated 's' command"]) };
        let Some(d) = p.next() else { lost(p) };
        let Some(re) = p.until(d, true, true) else { lost(p) };
        let Some(new) = p.until(d, false, true) else { lost(p) };
        let mut s = Subst { re: None, parts: vec![], global: false, nth: 0, print: 0, eval: false, file: None, fixed: None, groups: 0 };
        let (mut icase, mut multi) = (false, false);
        loop {
            match p.peek() {
                Some(b'g') => { p.i += 1; if s.global { p.bad(&[b"multiple 'g' options to 's' command"]) } s.global = true; }
                Some(b'p') => { p.i += 1; if s.print > 0 { p.bad(&[b"multiple 'p' options to 's' command"]) } s.print = 1 + s.eval as u32; }
                Some(b'i' | b'I') if !p.o.posix => { p.i += 1; icase = true; }
                Some(b'm' | b'M') if !p.o.posix => { p.i += 1; multi = true; }
                Some(b'e') if !p.o.posix => { p.i += 1; self.restricted(p); s.eval = true; }
                Some(b'0'..=b'9') => { if s.nth > 0 { p.i += 1; p.bad(&[b"multiple number options to 's' command"]) } s.nth = p.number(); if s.nth == 0 { p.bad(&[b"number option to 's' command may not be zero"]) } }
                Some(b'w') => { p.i += 1; self.restricted(p); s.file = Some(self.out(p)); break; }
                Some(b' ' | b'\t' | b'\r') => p.i += 1,
                None | Some(b'}' | b'#') => break,
                Some(b'\n' | b';') => { p.i += 1; break; }
                _ => { p.i += 1; p.bad(&[b"unknown option to 's'"]) }
            }
        }
        s.re = self.compile(p, re, icase, multi);
        // The replacement, in pieces.
        let mut t = vec![];
        let mut i = 0;
        let push = |t: &mut Vec<u8>, s: &mut Subst, x: Part| { if !t.is_empty() { s.parts.push(Part::Text(core::mem::take(t))); } s.parts.push(x); };
        while i < new.len() {
            let c = new[i];
            i += 1;
            if c == b'&' { push(&mut t, &mut s, Part::Group(0)); continue; }
            if c != b'\\' || i == new.len() { t.push(c); continue; }
            let c = new[i];
            match c {
                b'0'..=b'9' => { let n = (c - b'0') as usize; s.groups = s.groups.max(n); push(&mut t, &mut s, Part::Group(n)); }
                b'L' | b'U' | b'l' | b'u' | b'E' if !p.o.posix => push(&mut t, &mut s, Part::Case(c)),
                b'n' => t.push(b'\n'),
                _ => if let Some((c, n, _)) = escape(&new[i..]) { t.push(c); i += n; continue; } else { t.push(c) },
            }
            i += 1;
        }
        if !t.is_empty() { s.parts.push(Part::Text(t)); }
        if let Some(r) = s.re { if !p.o.posix && s.groups > self.res[r].ngroup { p.bad(&[s.invalid().as_bytes()]) } }
        s.fixed = match &s.parts[..] { [] => Some(vec![]), [Part::Text(t)] => Some(t.clone()), _ => None };
        Do::Subst(Box::new(s))
    }
    fn map(&mut self, p: &mut P) -> Do {
        let lost = |p: &P| -> ! { p.bad(&[b"unterminated 'y' command"]) };
        let Some(d) = p.next() else { lost(p) };
        let Some(a) = p.until(d, false, false) else { lost(p) };
        let Some(b) = p.until(d, false, false) else { lost(p) };
        let utf8 = loc::cur(0).utf8;
        let chars = |s: &[u8]| {
            let (mut v, mut i) = (vec![], 0);
            while i < s.len() {
                if s[i] == b'\\' && i + 1 < s.len() { if s[i + 1] == b'\\' { v.push(vec![b'\\']); i += 2; continue; } if s[i + 1] == b'n' { v.push(vec![b'\n']); i += 2; continue; } if let Some((c, n, _)) = escape(&s[i + 1..]) { v.push(vec![c]); i += n + 1; continue; } if s[i + 1] == b'&' { i += 1; } }
                let n = decode(s, i, utf8).1;
                v.push(s[i..i + n].to_vec());
                i += n;
            }
            v
        };
        let (a, b) = (chars(&a), chars(&b));
        self.end(p);
        if a.len() != b.len() { p.bad(&[b"'y' command strings have different lengths"]) }
        let mut bytes = [0u8; 256];
        for i in 0..256 { bytes[i] = i as u8; }
        let simple = a.iter().chain(&b).all(|c| c.len() == 1);
        if simple {
            for (x, y) in a.iter().zip(&b) { bytes[x[0] as usize] = y[0]; }
            if utf8 { for (x, y) in a.iter().zip(&b).rev() { bytes[x[0] as usize] = y[0]; } }
        }
        Do::Map(Box::new(Map { bytes: if simple { Some(bytes) } else { None }, from: a.iter().map(|c| decode(c, 0, utf8).0).collect(), to: b }))
    }
}
