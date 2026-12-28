use super::*;
use alloc::collections::BTreeMap;
use bare::{locale, regex::{Mode, Syn, Whole}, rt, sys};
use Expr::*;
mod functions;
use functions::{Effect, Functions};

type R<T> = Result<T, ()>;
fn check(ok: bool) -> R<()> { ok.then_some(()).ok_or(()) }
fn ident(c: u8) -> bool { c.is_ascii_alphabetic() || c == b'_' }
fn name(s: &[u8]) -> bool { !s.is_empty() && ident(s[0]) && s.iter().all(|&c| ident(c) || c.is_ascii_digit()) }
fn assignment(s: B) -> Option<(B, B)> {
    let i = rt::memchr(s, b'=')?;
    name(&s[..i]).then_some((&s[..i], &s[i + 1..]))
}

// Pin the path before opening it for reading. A pipe or device must remain untouched for gawk.
fn script(file: B, left: usize) -> R<B> {
    check(!matches!(file, b"" | b"-"))?;
    let paths = rt::getenv(b"AWKPATH").filter(|s| !s.is_empty()).unwrap_or(AWKPATH);
    let search = if file.contains(&b'/') { &b""[..] } else { paths };
    for suffix in [&b""[..], b".awk"] {
        for dir in search.split(|&c| c == b':') {
            let slash = if dir.is_empty() || dir.ends_with(b"/") { &b""[..] } else { b"/" };
            let path = [dir, slash, file, suffix, b"\0"].concat();
            check(![&b"/dev/"[..], b"/proc/", b"/sys/"].iter().any(|p| path.starts_with(p)))?;
            let pin = unsafe { sys::open(path.as_ptr(), 0o10000000 | sys::O_CLOEXEC, 0) }; // O_PATH
            if pin < 0 {
                check(matches!(sys::errno(), sys::ENOENT | 20))?;
                continue;
            }
            let st = sys::do_fstat(pin).filter(|s| s.mode & sys::S_IFMT == sys::S_IFREG && (1..=left as i64).contains(&s.size));
            let fd = if st.is_some() {
                let path = format!("/proc/self/fd/{pin}\0");
                unsafe { sys::open(path.as_ptr(), sys::O_CLOEXEC | 0o4400, 0) }
            } else { -1 };
            unsafe { sys::close(pin); }
            check(fd >= 0)?;
            let size = st.ok_or(())?.size as usize;
            let mut data = vec![0; size + 1];
            let n = unsafe { sys::read(fd, data.as_mut_ptr(), data.len()) };
            unsafe { sys::close(fd); }
            check(n == size as isize && !data[..size].contains(&0))?;
            data.pop();
            return Ok(data.leak());
        }
    }
    Err(())
}

