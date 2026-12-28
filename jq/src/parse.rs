use super::*;

pub enum Expr {
    Dot,
    Const(V),
    Var(usize),
    Index(Box<Expr>,Box<Expr>,bool),
    Each(Box<Expr>,bool),
    Neg(Box<Expr>),
    Binary(Op,Box<Expr>,Box<Expr>),
    Array(Box<Expr>),
    Object(Vec<(Expr,Expr)>),
    Call(Func,Vec<Expr>),
    Regex(Box<regex::Pattern>),
    Format(format::Format),
    If(Box<Expr>,Box<Expr>,Box<Expr>),
    Try(Box<Expr>,Option<Box<Expr>>),
    Bind(Box<Expr>,Pattern,Box<Expr>),
    Reduce(Box<Expr>,Pattern,Box<Expr>,Box<Expr>,Option<Box<Expr>>),
    Assign(Op,Box<Expr>,Box<Expr>),
}

pub enum Pattern {
    Slot(usize),
    Many(Vec<(V,Pattern)>),
}

#[derive(Clone,Copy,PartialEq)]
pub enum Op {
    Pipe, Comma, Alt, Or, And, Eq, Ne, Ge, Le, Gt, Lt, Add, Sub, Mul, Div, Mod, Set,
}

use Expr::*;

