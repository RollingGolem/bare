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
    pub fn known<'a>(&'a self,globals:&'a value::Object) -> Option<&'a V> {
        match self { Const(v) => Some(v), Var(i) => Some(&globals.items.get(*i)?.1), _ => None }
    }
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

type Param<'a> = (&'a [u8],bool);
enum Binding<'a> {
    Value(usize),
    Literal(V),
    Filter(Vec<Param<'a>>,Option<(&'a [u8],usize)>),
}

struct Parser<'a> {
    program: &'a [u8],
    s: &'a [u8],
    globals: &'a value::Object,
    // Each binding links to the scope to its left. A filter argument keeps its caller's scope.
    bindings: Vec<(&'a [u8],usize,Binding<'a>)>,
    scope: usize,
    checking: bool,
    slots: usize,
    depth: usize,
    terms: usize,
    expanded: usize,
}

pub fn compile<'a>(s: &'a [u8], globals: &'a value::Object) -> Option<(Expr,usize)> {
    let mut p = Parser { program:s, s, globals, bindings:vec![], scope:0, checking:false,
        slots:globals.items.len()+1, depth:0, terms:0, expanded:0 };
    let expr = p.expr(0,false)?;
    p.space();
    p.s.is_empty().then_some((expr,p.slots))
}

fn ident(b:u8) -> bool { b == b'_' || b.is_ascii_alphabetic() }
fn word(b:u8) -> bool { ident(b) || b.is_ascii_digit() }
fn keyword(name:&[u8]) -> bool {
    matches!(name,b"as"|b"def"|b"module"|b"import"|b"include"|b"if"|b"then"|b"elif"|b"else"|b"end"|b"try"|
        b"catch"|b"reduce"|b"foreach"|b"or"|b"and"|b"label"|b"break")
}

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
    fn lookup(&self,name:&[u8],arity:Option<usize>) -> Option<usize> {
        let mut scope = self.scope;
        while scope != 0 {
            let (key,parent,binding) = &self.bindings[scope-1];
            let n = match binding { Binding::Filter(params,_) => Some(params.len()), _ => None };
            if *key == name && arity == n { return Some(scope-1); }
            scope = *parent;
        }
        None
    }
    fn declare(&mut self,name:&'a [u8],binding:Binding<'a>) {
        self.bindings.push((name,self.scope,binding));
        self.scope = self.bindings.len();
    }
    fn var(&self, name:&[u8]) -> Option<Expr> {
        if self.checking { return Some(Var(0)); }
        if name == b"__loc__" {
            let line = self.program[..self.program.len()-self.s.len()].iter().filter(|&&b| b == b'\n').count()+1;
            return Some(Const(V::object([("file",V::s("<top-level>")),("line",V::n(line))])));
        }
        if let Some(i) = self.lookup(name,None) {
            return Some(match &self.bindings[i].2 {
                Binding::Value(slot) => Var(*slot), Binding::Literal(v) => Const(v.clone()), _ => unreachable!(),
            });
        }
        if name == b"ARGS" { return Some(Var(self.globals.items.len())); }
        if let Some(slot) = self.globals.find(core::str::from_utf8(name).ok()?) { return Some(Var(slot)); }
        (name == b"ENV").then(|| Call(Func::Env,vec![]))
    }
    fn bind(&mut self,name:&'a [u8]) -> Option<Pattern> {
        if name == b"__loc__" { return None; }
        self.declare(name,Binding::Value(self.slots)); self.slots += 1;
        Some(Pattern::Slot(self.slots-1))
    }
    fn pattern(&mut self,depth:usize) -> Option<Pattern> {
        if depth > 64 { return None; }
        if self.take(b"$") { let name = self.name()?; return self.bind(name); }
        let object = self.take(b"{");
        if !object { self.need(b"[")?; }
        let mut parts = vec![];
        loop {
            if !object { parts.push((V::n(parts.len()),self.pattern(depth+1)?)); }
            else if self.take(b"$") {
                let name = self.name()?;
                parts.push((V::Str(text(name)),self.bind(name)?));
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
    fn expr(&mut self,mut min:u8,field:bool) -> Option<Expr> {
        self.depth += 1;
        if self.depth > 128 { return None; }
        let scope = self.scope;
        while !field && min <= 3 && self.take(b"def") {
            self.definition()?;
            min = 0;
        }
        let mut a = self.term()?;
        let mut nonassoc = 0;
        loop {
            self.space();
            if !field && min <= 3 && self.take(b"as") {
                let pat = self.pattern(0)?;
                self.need(b"|")?;
                let rhs = self.expr(0,field)?;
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
        self.scope = scope;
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
            if var.is_none() && matches!(&key, Const(v) if v.string().is_none()) { return None; }
            let val = if self.take(b":") {
                if var == Some(&b"__loc__"[..]) { return None; }
                self.expr(0,true)?
            }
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
        let saved = self.scope;
        let pat = self.pattern(0)?;
        self.need(b"(")?;
        let bindings = core::mem::replace(&mut self.scope,saved);
        let initial = self.expr(0,false)?;
        self.scope = bindings;
        self.need(b";")?;
        let step = self.expr(0,false)?;
        let extract = if each { Some(Box::new(if self.take(b";") { self.expr(0,false)? } else { Dot })) } else { None };
        self.need(b")")?;
        self.scope = saved;
        Some(Reduce(Box::new(generator),pat,Box::new(initial),Box::new(step),extract))
    }
    fn definition(&mut self) -> Option<()> {
        self.space();
        let name = self.name()?;
        if keyword(name) { return None; }
        let mut params = vec![];
        if self.take(b"(") {
            loop {
                let value = self.take(b"$");
                let key = self.name()?;
                if params.len() == 64 || value && key == b"__loc__" || !value && keyword(key) { return None; }
                params.push((key,value));
                if !self.take(b";") { break; }
            }
            self.need(b")")?;
        }
        self.need(b":")?;
        let body = (self.s,self.scope);
        // An unfinished definition masks earlier overloads of the same arity, rejecting recursion.
        self.declare(name,Binding::Filter(params,None));
        let (scope,slots,checking) = (self.scope,self.slots,self.checking);
        self.checking = true;
        self.expr(0,false)?;
        self.need(b";")?;
        (self.scope,self.slots,self.checking) = (scope,slots,checking);
        self.bindings.truncate(scope);
        let Binding::Filter(_,source) = &mut self.bindings[scope-1].2 else { unreachable!() };
        *source = Some(body);
        Some(())
    }
    // Compile each use into the usual expressions, with private slots even for re-entered generators.
    fn expand(&mut self,i:usize,args:Vec<Expr>,sources:Vec<&'a [u8]>) -> Option<Expr> {
        let Binding::Filter(_,source) = self.bindings[i].2 else { unreachable!() };
        let body = source?;
        if self.checking { return Some(Dot); }
        let (rest,caller,len) = (self.s,self.scope,self.bindings.len());
        (self.s,self.scope) = body;
        let mut values = vec![];
        for (j,arg) in args.into_iter().enumerate() {
            let Binding::Filter(params,_) = &self.bindings[i].2 else { unreachable!() };
            let (name,value) = params[j];
            self.declare(name,Binding::Filter(vec![],Some((sources[j],caller))));
            if value {
                match arg {
                    Var(slot) => self.declare(name,Binding::Value(slot)),
                    Const(v) => self.declare(name,Binding::Literal(v)),
                    _ => values.push((arg,self.bind(name)?)),
                }
            }
        }
        let mut e = self.expr(0,false)?;
        self.expanded += body.0.len()-self.s.len();
        if self.expanded > 4<<20 { return None; }
        for (arg,pat) in values.into_iter().rev() { e = Bind(Box::new(arg),pat,Box::new(e)); }
        (self.s,self.scope) = (rest,caller);
        self.bindings.truncate(len);
        Some(e)
    }
    fn call(&mut self,name:&[u8]) -> Option<Expr> {
        let mut args = vec![];
        let mut sources = vec![];
        if self.take(b"(") {
            loop {
                if self.scope != 0 && !self.checking { sources.push(self.s); }
                args.push(self.expr(0,false)?);
                if !self.take(b";") { break; }
            }
            self.need(b")")?;
        }
        if let Some(i) = self.lookup(name,Some(args.len())) { return self.expand(i,args,sources); }
        if self.checking { return (!keyword(name)).then_some(Dot); }
        if matches!(name,b"match"|b"test"|b"capture"|b"scan"|b"splits"|b"sub"|b"gsub") || (name == b"split" && args.len() == 2) {
            return regex::compile(name,args,self.globals);
        }
        let fun = Func::parse(name,args.len())?;
        if fun == Func::Strptime && !args[0].known(self.globals)?.string().map_or(matches!(args[0],Const(_)),date::supported) { return None; }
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
