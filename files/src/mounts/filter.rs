// The expression language used by --filter. Holders may refer to hidden columns.
use super::*;
use bare::regex::{self, Regex};
use core::cmp::Ordering;

#[derive(Default)]
pub(super) struct Filter {
    expr: Option<Node>,
    fields: Vec<Col>,
    unknown: Vec<Arg>,
}

impl Filter {
    pub fn parse(args: Args, s: Arg, columns: &'static [Col]) -> Self {
        if s.is_empty() { return Self::default(); }
        let mut p = Parser { args, src: s, rest: s, token: Token::Eof, columns, filter: Self::default(), count: 0 };
        p.next();
        let expr = p.expr(0);
        if p.token != Token::Eof { p.syntax(true); }
        p.filter.expr = Some(expr);
        p.filter
    }

    pub fn check(&self) {
        if self.unknown.is_empty() { return; }
        for name in &self.unknown { say(&[b"unknown column: ", name]); }
        die(1, &[b"failed to initialize filter"])
    }

    pub fn wants(&self, c: Col) -> bool { self.fields.contains(&c) }

    pub fn accepts(&mut self, bytes: bool, fill: &mut dyn FnMut(Col, &mut Vec<u8>)) -> bool {
        self.expr.as_mut().is_none_or(|e| e.eval(bytes, fill).yes())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Token {
    Eof, Open, Close, Name(Arg), Str(Arg), Num(u64), Float(f64), Bool(bool),
    Not, And, Or, Eq, Ne, Le, Lt, Ge, Gt, Match, NotMatch,
}
use Token::*;

struct Parser<'a> {
    args: Args<'a>, src: Arg, rest: Arg, token: Token,
    columns: &'static [Col], filter: Filter, count: usize,
}

impl Parser<'_> {
    fn error(&self, why: &[u8]) -> ! { die(1, &[b"failed to parse \"", self.src, b"\": ", why]) }

    fn syntax(&self, trailing: bool) -> ! {
        let expected: Arg = if trailing { b", expecting end of file" } else { b"" };
        let token: Arg = match self.token {
            Eof => b"end of file", Open => b"'('", Close => b"')'", Name(_) => b"HOLDER", Str(_) => b"STRING",
            Num(_) => b"NUMBER", Float(_) => b"FLOAT", Bool(true) => b"TRUE", Bool(false) => b"FALSE",
            Not => b"NEG", And => b"AND", Or => b"OR", Eq => b"EQ", Ne => b"NE", Le => b"LE",
            Lt => b"LT", Ge => b"GE", Gt => b"GT", Match => b"REG", NotMatch => b"NREG",
        };
        self.error(&[b"syntax error, unexpected ", token, expected].concat())
    }

    fn next(&mut self) {
        self.count += 1;
        if self.count > 256 { cli::original(self.args); }
        let s = self.rest.trim_ascii_start();
        let Some(&c) = s.first() else { self.token = Eof; return; };
        let mut n;
        self.token = if c.is_ascii_alphabetic() {
            n = s.iter().take_while(|b| b.is_ascii_alphanumeric() || b"_.%:/-".contains(b)).count();
            match &s[..n] {
                b"or" | b"OR" => Or, b"and" | b"AND" => And, b"not" | b"NOT" => Not,
                b"eq" | b"EQ" => Eq, b"ne" | b"NE" => Ne, b"le" | b"LE" => Le, b"lt" | b"LT" => Lt,
                b"ge" | b"GE" => Ge, b"gt" | b"GT" => Gt, b"true" | b"TRUE" => Bool(true),
                b"false" | b"FALSE" => Bool(false), v => Name(v),
            }
        } else if c.is_ascii_digit() {
            n = s.iter().take_while(|b| b.is_ascii_digit()).count();
            if s.get(n) == Some(&b'.') && s.get(n+1).is_some_and(u8::is_ascii_digit) {
                n += 1 + s[n+1..].iter().take_while(|b| b.is_ascii_digit()).count();
                Float(ascii(&s[..n]).unwrap_or(0.0))
            } else {
                let v = ascii::<u64>(&s[..n]).unwrap_or(u64::MAX);
                if let Some(power) = s.get(n).and_then(|&c| rt::memchr(b"KMGTPEZY", c)) {
                    n += 1;
                    if s[n..].starts_with(b"iB") { n += 2; }
                    let scaled = (v as u128) << (10 * (power+1));
                    if scaled > u64::MAX as u128 || power >= 6 && v != 0 {
                        self.error(&[b"\"", &s[..n], b"\" token error: Numerical result out of range"].concat());
                    }
                    Num(scaled as u64)
                } else { Num(v) }
            }
        } else if c == b'"' || c == b'\'' {
            let Some(i) = rt::memchr(&s[1..], c) else { cli::original(self.args) };
            if s[1..i+1].contains(&b'\n') { cli::original(self.args); }
            n = i+2;
            Str(s[1..i+1].trim_ascii())
        } else {
            n = 2;
            match s.get(..2) {
                Some(b"&&") => And, Some(b"||") => Or, Some(b"==") => Eq, Some(b"!=") => Ne,
                Some(b"<=") => Le, Some(b">=") => Ge, Some(b"=~") => Match, Some(b"!~") => NotMatch,
                _ => {
                    n = 1;
                    match c { b'(' => Open, b')' => Close, b'!' => Not, b'>' => Gt, b'<' => Lt, _ => cli::original(self.args) }
                }
            }
        };
        self.rest = &s[n..];
    }