impl Expr {
    fn binary(self,op:Op,rhs:Expr) -> Self { Binary(op,Box::new(self),Box::new(rhs)) }
    fn index(self,key:Expr,optional:bool) -> Self { Index(Box::new(self),Box::new(key),optional) }
    fn string(s:&str) -> Self { Const(V::s(s)) }
    // At most one result. A loop can take the next step without saving a continuation.
    pub fn single(&self) -> bool {
        match self {
            Const(_) | Dot | Var(_) | Array(_) | Format(_) => true,
            Index(base,key,_) => base.single() && key.single(),
            Object(fields) => fields.iter().all(|(k,v)| k.single() && v.single()),
            Binary(op,a,b) => *op != Op::Comma && a.single() && b.single(),
            Neg(a) => a.single(),
            If(c,a,b) => c.single() && a.single() && b.single(),
            Try(a,b) => a.single() && b.as_ref().is_none_or(|e| e.single()),
            Bind(a,_,b) => a.single() && b.single(),
            Call(Func::Any | Func::All | Func::Add | Func::IndexBy | Func::InStream | Func::First | Func::Last |
                Func::IsEmpty | Func::Map | Func::MapValues | Func::WithEntries,_) => true,
            Call(f,args) => !matches!(f,Func::Inputs | Func::Range | Func::Recurse | Func::Paths | Func::Path |
                Func::Combinations | Func::Repeat | Func::While | Func::Until | Func::ToStream | Func::FromStream |
                Func::TruncateStream | Func::Limit | Func::Skip | Func::JoinBy) && args.iter().all(Expr::single),
            Regex(re) => re.single(),
            _ => false,
        }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    globals: &'a value::Object,
    bindings: Vec<(&'a [u8],usize)>,
    slots: usize,
    depth: usize,
    terms: usize,
}

pub fn compile<'a>(s: &'a [u8], globals: &'a value::Object) -> Option<(Expr,usize)> {
    let mut p = Parser { s, globals, bindings:vec![], slots:globals.items.len()+1, depth:0, terms:0 };
    let expr = p.expr(0,false)?;
    p.space();
    p.s.is_empty().then_some((expr,p.slots))
}

fn ident(b:u8) -> bool { b == b'_' || b.is_ascii_alphabetic() }
fn word(b:u8) -> bool { ident(b) || b.is_ascii_digit() }

impl<'a> Parser<'a> {
    fn space(&mut self) {
        loop {
            self.s = self.s.trim_ascii_start();
            if !self.s.starts_with(b"#") { return; }
            loop {
                let n = rt::memchr(self.s,b'\n').unwrap_or(self.s.len());
                let cont = n > 0 && self.s[n-1] == b'\\' && n < self.s.len();
                self.s = &self.s[(n+1).min(self.s.len())..];
                if !cont { break; }
            }
        }
    }
    fn take(&mut self,token:&[u8]) -> bool {
        self.space();
        if token == b"?" && self.s.starts_with(b"?//") { return false; }
        if let Some(rest) = self.s.strip_prefix(token) {
            if token[0].is_ascii_alphabetic() && rest.first().is_some_and(|&c| word(c)) { return false; }
            self.s = rest; true
        } else { false }
    }
    fn need(&mut self,token:&[u8]) -> Option<()> { self.take(token).then_some(()) }
    fn name(&mut self) -> Option<&'a [u8]> {
        if !ident(*self.s.first()?) { return None; }
        let n = self.s.iter().take_while(|&&c| word(c)).count();
        let (s,rest) = self.s.split_at(n);
        self.s = rest; Some(s)
    }
    fn var(&self, name:&[u8]) -> Option<Expr> {
        if let Some((_,slot)) = self.bindings.iter().rev().find(|(k,_)| *k == name) { return Some(Var(*slot)); }
        if name == b"ARGS" { return Some(Var(self.globals.items.len())); }
        if let Some(slot) = self.globals.find(core::str::from_utf8(name).ok()?) { return Some(Var(slot)); }
        (name == b"ENV").then(|| Call(Func::Env,vec![]))
    }
    fn bind(&mut self,name:&'a [u8]) -> Pattern {
        self.bindings.push((name,self.slots)); self.slots += 1;
        Pattern::Slot(self.slots-1)
    }
    fn pattern(&mut self,depth:usize) -> Option<Pattern> {
        if depth > 64 { return None; }
        if self.take(b"$") { let name = self.name()?; return Some(self.bind(name)); }
        let object = self.take(b"{");
        if !object { self.need(b"[")?; }
        let mut parts = vec![];
        loop {
            if !object { parts.push((V::n(parts.len()),self.pattern(depth+1)?)); }
            else if self.take(b"$") {
                let name = self.name()?;
                parts.push((V::Str(text(name)),self.bind(name)));
            } else {
                let key = if self.take(b"\"") {
                    let Const(key) = self.string(format::Format::Text)? else { return None; }; key
                } else { V::Str(text(self.name()?)) };
                self.need(b":")?;
                parts.push((key,self.pattern(depth+1)?));
            }
            if !self.take(b",") { break; }
        }
        self.need(if object { b"}" } else { b"]" })?;
        if !object { parts.reverse(); }
        Some(Pattern::Many(parts))
    }
    fn expr(&mut self,min:u8,field:bool) -> Option<Expr> {
        self.depth += 1;
        if self.depth > 128 { return None; }
        let mut a = self.term()?;
        let mut nonassoc = 0;
        loop {
            self.space();
            if !field && min <= 3 && self.take(b"as") {
                let saved = self.bindings.len();
                let pat = self.pattern(0)?;
                self.need(b"|")?;
                let rhs = self.expr(0,field)?;
                self.bindings.truncate(saved);
                a = Bind(Box::new(a),pat,Box::new(rhs));
                break;
            }
            let (op,p,assign,n) = match self.s {
                [b'/',b'/',b'=',..] => (Op::Alt,5,true,3),
                [b'/',b'/',..] => (Op::Alt,4,false,2),
                [b'|',b'=',..] => (Op::Pipe,5,true,2),
                [b'+',b'=',..] => (Op::Add,5,true,2), [b'-',b'=',..] => (Op::Sub,5,true,2),
                [b'*',b'=',..] => (Op::Mul,5,true,2), [b'/',b'=',..] => (Op::Div,5,true,2),
                [b'%',b'=',..] => (Op::Mod,5,true,2),
                [b'=',b'=',..] => (Op::Eq,8,false,2), [b'!',b'=',..] => (Op::Ne,8,false,2),
                [b'>',b'=',..] => (Op::Ge,8,false,2), [b'<',b'=',..] => (Op::Le,8,false,2),
                [b'>',..] => (Op::Gt,8,false,1), [b'<',..] => (Op::Lt,8,false,1),
                [b'=',..] => (Op::Set,5,true,1),
                [b'|',..] => (Op::Pipe,1,false,1), [b',',..] if !field => (Op::Comma,2,false,1),
                [b'o',b'r',..] if self.s.get(2).is_none_or(|&b| !word(b)) => (Op::Or,6,false,2),
                [b'a',b'n',b'd',..] if self.s.get(3).is_none_or(|&b| !word(b)) => (Op::And,7,false,3),
                [b'+',..] => (Op::Add,9,false,1), [b'-',..] => (Op::Sub,9,false,1),
                [b'*',..] => (Op::Mul,10,false,1), [b'/',..] => (Op::Div,10,false,1), [b'%',..] => (Op::Mod,10,false,1),
                _ => break,
            };
            if p < min { break; }
            if nonassoc == p { return None; }
            nonassoc = if p == 5 || p == 8 { p } else { 0 };
            self.s = &self.s[n..];
            let b = self.expr(p + u8::from(p != 1 && p != 4),field)?;
            a = if assign {
                if !a.is_path() { return None; }
                Assign(op,Box::new(a),Box::new(b))
            } else { a.binary(op,b) };
        }
        self.depth -= 1;
        Some(a)
    }
    fn term(&mut self) -> Option<Expr> {
        self.terms += 1;
        if self.terms > 768 { return None; }
        self.space();
        let mut a = match self.s {
            [b'.',b'.',..] => { self.s = &self.s[2..]; Call(Func::Recurse,vec![]) }
            [b'.',d,..] if d.is_ascii_digit() => self.number()?,
            [b'0'..=b'9',..] => self.number()?,
            [b'.',..] => { self.s = &self.s[1..]; self.field(Dot,true)? }
            [b'$',..] => { self.s = &self.s[1..]; let name = self.name()?; self.var(name)? }
            [b'-',..] => { self.s = &self.s[1..]; Neg(Box::new(self.expr(11,false)?)) }
            [b'(',..] => { self.s = &self.s[1..]; let v = self.expr(0,false)?; self.need(b")")?; v }
            [b'[',..] => {
                self.s = &self.s[1..];
                if self.take(b"]") { Const(V::array(vec![])) }
                else { let v = self.expr(0,false)?; self.need(b"]")?; Array(Box::new(v)) }
            }
            [b'{',..] => { self.s = &self.s[1..]; self.object()? }
            [b'"',..] => { self.s = &self.s[1..]; self.string(format::Format::Text)? }
            [b'@',..] => {
                self.s = &self.s[1..]; let fmt = format::Format::parse(self.name()?)?;
                if self.take(b"\"") { self.string(fmt)? } else { Format(fmt) }
            }
            _ => match self.name()? {
                b"true" => Const(V::Bool(true)), b"false" => Const(V::Bool(false)), b"null" => Const(V::Null),
                b"if" => self.conditional()?,
                b"try" => {
                    let body = self.expr(11,false)?;
                    let catch = if self.take(b"catch") { Some(Box::new(self.expr(11,false)?)) } else { None };
                    Try(Box::new(body),catch)
                }
                name @ (b"reduce" | b"foreach") => self.reduce(name == b"foreach")?,
                name => self.call(name)?,
            }
        };
        loop {
            if self.take(b"[") { a = self.bracket(a,true)?; }
            else if self.take(b".") { a = self.field(a,false)?; }
            else if self.take(b"?") { a = Try(Box::new(a),None); }
            else { break; }
            self.terms += 1;
            if self.terms > 768 { return None; }
        }
        Some(a)
    }
    fn field(&mut self,a:Expr,dot:bool) -> Option<Expr> {
        let key = if let Some(name) = self.name() { Const(V::Str(text(name))) }
            else if self.take(b"\"") { self.string(format::Format::Text)? }
            else if dot { return Some(a); }
            else if self.take(b"[") { return self.bracket(a,false); }
            else { return None; };
        Some(a.index(key,self.take(b"?")))
    }
    fn bracket(&mut self,a:Expr,slice:bool) -> Option<Expr> {
        if self.take(b"]") { return Some(Each(Box::new(a),self.take(b"?"))); }
        let missing = self.s.starts_with(b":");
        let mut key = if missing { Const(V::Null) } else { self.expr(0,false)? };
        if slice && self.take(b":") {
            self.space();
            let end = if self.s.starts_with(b"]") && !missing { Const(V::Null) } else { self.expr(0,false)? };
            key = Object(vec![(Expr::string("start"),key),(Expr::string("end"),end)]);
        }
        self.need(b"]")?;
        Some(a.index(key,self.take(b"?")))
    }
    fn number(&mut self) -> Option<Expr> {
        let start = self.s;
        let digits = |s:&mut &'a [u8]| { *s = &s[s.iter().take_while(|b| b.is_ascii_digit()).count()..]; };
        digits(&mut self.s);
        if self.s.starts_with(b".") { self.s = &self.s[1..]; digits(&mut self.s); }
        if matches!(self.s.first(), Some(b'e' | b'E')) {
            self.s = &self.s[1..];
            if matches!(self.s.first(), Some(b'-' | b'+')) { self.s = &self.s[1..]; }
            digits(&mut self.s);
        }
        Some(Const(value::number(&start[..start.len()-self.s.len()])?))
    }
    fn string(&mut self,fmt:format::Format) -> Option<Expr> {
        let mut parts = None;
        loop {
            let mut n = 0;
            while *self.s.get(n)? != b'"' {
                if self.s[n] == b'\\' {
                    if self.s.get(n+1) == Some(&b'(') { break; }
                    n += 1;
                }
                n += 1;
            }
            let fragment = Const(V::Str(json::decode(&self.s[..n]).ok()?));
            let s = match parts { Some(prev) if n != 0 => Expr::binary(prev,Op::Add,fragment), Some(prev) => prev, None => fragment };
            if self.s[n] == b'"' { self.s = &self.s[n+1..]; return Some(s); }
            self.s = &self.s[n+2..];
            let sub = self.expr(0,false)?;
            self.need(b")")?;
            parts = Some(s.binary(Op::Add,sub.binary(Op::Pipe,Format(fmt))));
        }
    }
    fn object(&mut self) -> Option<Expr> {
        let mut fields = vec![];
        while !self.take(b"}") {
            let mut var = None;
            let parens = self.take(b"(");
            let mut key = if parens {
                let e = self.expr(0,false)?; self.need(b")")?; e
            } else if self.take(b"\"") { self.string(format::Format::Text)? }
            else if self.take(b"$") { let name = self.name()?; var = Some(name); self.var(name)? }
            else { Const(V::Str(text(self.name()?))) };
            if matches!(&key, Const(v) if v.string().is_none()) { return None; }
            let val = if self.take(b":") { self.expr(0,true)? }
            else if let Some(name) = var { core::mem::replace(&mut key,Const(V::Str(text(name)))) }
            else if let Const(V::Str(k)) = &key {
                if parens { return None; }
                Dot.index(Const(V::Str(k.clone())),false)
            } else { return None; };
            fields.push((key,val));
            if fields.len() > 128 { return None; }
            if !self.take(b",") { self.need(b"}")?; break; }
        }
        Some(Object(fields))
    }
    fn conditional(&mut self) -> Option<Expr> {
        let cond = self.expr(0,false)?;
        self.need(b"then")?;
        let yes = self.expr(0,false)?;
        let no = if self.take(b"elif") { self.conditional()? }
            else { let e = if self.take(b"else") { self.expr(0,false)? } else { Dot }; self.need(b"end")?; e };
        Some(If(Box::new(cond),Box::new(yes),Box::new(no)))
    }
    fn reduce(&mut self,each:bool) -> Option<Expr> {
        let generator = self.expr(11,false)?;
        self.need(b"as")?;
        let saved = self.bindings.len();
        let pat = self.pattern(0)?;
        self.need(b"(")?;
        let bindings = self.bindings.split_off(saved);
        let initial = self.expr(0,false)?;
        self.bindings.extend(bindings);
        self.need(b";")?;
        let step = self.expr(0,false)?;
        let extract = if each { Some(Box::new(if self.take(b";") { self.expr(0,false)? } else { Dot })) } else { None };
        self.need(b")")?;
        self.bindings.truncate(saved);
        Some(Reduce(Box::new(generator),pat,Box::new(initial),Box::new(step),extract))
    }
    fn call(&mut self,name:&[u8]) -> Option<Expr> {
        let mut args = vec![];
        if self.take(b"(") {
            loop {
                args.push(self.expr(0,false)?);
                if !self.take(b";") { break; }
            }
            self.need(b")")?;
        }
        if matches!(name,b"match"|b"test"|b"capture"|b"scan"|b"splits"|b"sub"|b"gsub") || (name == b"split" && args.len() == 2) {
            return regex::compile(name,args,self.globals);
        }
        let fun = Func::parse(name,args.len())?;
        if matches!(fun,Func::Any | Func::All) && args.is_empty() { args.push(Dot); }
        if matches!((fun,args.len()),(Func::Any | Func::All | Func::IndexBy,1) | (Func::Add,0)) {
            args.insert(0,Each(Box::new(Dot),false));
        }
        if matches!(fun,Func::Path | Func::Del | Func::Pick) && !args[0].is_path() { return None; }
        if matches!(fun,Func::While | Func::Until) && !args.iter().all(Expr::single) { return None; }
        if fun == Func::Recurse {
            if args.get(1).is_some_and(|e| !e.single()) { return None; }
            if let Some(step) = args.first() {
                if !step.single() && !matches!(step,Each(base,_) if base.single()) { return None; }
            }
        }
        Some(Call(fun,args))
    }
}
