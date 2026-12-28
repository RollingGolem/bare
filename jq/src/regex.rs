use super::*;
use bare::{locale::Coll, regex::{Mode,Regex,Syn,Whole}};
use core::cell::RefCell;

#[derive(PartialEq)]
enum Action { Test, Match, Capture, Scan, Split, Splits, Replace }
use Action::*;

pub struct Pattern {
    re: RefCell<Regex>,
    action: Action,
    names: Vec<V>,
    global: bool,
    nonempty: bool,
    replacement: Option<Expr>,
}

fn known<'a>(e:&'a Expr,globals:&'a Object) -> Option<&'a V> {
    match e { Expr::Const(v) => Some(v), Expr::Var(i) => Some(&globals.items.get(*i)?.1), _ => None }
}

// Only compile patterns and modifiers known before any files have been opened.
pub fn compile(name:&[u8],mut args:Vec<Expr>,globals:&Object) -> Option<Expr> {
    let action = match name {
        b"test" => Test, b"match" => Match, b"capture" => Capture, b"scan" => Scan,
        b"split" => Split, b"splits" => Splits, _ => Replace,
    };
    let min = if action == Replace { 2 } else { 1 };
    if args.len() < min || args.len() > min+1 { return None; }
    let mut flags = args.get(min);
    let pattern = match &args[0] {
        Expr::Array(e) if args.len() == 1 && matches!(action,Test | Match | Capture) => {
            if let Expr::Binary(Op::Comma,pattern,mods) = &**e { flags = Some(mods); &**pattern }
            else { &**e }
        }
        e => e,
    };
    let pat = known(pattern,globals)?.string()?;
    let flags = match flags {
        None | Some(Expr::Const(V::Null)) => "",
        Some(e) => known(e,globals)?.string()?,
    };
    if !flags.bytes().all(|b| b"gimnpsx".contains(&b)) || pat.len() > 8192 { return None; }
    if ["(?P","(?~","(?(","\\K","\\g","\\h","\\H","\\X","\\G","\\Z","(?-u","(?U"].iter().any(|s| pat.contains(s)) { return None; }
    let multi = pat.strip_prefix("(?").and_then(|p| p.split_once(')')).is_some_and(|(f,_)| f.contains('m') && f.bytes().all(|b| b"imsx".contains(&b)));
    if pat.contains("(?m") && !multi { return None; }
    let mut source = String::new();
    if flags.contains(['m','p']) { source.push_str("(?s)"); }
    if flags.contains('x') { source.push_str("(?x)"); }
    source.push_str(pat);
    let mode = Mode { utf8:true, coll:Coll::Code, icase:flags.contains('i') };
    let mut re = Regex::any(&[source.as_bytes()],mode,Syn::Rust,Whole::No).ok()?;
    if multi { re.lines(); } else { re.last(); }
    let mut names = vec![V::Null;re.ngroup+1];
    for (name,i) in &re.names { names[*i as usize] = V::Str(text(name)); }
    let global = flags.contains('g') || name == b"gsub" || matches!(action,Scan | Splits | Split);
    let nonempty = flags.contains('n');
    let replacement = (action == Replace).then(|| args.swap_remove(1));
    Some(Expr::Regex(Box::new(Pattern { re:RefCell::new(re), action, names, global, nonempty, replacement })))
}

impl Pattern {
    pub fn single(&self) -> bool { matches!(self.action,Test | Split) || !self.global && self.action != Replace }
    pub fn run(&self,ctx:&mut Context,input:V,out:&mut Emit) -> Result {
        let V::Str(s) = &input else { return err(format!("{} cannot be matched, as it is not a string",input.desc())); };
        let mut re = self.re.borrow_mut();
        re.spent = false;
        let mut from = 0;
        let mut offset = 0;
        let mut last = 0;
        let mut parts = vec![];
        let mut replacements: Vec<String> = vec![];
        while from <= s.len() {
            if self.action == Test && !self.nonempty {
                if re.find(s.as_bytes(),from).is_some() { return out(ctx,V::Bool(true)); }
                break;
            }
            let Some(caps) = re.exec_at(s.as_bytes(),from) else { break; };
            let (a,b) = caps[0].unwrap();
            from = b + usize::from(a == b);
            if self.nonempty && a == b { continue; }
            let (lo,hi) = (s.ceil_char_boundary(a),s.ceil_char_boundary(b));
            let group = |i:usize| {
                caps[i].map_or(V::Null,|(a,b)| if lo == hi { V::s("") } else { V::s(&s[s.ceil_char_boundary(a)..s.ceil_char_boundary(b)]) })
            };
            let named = || {
                let mut obj = Object::new();
                for (i,name) in self.names.iter().enumerate() {
                    if let V::Str(key) = name { obj.put(key.clone(),group(i)); }
                }
                V::Obj(Rc::new(obj))
            };
            match self.action {
                Test => return out(ctx,V::Bool(true)),
                Match => {
                    offset += s[last..lo].chars().count();
                    let mut groups = Vec::with_capacity(caps.len()-1);
                    for i in 1..caps.len() {
                        let (start,len) = if let Some((a,b)) = caps[i] {
                            let a = s.ceil_char_boundary(a);
                            let b = s.ceil_char_boundary(b);
                            let start = if a >= lo { offset + s[lo..a].chars().count() } else { s[..a].chars().count() };
                            (V::n(start), if lo == hi { 0 } else { s[a..b].chars().count() })
                        } else { (V::Num(-1.),0) };
                        let name = self.names[i].clone();
                        groups.push(if len == 0 {
                            V::object([("offset",start),("string",group(i)),("length",V::n(0)),("name",name)])
                        } else {
                            V::object([("offset",start),("length",V::n(len)),("string",group(i)),("name",name)])
                        });
                    }
                    let len = s[lo..hi].chars().count();
                    out(ctx,V::object([("offset",V::n(offset)),("length",V::n(len)),("string",V::s(&s[lo..hi])),("captures",V::array(groups))]))?;
                    offset += len;
                }
                Capture => out(ctx,named())?,
                Scan => out(ctx,if caps.len() == 1 { group(0) } else { V::array((1..caps.len()).map(group).collect()) })?,
                Splits => out(ctx,V::s(&s[last..lo]))?,
                Split => parts.push(V::s(&s[last..lo])),
                Replace => {
                    let mut i = 0;
                    self.replacement.as_ref().unwrap().eval(ctx,named(),&mut |_,x| {
                        if i == replacements.len() { replacements.push(s[..last].to_owned()); }
                        let r = &mut replacements[i];
                        r.push_str(&s[last..lo]);
                        match x {
                            V::Str(v) => r.push_str(&v), V::Null => (),
                            _ => return V::s(r).binary(Op::Add,&x).map(|_| ()),
                        }
                        i += 1; Ok(())
                    })?;
                    for r in &mut replacements[i..] { r.push_str(&s[last..hi]); }
                }
            }
            last = hi;
            if !self.global { break; }
        }
        if re.spent { return err("Regex failure: retry-limit-in-match over"); }
        match self.action {
            Test => out(ctx,V::Bool(false)),
            Splits => out(ctx,V::s(&s[last..])),
            Split => { parts.push(V::s(&s[last..])); out(ctx,V::array(parts)) }
            Replace if replacements.is_empty() => out(ctx,input),
            Replace => {
                for mut r in replacements { r.push_str(&s[last..]); out(ctx,V::s(&r))?; }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