    fn expr(&mut self, min: u8) -> Node {
        let token = self.token;
        let mut left = match token {
            Not => { self.next(); Node::Not(Box::new(self.expr(3))) }
            Open => {
                self.next();
                let x = self.expr(0);
                if self.token != Close { self.syntax(false); }
                self.next();
                x
            }
            Name(key) => {
                let col = Col::lookup(self.columns, key).unwrap_or_else(|| {
                    self.filter.unknown.push(key); Target
                });
                self.filter.fields.push(col);
                self.next();
                Node::Field(col)
            }
            Str(_) | Num(_) | Bool(_) | Float(_) => { self.next(); Node::Value(token) }
            _ => self.syntax(false),
        };
        loop {
            let op = self.token;
            let prec = match op {
                And | Or => 1, Eq | Ne | Le | Lt | Ge | Gt | Match | NotMatch => 2, _ => break,
            };
            if prec < min { break; }
            self.next();
            let right = self.expr(prec + 1);
            left = if matches!(op, Match | NotMatch) {
                let Node::Value(Str(pat)) = right else { self.error(b"(null)") };
                let coll = if locale::cur(1).iso { locale::Coll::Iso } else { locale::Coll::Code };
                let mode = regex::Mode { utf8: locale::cur(0).utf8, coll, icase: false };
                let re = Regex::any(&[pat], mode, regex::Syn::Posix, regex::Whole::No)
                    .unwrap_or_else(|errors| {
                        if pat.ends_with(b"[") && errors[0].1.starts_with("Unmatched [") { self.error(b"Invalid regular expression"); }
                        self.error(errors[0].1.as_bytes())
                    });
                Node::Regex(Box::new(left), Box::new(re), op == NotMatch)
            } else { Node::Pair(Box::new(left), op, Box::new(right)) };
        }
        left
    }
}

enum Node {
    Field(Col), Value(Token), Not(Box<Node>), Pair(Box<Node>, Token, Box<Node>), Regex(Box<Node>, Box<Regex>, bool),
}

#[derive(PartialEq, Clone, Copy)]
enum Kind { Text, Int, Float, Bool }
enum Val { S(Option<Vec<u8>>), N(Option<u64>), F(f64), B(bool) }