pub fn program(args: &[B]) -> R<Program> {
    for env in [b"POSIXLY_CORRECT".as_slice(), b"GAWK_PERSIST_FILE", b"GAWK_READ_TIMEOUT", b"GAWK_MSG_SRC",
                b"AWK_HASH", b"INT_CHAIN_MAX", b"STR_CHAIN_MAX", b"NHAT"] { check(rt::getenv(env).is_none())?; }
    let mut i = 1;
    let mut byte = false;
    let mut options = vec![];
    let mut parts = vec![];
    let mut exec = false;
    while let Some(&arg) = args.get(i) {
        if arg.len() < 2 || arg[0] != b'-' { break; }
        i += 1;
        if arg == b"--" { break; }
        if matches!(arg, b"-b" | b"--characters-as-bytes") { byte = true; continue; }
        let (key, val) = if arg[1] == b'-' {
            let k = rt::memchr(arg, b'=').unwrap_or(arg.len());
            let key = match &arg[..k] { b"--assign" => b'v', b"--field-separator" => b'F', b"--source" => b'e',
                b"--file" => b'f', b"--exec" => b'E', _ => return Err(()) };
            (key, arg.get(k + 1..))
        } else { (arg[1], arg.get(2..).filter(|s| !s.is_empty())) };
        let val = match val { Some(v) => v, None => { i += 1; *args.get(i - 1).ok_or(())? } };
        match key {
            b'F' => options.push((b"FS".as_slice(), val)),
            b'v' => options.push(assignment(val).ok_or(())?),
            b'e' if !val.is_empty() => parts.push((false, val)),
            b'f' | b'E' => {
                parts.push((true, val));
                if key == b'E' { exec = true; break; }
            }
            _ => return Err(()),
        }
    }
    if parts.is_empty() { parts.push((false, *args.get(i).ok_or(())?)); i += 1; }
    let mut p = Parser {
        newlines: vec![], file: INLINE.file, track: parts.len() > 1, s: b"", at: 0, start: 0, t: b"", depth: 0, nodes: 0, loops: 0, phase: b"", getline: false,
        ids: BTreeMap::new(), names: BUILTINS.to_vec(), vars: vec![Binding::default(); BUILTINS.len()], patterns: vec![], icase: false,
        utf8: !byte && locale::cur(0).utf8, functions: Functions::default(),
    };
    let mut init = vec![];
    for (k, v) in options {
        let set = p.assignment(k, v)?;
        if set.0 >= BUILTINS.len() { p.vars[set.0].initial = Some(set.1.clone()); }
        init.push(set);
    }
    let mut files = vec![];
    let mut argv = vec![cli::base(args[0])];
    for &a in &args[i..] {
        check(!a.starts_with(b"/dev/fd/") && !a.starts_with(b"/inet"))?;
        argv.push(a);
        if let Some((k, v)) = assignment(a).filter(|_| !exec) { files.push(File::Set(p.assignment(k, v)?)); }
        else { files.push(File::Read(a)); }
    }
    let mut code = Code::default();
    let mut left = 32768;
    for (file, part) in parts {
        p.s = if file { script(part, left)? } else { part };
        left = left.checked_sub(p.s.len()).ok_or(())?;
        p.file = if file { part } else { INLINE.file };
        p.track |= file;
        p.newlines.clear();
        p.newlines.extend(p.s.iter().enumerate().filter_map(|(i, &c)| (c == b'\n').then_some(i)));
        p.at = 0;
        p.advance();
        p.code(&mut code)?;
    }
    check(!p.getline || code.before.is_empty() && code.after.is_empty())?;
    let functions = p.link()?;
    let arrays = [ARGV, ENVIRON].into_iter().filter(|&i| p.vars[i].kind == Kind::Array).collect();
    let compile = |icase| p.patterns.iter().map(|s| {
        let pattern = if icase { Some(fold_pattern(s)?) } else { None };
        let mode = Mode { utf8: p.utf8, coll: locale::Coll::Code, icase: false };
        let re = bare::regex::Regex::any(&[pattern.as_ref().unwrap_or(s)], mode, Syn::Ere, Whole::No).map_err(|_| ())?;
        check(re.warn.is_empty())?;
        Ok(re)
    }).collect::<R<Vec<_>>>();
    let regex = compile(false)?;
    let folded = if p.icase { compile(true)? } else { vec![] };
    Ok(Program { code, functions, names: p.names, arrays, regex, folded, init, files, argv, utf8: p.utf8 })
}