impl Node {
    fn eval(&mut self, bytes: bool, fill: &mut dyn FnMut(Col, &mut Vec<u8>)) -> Val {
        match self {
            Self::Field(c) => {
                let mut s = vec![];
                fill(if *c == Size { RawSize } else { *c }, &mut s);
                let trimmed = s.trim_ascii();
                match c {
                    Mandatory => Val::B(trimmed == b"1"),
                    Size | Pid | Inode | Start | End | Blocker | Id | UniqId | Parent | Freq | PassNo | Tid => Val::N(ascii(trimmed)),
                    Space | Avail | Used if bytes => Val::N(ascii(trimmed)),
                    _ if s.is_empty() => Val::S(None),
                    _ => Val::S(Some(if trimmed.len() == s.len() { s } else { trimmed.to_vec() })),
                }
            }
            Self::Value(v) => match v {
                Num(x) => Val::N(Some(*x)), Float(x) => Val::F(*x), Str(s) => Val::S(Some(s.to_vec())), Bool(b) => Val::B(*b),
                _ => unreachable!(),
            },
            Self::Not(x) => Val::B(!x.eval(bytes, fill).yes()),
            Self::Regex(lhs, re, invert) => {
                let text = lhs.eval(bytes, fill).text().unwrap_or_default();
                Val::B(re.find(&text, 0).is_some() != *invert)
            }
            Self::Pair(left, op, right) => {
                let a = left.eval(bytes, fill);
                if *op == And { return Val::B(a.yes() && right.eval(bytes, fill).yes()); }
                if *op == Or { return Val::B(a.yes() || right.eval(bytes, fill).yes()); }
                let b = right.eval(bytes, fill);
                let mut kind = if matches!(**left, Node::Field(_)) && !matches!(**right, Node::Field(_)) { b.kind() } else { a.kind() };
                if kind == Kind::Int && (a.kind() == Kind::Float || b.kind() == Kind::Float) { kind = Kind::Float; }
                let order = match kind {
                    Kind::Text => a.text().cmp(&b.text()),
                    Kind::Int => {
                        let (Some(x), Some(y)) = (a.int(), b.int()) else { return Val::B(false) };
                        x.cmp(&y)
                    }
                    Kind::Bool => {
                        let (Some(x), Some(y)) = (a.boolean(), b.boolean()) else { return Val::B(false) };
                        x.cmp(&y)
                    }
                    Kind::Float => {
                        let (Some(x), Some(y)) = (a.float(), b.float()) else { return Val::B(false) };
                        x.partial_cmp(&y).unwrap_or(Ordering::Equal)
                    }
                };
                Val::B(match op {
                    Eq => order.is_eq(), Ne => order.is_ne(), Gt => order.is_gt(), Ge => order.is_ge(),
                    Lt => order.is_lt(), Le => order.is_le(), _ => unreachable!(),
                })
            }
        }
    }
}

impl Val {
    fn kind(&self) -> Kind {
        match self { Self::N(_) => Kind::Int, Self::F(_) => Kind::Float, Self::S(_) => Kind::Text, Self::B(_) => Kind::Bool }
    }
    fn yes(&self) -> bool {
        match self { Self::S(s) => s.as_ref().is_some_and(|v| !v.is_empty()), _ => self.boolean().unwrap_or(false) }
    }
    fn boolean(&self) -> Option<bool> {
        match self {
            Self::N(n) => Some(n.unwrap_or(0) != 0), Self::F(x) => Some(*x != 0.0), Self::B(b) => Some(*b),
            Self::S(s) => s.as_ref().map(|s| s == b"1" || s.eq_ignore_ascii_case(b"true") ||
                matches!(s.first(), Some(b'y' | b'Y')) || matches!(s.first(), Some(b'1' | b'+')) &&
                [b"LC_ALL".as_slice(), b"LC_MESSAGES", b"LANG"].iter()
                    .find_map(|name| rt::getenv(name).filter(|v| !v.is_empty())).is_some_and(|v| v.starts_with(b"en_"))),
        }
    }
    fn invalid() -> ! { die(1, &[b"failed to apply filter: Invalid argument"]) }
    fn int(&self) -> Option<u64> {
        match self {
            Self::N(n) => *n, Self::F(x) => Some(*x as u64), Self::B(b) => Some(*b as u64),
            Self::S(s) => s.as_ref().map(|s| ascii(s).unwrap_or_else(|| Self::invalid())),
        }
    }
    fn float(&self) -> Option<f64> {
        match self {
            Self::F(f) => Some(*f),
            Self::S(v) => v.as_ref().map(|s| ascii(s).unwrap_or_else(|| Self::invalid())),
            _ => Some(self.int().unwrap_or_default() as f64),
        }
    }
    fn text(self) -> Option<Vec<u8>> {
        match self {
            Self::S(s) => s, Self::B(b) => Some(b.to_string().into_bytes()),
            Self::N(n) => Some(n.unwrap_or(0).to_string().into_bytes()), Self::F(x) => Some(x.to_string().into_bytes()),
        }
    }
}