// MinRX folds ASCII ranges within ASCII. Unicode uppercasing would also
// admit dotless i and long s, and make [:upper:] match uncased letters.
fn fold_pattern(mut s: &[u8]) -> R<Vec<u8>> {
    check(s.is_ascii())?;
    let mut out = Vec::with_capacity(s.len());
    let mut class = false;
    while let Some((&c, rest)) = s.split_first() {
        s = rest;
        match c {
            b'\\' if !class => {
                let (&d, rest) = s.split_first().ok_or(())?;
                out.extend_from_slice(&[c, d]);
                s = rest;
            }
            b'[' if !class => {
                class = true;
                out.push(c);
                for &d in b"^]" { if s.first() == Some(&d) { out.push(d); s = &s[1..]; } }
            }
            b'[' if s.starts_with(b":") => {
                let n = rt::memmem(s, b":]").ok_or(())? + 2;
                if matches!(&s[..n], b":lower:]" | b":upper:]") { out.extend_from_slice(b"[:upper:][:lower:]"); }
                else { out.push(c); out.extend_from_slice(&s[..n]); }
                s = &s[n..];
            }
            b'[' => return Err(()),
            b']' => { class = false; out.push(c); }
            _ if class && matches!(s, [b'-', d, ..] if *d != b']') => {
                let d = s[1];
                out.extend_from_slice(&[c, b'-', d]);
                if c.is_ascii_alphabetic() && d.is_ascii_alphabetic() && (c ^ d) & 32 == 0 {
                    out.extend_from_slice(&[c ^ 32, b'-', d ^ 32]);
                } else { check(c.is_ascii_digit() && d.is_ascii_digit())?; }
                s = &s[2..];
            }
            _ if c.is_ascii_alphabetic() && class => out.extend_from_slice(&[c, c ^ 32]),
            _ if c.is_ascii_alphabetic() => out.extend_from_slice(&[b'[', c, c ^ 32, b']']),
            _ => out.push(c),
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Kind { #[default] Free, Scalar, Array }
#[derive(Clone, Default)]
struct Binding { kind: Kind, initial: Option<Value>, frozen: bool, written: bool }
struct Parser {
    newlines: Vec<usize>, file: B, track: bool, s: B, at: usize, start: usize, t: B, depth: usize, nodes: usize, loops: usize, phase: B,
    ids: BTreeMap<B, Id>, names: Vec<B>, vars: Vec<Binding>, patterns: Vec<Vec<u8>>, icase: bool, utf8: bool, getline: bool,
    functions: Functions,
}
fn variable(key: B) -> bool {
    name(key) && !matches!(key, b"if"|b"else"|b"for"|b"while"|b"do"|b"break"|b"continue"|b"exit"|b"print"|b"printf"|
        b"in"|b"delete"|b"next"|b"nextfile"|b"getline"|b"BEGIN"|b"END"|b"BEGINFILE"|b"ENDFILE"|b"func"|b"function"|
        b"return"|b"switch"|b"case"|b"default"|b"PROCINFO"|b"FUNCTAB"|b"SYMTAB"|b"FPAT"|b"FIELDWIDTHS"|b"BINMODE"|
        b"TEXTDOMAIN"|b"LINT"|b"PREC"|b"ROUNDMODE"|b"system"|b"close"|b"fflush"|b"length"|b"sub"|b"gsub"|b"gensub"|
        b"match"|b"split"|b"patsplit"|b"substr"|b"index"|b"sprintf"|b"int"|b"log"|b"exp"|b"sqrt"|b"sin"|b"cos"|b"atan2"|
        b"srand"|b"rand"|b"tolower"|b"toupper"|b"strtonum"|b"strftime"|b"systime"|b"mktime"|b"asort"|b"asorti"|b"isarray"|
        b"typeof"|b"and"|b"or"|b"xor"|b"compl"|b"lshift"|b"rshift"|b"dcgettext"|b"dcngettext"|b"bindtextdomain")
}
impl Parser {
    fn id(&mut self, key: B, kind: Kind) -> R<Id> {
        let i = if let Some(&id) = self.functions.locals.get(key) { id }
        else if let Some(i) = BUILTINS.iter().position(|&n| n == key) { i }
        else {
            check(variable(key) && !self.functions.names.contains_key(key))?;
            *self.ids.entry(key).or_insert_with(|| {
                self.names.push(key);
                self.vars.push(Binding::default());
                self.names.len() - 1
            })
        };
        self.bind(i, kind)?;
        Ok(i)
    }
    fn bind(&mut self, i: Id, kind: Kind) -> R<()> {
        let kind = if kind == Kind::Free && matches!(i, ARGV | ENVIRON) { Kind::Array } else { kind };
        if kind != Kind::Free {
            check(self.vars[i].kind == Kind::Free || self.vars[i].kind == kind)?;
            check(i >= BUILTINS.len() || (kind == Kind::Array) == matches!(i, ARGV | ENVIRON))?;
            self.vars[i].kind = kind;
        }
        Ok(())
    }
    fn array_target(&mut self, i: Id) -> R<()> {
        check(i >= BUILTINS.len())?;
        self.vars[i].written = true;
        Ok(())
    }
    fn assignment(&mut self, k: B, v: B) -> R<Assignment> {
        let id = self.id(k, Kind::Scalar)?;
        check(!v.starts_with(b"@/"))?;
        let val = Value::Input(value::Text::new(unescape(v, false, self.utf8)?));
        let cfg = self.config(id, Some(&val))?;
        Ok(Assignment(id, val, cfg))
    }
    fn config(&mut self, id: Id, v: Option<&Value>) -> R<Config> {
        check(!self.vars[id].frozen)?;
        self.vars[id].initial = None;
        let text = || match v { Some(Value::Input(s) | Value::Str(s)) => Ok(&**s), _ => Err(()) };
        Ok(match id {
            FS => Config::Fields(self.separator(text()?)?),
            RS => Config::Records(match text()? { [] => None, [c] => Some(*c), _ => return Err(()) }),
            OFMT => Config::Output(Spec::conversion(text()?).ok_or(())?),
            CONVFMT => Config::Convert(Spec::conversion(text()?).ok_or(())?),
            IGNORECASE => { self.icase = true; Config::Plain }
            ARGC | ARGV | ENVIRON => return Err(()),
            _ => Config::Plain,
        })
    }
    fn separator(&mut self, s: &[u8]) -> R<Sep> {
        Ok(match s {
            b" " => Sep::White, b"" => Sep::Chars, [c] => Sep::Byte(*c),
            _ => { let r = self.pattern(s)?; self.re_separator(r)? }
        })
    }
    fn re_separator(&self, r: usize) -> R<Sep> {
        // gawk tests word boundaries against each suffix when splitting.
        check(!self.patterns[r].windows(2).any(|w| matches!(w, [b'\\', b'b' | b'B' | b'<' | b'>' | b'`'])))?;
        Ok(Sep::Re(r))
    }
    fn pattern(&mut self, s: &[u8]) -> R<usize> {
        check(s.len() <= 4096)?;
        let i = self.patterns.len();
        self.patterns.push(unescape(s, true, self.utf8)?);
        Ok(i)
    }
    fn regex_arg(&mut self, e: Expr) -> R<usize> {
        if let Regex(i, _) = e { return Ok(i); }
        let mut s = vec![];
        self.static_string(&e, &mut s)?;
        self.pattern(&s)
    }
    fn captures(&mut self, e: Expr) -> R<usize> {
        let i = self.regex_arg(e)?;
        let s = &self.patterns[i];
        // MinRX and glibc may choose different alternatives for the same span.
        check(!s.contains(&b'(') || !s.contains(&b'|'))?;
        Ok(i)
    }
    // A -v variable used to compile a pattern must stay constant for the whole program.
    fn static_string(&mut self, e: &Expr, out: &mut Vec<u8>) -> R<()> {
        match e {
            Const(Value::Str(s)) => out.extend_from_slice(s),
            Var(i) => {
                let var = &mut self.vars[*i];
                var.frozen = true;
                out.extend_from_slice(var.initial.as_ref().ok_or(())?.raw());
            }
            Join(list) => for e in list { self.static_string(e, out)?; },
            _ => return Err(()),
        }
        Ok(())
    }

    fn line(&self) -> Location { Location { file: self.file, line: 1 + self.newlines.partition_point(|&n| n < self.start) } }
    fn token_start(&self) -> usize {
        let mut i = self.at;
        loop {
            while matches!(self.s.get(i), Some(b' ' | b'\t' | b'\r')) { i += 1; }
            if self.s[i..].starts_with(b"\\\n") { i += 2; continue; }
            if self.s.get(i) == Some(&b'#') { i += rt::memchr(&self.s[i..], b'\n').unwrap_or(self.s.len() - i); }
            return i;
        }
    }
    fn advance(&mut self) -> B {
        let old = self.t;
        let s = self.s;
        let mut i = self.token_start();
        self.start = i;
        if let Some(&c) = s.get(i) {
            i += 1;
            if ident(c) {
                while s.get(i).is_some_and(|&x| ident(x) || x.is_ascii_digit()) { i += 1; }
            } else if c.is_ascii_digit() || c == b'.' && s.get(i).is_some_and(u8::is_ascii_digit) {
                if c == b'0' && matches!(s.get(i), Some(b'x' | b'X')) && s.get(i + 1).is_some_and(u8::is_ascii_hexdigit) {
                    i += 1;
                    while s.get(i).is_some_and(u8::is_ascii_hexdigit) { i += 1; }
                    if matches!(s.get(i), Some(b'.' | b'p' | b'P')) {
                        if s.get(i) == Some(&b'.') {
                            i += 1;
                            while s.get(i).is_some_and(u8::is_ascii_hexdigit) { i += 1; }
                        }
                        if !matches!(s.get(i), Some(b'p' | b'P')) { self.t = b"\0"; self.at = i; return old; }
                        i += 1;
                        if matches!(s.get(i), Some(b'+' | b'-')) { i += 1; }
                        if !s.get(i).is_some_and(u8::is_ascii_digit) { self.t = b"\0"; self.at = i; return old; }
                        while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
                    }
                } else {
                    while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
                    if c != b'.' && s.get(i) == Some(&b'.') {
                        i += 1;
                        while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
                    }
                    if matches!(s.get(i), Some(b'e' | b'E')) {
                        let k = i + 1 + matches!(s.get(i + 1), Some(b'+' | b'-')) as usize;
                        if s.get(k).is_some_and(u8::is_ascii_digit) {
                            i = k + 1;
                            while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
                        }
                    }
                }
            } else if c == b'"' {
                loop {
                    match s.get(i) {
                        Some(b'"') => { i += 1; break; }
                        Some(b'\\') if i + 1 < s.len() => i += 2,
                        Some(b'\n') | None => { self.t = b"\0"; self.at = i; return old; }
                        _ => i += 1,
                    }
                }
            } else if let Some(pair) = s.get(i - 1..=i) {
                if matches!(pair, b"++"|b"--"|b"+="|b"-="|b"*="|b"/="|b"%="|b"^="|b"**"|b"=="|b"!="|b"~="|b"!~"|b"<="|b">="|b">>"|b"||"|b"&&"|b"|&") {
                    i += 1;
                    if pair == b"**" && s.get(i) == Some(&b'=') { i += 1; }
                }
            }
        }
        self.t = &s[self.start..i];
        self.at = i;
        old
    }
    fn take(&mut self, t: &[u8]) -> bool { if self.t == t { self.advance(); true } else { false } }
    fn need(&mut self, t: &[u8]) -> R<()> { check(self.take(t)) }
    fn newline(&mut self) { while self.take(b"\n") {} }
    fn end(&self) -> bool { matches!(self.t, b"" | b";" | b"\n" | b"}") }
    fn enter(&mut self) -> R<()> { self.depth += 1; check(self.depth < 96) }

    fn regexp(&mut self) -> R<Expr> {
        let start = self.start + 1;
        let mut i = start;
        let mut class = false;
        while let Some(&c) = self.s.get(i) {
            match c {
                b'\\' => i += 1,
                b'\n' => return Err(()),
                b'[' if !class => {
                    class = true;
                    if self.s.get(i + 1) == Some(&b'^') { i += 1; }
                    if self.s.get(i + 1) == Some(&b']') { i += 1; }
                }
                b'[' if matches!(self.s.get(i + 1), Some(b':' | b'.' | b'=')) => {
                    let end = [self.s[i + 1], b']'];
                    i += 3 + rt::memmem(&self.s[i + 2..], &end).ok_or(())?;
                }
                b']' => class = false,
                b'/' if !class => {
                    let re = self.pattern(&self.s[start..i])?;
                    self.at = i + 1;
                    self.advance();
                    return Ok(Regex(re, i == start));
                }
                _ => (),
            }
            i += 1;
        }
        Err(())
    }
    fn code(&mut self, code: &mut Code) -> R<()> {
        loop {
            self.newline();
            if self.t.is_empty() { break; }
            if matches!(self.t, b"func" | b"function") {
                self.definition()?;
            } else if matches!(self.t, b"BEGIN" | b"END" | b"BEGINFILE" | b"ENDFILE") {
                self.phase = self.advance();
                let action = self.block()?;
                match self.phase {
                    b"BEGIN" => code.begin.push(action), b"END" => code.end.push(action),
                    b"BEGINFILE" => code.before.push(action), _ => code.after.push(action),
                }
            } else {
                self.phase = b"";
                let line = self.line();
                self.nodes = 0;
                let from = if self.t == b"{" { None } else { Some(self.expr(1, false)?) };
                let to = if self.take(b",") { self.newline(); Some(self.expr(1, false)?) } else { None };
                let action = if self.t == b"{" { self.block()? } else { check(self.end() && self.t != b"}")?; Stmt::Print(None, vec![]) };
                code.rules.push(Rule { line, from, to, active: false, action });
            }
            self.take(b";");
        }
        Ok(())
    }
    fn block(&mut self) -> R<Stmt> {
        self.need(b"{")?;
        let mut stmts = vec![];
        loop {
            while self.take(b";") || self.take(b"\n") {}
            if self.take(b"}") { break; }
            stmts.push(self.statement()?);
        }
        Ok(if stmts.len() == 1 { stmts.pop().unwrap() } else { Stmt::Block(stmts) })
    }
    fn body(&mut self, looped: bool) -> R<Box<Stmt>> {
        self.newline();
        self.loops += looped as usize;
        let s = self.statement()?;
        self.loops -= looped as usize;
        Ok(Box::new(s))
    }
    fn optional(&mut self, end: &[u8]) -> R<Option<Expr>> {
        let e = if self.t != end { Some(self.expr(1, false)?) } else { None };
        self.need(end)?;
        Ok(e)
    }
    fn statement(&mut self) -> R<Stmt> {
        self.enter()?;
        self.nodes = 0;
        let line = self.line();
        let s = match self.t {
            b"{" => self.block()?,
            b"if" | b"while" => {
                let op = self.advance();
                self.need(b"(")?;
                let test = self.expr(1, false)?;
                self.need(b")")?;
                let body = self.body(op == b"while")?;
                if op == b"while" { Stmt::Loop(None, Some(test), None, body, false) }
                else {
                    self.newline();
                    let alt = if self.take(b"else") { Some(self.body(false)?) } else { None };
                    Stmt::If(test, body, alt)
                }
            }
            b"for" => {
                self.advance();
                self.need(b"(")?;
                let starts_name = name(self.t);
                let init = if self.t == b";" { None } else { Some(self.expr(1, false)?) };
                if self.take(b")") {
                    check(starts_name)?;
                    let Some(In(id, k)) = init else { return Err(()) };
                    let Var(key) = *k else { return Err(()) };
                    check(key >= BUILTINS.len())?;
                    self.config(key, None)?;
                    Stmt::Each(key, id, self.body(true)?)
                } else {
                    self.need(b";")?;
                    let cond = self.optional(b";")?;
                    let step = self.optional(b")")?;
                    Stmt::Loop(init, cond, step, self.body(true)?, false)
                }
            }
            b"do" => {
                self.advance();
                let body = self.body(true)?;
                self.newline();
                self.need(b"while")?;
                self.need(b"(")?;
                let test = self.expr(1, false)?;
                self.need(b")")?;
                Stmt::Loop(None, Some(test), None, body, true)
            }
            b";" => { self.advance(); Stmt::Block(vec![]) }
            _ => {
                let s = self.simple()?;
                check(self.t == b"}" || self.take(b";") || self.take(b"\n"))?;
                s
            }
        };
        self.depth -= 1;
        Ok(if !self.track && self.newlines.is_empty() { s } else { Stmt::Line(line, Box::new(s)) })
    }
    fn simple(&mut self) -> R<Stmt> {
        match self.t {
            b"print" | b"printf" => {
                let printf = self.advance() == b"printf";
                let mut args = vec![];
                if !self.end() {
                    let first = self.expression(1, true, true)?;
                    if let Tuple(list) = first { args = list; }
                    else {
                        args.push(first);
                        while self.take(b",") { self.newline(); args.push(self.expr(1, true)?); }
                    }
                }
                let fmt = if printf { Some(format_args(&mut args)?) } else { None };
                Ok(Stmt::Print(fmt, args))
            }
            b"delete" => {
                self.advance();
                let k = self.advance();
                let id = self.id(k, Kind::Array)?;
                self.array_target(id)?;
                let key = if self.take(b"[") { Some(self.subscript()?) } else { None };
                Ok(Stmt::Delete(id, key))
            }
            b"next" | b"nextfile" => {
                let next = self.advance() == b"next";
                self.transfer(if next { Effect::Next } else { Effect::NextFile })?;
                Ok(Stmt::Jump(if next { Flow::Next } else { Flow::NextFile }))
            }
            b"break" | b"continue" if self.loops != 0 => Ok(Stmt::Jump(if self.advance() == b"break" { Flow::Break } else { Flow::Continue })),
            b"exit" | b"return" => {
                let exit = self.advance() == b"exit";
                if exit { self.transfer(Effect::Exit)?; } else { check(self.phase == b"function")?; }
                let e = if self.end() { None } else { Some(self.expr(1, false)?) };
                Ok(if exit { Stmt::Exit(e) } else { Stmt::Return(e) })
            }
            _ => {
                let mut e = self.expr(1, false)?;
                if matches!(e, Call(Func::User(_), _)) { self.standalone(); }
                if let Assign(Op::Set, l, r, _) = &mut e {
                    if let (Var(i), Join(parts)) = (&**l, &mut **r) {
                        if *i >= BUILTINS.len() && matches!(parts[0], Var(j) if *i == j) {
                            return Ok(Stmt::Append(*i, core::mem::take(parts)));
                        }
                    }
                }
                Ok(Stmt::Eval(e))
            }
        }
    }
    fn subscript(&mut self) -> R<Expr> {
        let mut e = self.list(b"]")?;
        Ok(if e.len() == 1 { e.pop().unwrap() } else { Tuple(e) })
    }
    fn list(&mut self, end: &[u8]) -> R<Vec<Expr>> {
        let mut args = vec![];
        loop {
            args.push(self.expr(1, false)?);
            if !self.take(b",") { break; }
            self.newline();
        }
        self.need(end)?;
        Ok(args)
    }
    fn writable(&mut self, lhs: &Expr, value: Option<&Value>) -> R<Config> {
        match lhs {
            Var(id) => self.config(*id, value),
            Elem(id, _) => { self.array_target(*id)?; Ok(Config::Plain) }
            Field(n) if *n <= i32::MAX as usize => Ok(Config::Plain),
            Indirect(_) => Ok(Config::Plain),
            _ => Err(()),
        }
    }
    fn atom(&mut self, print: bool, list: bool) -> R<Expr> {
        if matches!(self.t, b"/" | b"/=") { return self.regexp(); }
        let end = self.at;
        let t = self.advance();
        Ok(match t {
            b"(" => {
                let mut args = self.list(b")")?;
                if args.len() == 1 { args.pop().unwrap() }
                else { check(self.t == b"in" || list && self.end())?; Tuple(args) }
            }
            b"$" => {
                let i = self.expr(15, print)?;
                match i { Const(Value::Num(n)) if value::signed(n) >= 0 => Field(n as usize), _ => Indirect(Box::new(i)) }
            }
            b"+" | b"-" | b"!" => {
                let v = self.expr(12, print)?;
                if t == b"!" { Not(Box::new(v)) }
                else if let Const(Value::Num(n)) = v { Const(Value::Num(if t == b"-" { -n } else { n })) }
                else { Sign(Box::new(v), t == b"-") }
            }
            b"++" | b"--" => {
                check(self.t != b"(")?;
                let l = self.expr(15, print)?;
                self.writable(&l, None)?;
                Step(Box::new(l), if t == b"++" { 1. } else { -1. }, false)
            }
            b"getline" => {
                self.getline = true;
                let target = if name(self.t) && self.t != b"in" {
                    let n = self.advance();
                    let id = self.id(n, Kind::Scalar)?;
                    check(id >= BUILTINS.len())?;
                    self.config(id, None)?;
                    Some(id)
                } else { None };
                check(!matches!(self.t, b"<" | b"(" | b"[" | b"$"))?;
                Getline(target)
            }
            b"length" if self.t != b"(" => Call(Func::Length, vec![]),
            [b'"', ..] => Const(Value::string(unescape(&t[1..t.len() - 1], false, self.utf8)?)),
            [b'0', b'x' | b'X', ..] if t.contains(&b'p') || t.contains(&b'P') => Const(Value::Num(value::hex_float(t))),
            [b'0'..=b'9', ..] | [b'.', b'0'..=b'9', ..] => Const(Value::Num(value::nondecimal(t))),
            _ if name(t) => {
                check(t != b"_" || self.t.first() != Some(&b'"') || end != self.start)?;
                if self.t == b"(" && (end == self.start || !variable(t)) { self.advance(); self.call(t)? }
                else if self.take(b"[") {
                    let id = self.id(t, Kind::Array)?;
                    Elem(id, Box::new(self.subscript()?))
                } else { Var(self.id(t, Kind::Scalar)?) }
            }
            _ => return Err(()),
        })
    }

    fn call(&mut self, t: B) -> R<Expr> {
        let user = if variable(t) { Some(self.function_id(t)?) } else { None };
        let mut args = vec![];
        if !self.take(b")") {
            loop {
                let array = matches!((t, args.len()), (b"split", 1) | (b"match", 2));
                // Only a bare name can supply an array. Parentheses force scalar evaluation.
                let bare = (user.is_some() || matches!(t, b"length" | b"isarray" | b"typeof")) && variable(self.t)
                    && matches!(self.s.get(self.token_start()), Some(b',' | b')'));
                let arg = if array || bare {
                    let n = self.advance();
                    let id = self.id(n, if array { Kind::Array } else { Kind::Free })?;
                    if array { self.array_target(id)?; }
                    if user.is_some() { Arg(id, None) } else { Var(id) }
                } else {
                    match self.expr(1, false)? {
                        Elem(i, k) if user.is_some() => Arg(i, Some(k)),
                        Regex(..) if user.is_some() => return Err(()), // gawk warns at parse time
                        e => e,
                    }
                };
                args.push(arg);
                if !self.take(b",") { break; }
                self.newline();
            }
            self.need(b")")?;
        }
        if let Some(i) = user { return Ok(self.functions.call(i, args)); }
        let f = match (t, args.len()) {
            (b"int", 1) => Func::Int, (b"sqrt", 1) => Func::Sqrt, (b"log", 1) => Func::Log,
            (b"strtonum", 1) => Func::Strtonum, (b"length", 0..=1) => Func::Length, (b"index", 2) => Func::Index,
            (b"substr", 2..=3) => Func::Substr, (b"tolower", 1) => Func::Lower, (b"toupper", 1) => Func::Upper,
            (b"typeof", 1) => Func::Type, (b"isarray", 1) => Func::IsArray,
            (b"strftime", 1..=2) => Func::Strftime, (b"systime", 0) => Func::Systime,
            (b"fflush", 0) => Func::Flush,
            (b"sprintf", _) => Func::Sprintf(format_args(&mut args)?),
            (b"split", 2..=3) => {
                let sep = if args.len() == 2 { None } else {
                    match args.pop().unwrap() {
                        Regex(_, true) => Some(Sep::Chars), Regex(i, false) => Some(self.re_separator(i)?),
                        Const(Value::Str(s)) => Some(self.separator(&s)?), Var(FS) => None,
                        _ => return Err(()),
                    }
                };
                let Some(Var(id)) = args.pop() else { return Err(()) };
                Func::Split(id, sep)
            }
            (b"match", 2..=3) => {
                let dest = if args.len() == 3 { let Some(Var(id)) = args.pop() else { return Err(()) }; Some(id) } else { None };
                let e = args.pop().unwrap();
                Func::Match(if dest.is_some() { self.captures(e)? } else { self.regex_arg(e)? }, dest)
            }
            (b"gensub", 3..=4) => Func::Gensub(self.captures(args.remove(0))?),
            (b"sub" | b"gsub", 2..=3) => {
                if args.len() == 3 { self.writable(&args[2], None)?; }
                Func::Sub(self.regex_arg(args.remove(0))?, t == b"gsub")
            }
            _ => return Err(()),
        };
        Ok(Call(f, args))
    }

    fn expr(&mut self, min: u8, print: bool) -> R<Expr> {
        self.expression(min, print, false)
    }
    fn expression(&mut self, min: u8, print: bool, list: bool) -> R<Expr> {
        self.enter()?;
        let grouped = self.t == b"(";
        let mut left = self.atom(print, list)?;
        let mut compared = false;
        loop {
            self.nodes += 1;
            check(self.nodes < 512)?;
            let t = self.t;
            use Op::*;
            let (prec, op) = match t {
                b"=" => (1, Set), b"+=" => (1, Add), b"-=" => (1, Sub), b"*=" => (1, Mul), b"/=" => (1, Div),
                b"%=" => (1, Mod), b"^=" | b"**=" => (1, Pow),
                b"?" => (2, Set), b"||" => (3, Or), b"&&" => (4, And), b"in" => (5, Set),
                b"~" | b"!~" => (6, Set),
                b"<" => (7, Lt), b"<=" => (7, Le), b"==" => (7, Eq), b"!=" => (7, Ne), b">=" => (7, Ge),
                b">" if !print => (7, Gt),
                b"+" => (9, Add), b"-" => (9, Sub), b"*" => (10, Mul), b"/" => (10, Div), b"%" => (10, Mod),
                b"^" | b"**" => (13, Pow), b"++" | b"--" => (14, Set),
                _ if t != b"else" && (matches!(t, b"(" | b"$" | b"!" | [b'"' | b'0'..=b'9', ..] | [b'.', b'0'..=b'9', ..]) || name(t)) => (8, Concat),
                _ => break,
            };
            if prec < min { break; }
            check(!grouped || !matches!(prec, 1 | 14))?;
            if prec != 8 { self.advance(); }
            if matches!(t, b"&&" | b"||" | b"?") { self.newline(); }
            left = match prec {
                14 => {
                    self.writable(&left, None)?;
                    Step(Box::new(left), if t == b"++" { 1. } else { -1. }, true)
                }
                5 => {
                    let key = self.advance();
                    In(self.id(key, Kind::Array)?, Box::new(left))
                }
                2 => {
                    let yes = self.expr(1, print)?;
                    self.need(b":")?;
                    self.newline();
                    let no = self.expr(1, print)?;
                    Choose(Box::new(left), Box::new(yes), Box::new(no))
                }
                _ => {
                    let right = self.expr(if prec == 1 || prec == 13 { prec } else { prec + 1 }, print)?;
                    if op == Pow { check(matches!(right, Const(Value::Num(x)) if x == 0.5 || x == value::trunc(x) && x.abs() < 65536.))?; }
                    if prec == 1 {
                        let config = self.writable(&left, match &right { Const(v) if op == Set => Some(v), _ => None })?;
                        Assign(op, Box::new(left), Box::new(right), config)
                    } else if prec == 6 { Test(Box::new(left), self.regex_arg(right)?, t == b"!~") }
                    else if op == Concat {
                        let mut parts = if let Join(parts) = left { parts } else { vec![left] };
                        parts.push(right);
                        Join(parts)
                    }
                    else {
                        if prec == 7 { check(!compared)?; compared = true; }
                        Binary(op, Box::new(left), Box::new(right))
                    }
                }
            };
        }
        self.functions.measure(self.nodes + 2 * self.depth);
        self.depth -= 1;
        Ok(left)
    }
}

fn format_args(args: &mut Vec<Expr>) -> R<Format> {
    let Some(Const(Value::Str(s))) = args.first() else { return Err(()) };
    let f = Format::parse(s, args.len() - 1).ok_or(())?;
    args.remove(0);
    Ok(f)
}

fn unescape(s: &[u8], re: bool, utf8: bool) -> R<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    let mut class = false;
    while i < s.len() {
        let c = s[i]; i += 1;
        if c != b'\\' {
            if re {
                if c == b'[' { class = true; } else if c == b']' { class = false; }
                if !class && matches!(c, b'*' | b'+' | b'?' | b'}') && s.get(i) == Some(&b'?') { return Err(()); }
                if !class && c == b'{' && s.get(i) == Some(&b',') { return Err(()); }
            }
            out.push(c);
            continue;
        }
        let c = *s.get(i).ok_or(())?; i += 1;
        let decoded = match c {
            b'n' => b'\n', b't' => b'\t', b'r' => b'\r', b'a' => 7, b'b' => 8, b'f' => 12, b'v' => 11,
            b'\n' => continue,
            b'u' | b'x' | b'0'..=b'7' => {
                let hex = matches!(c, b'x' | b'u');
                if !hex { i -= 1; }
                let start = i;
                let radix = if hex { 16 } else { 8 };
                let mut n = 0;
                for _ in 0..match c { b'u' => 8, b'x' => 2, _ => 3 } {
                    let Some(d) = s.get(i).and_then(|&x| (x as char).to_digit(radix)) else { break; };
                    n = n * radix + d;
                    i += 1;
                }
                check(i > start)?;
                if c == b'u' {
                    check(char::from_u32(n).is_some() && (utf8 || n < 128))?;
                    locale::push_utf8(&mut out, n);
                    continue;
                }
                n as u8
            }
            b'"' | b'\\' if !re => c,
            b'/' if re => c,
            b'y' if re && !class => { out.push(b'\\'); b'b' }
            _ if re && !class && b"\\^$.*+?[]{}()|-sSwWB<>\x60'".contains(&c) => { out.push(b'\\'); c }
            b'\\' if re => b'\\',
            _ => return Err(()),
        };
        out.push(decoded);
    }
    Ok(out)
}
