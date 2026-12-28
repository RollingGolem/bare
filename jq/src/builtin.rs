use super::*;

macro_rules! functions {
    ($($fun:ident $($name:literal)|+ $arity:pat_param),* $(,)?) => {
        #[derive(Clone,Copy,PartialEq)]
        pub enum Func { $($fun),* }
        impl Func {
            pub fn parse(name:&[u8],arity:usize) -> Option<Self> {
                Some(match (name,arity) { $(($($name)|+,$arity) => Self::$fun,)* _ => return None })
            }
        }
    }
}

functions! {
    Empty b"empty" 0, Not b"not" 0, Type b"type" 0, Length b"length" 0, ByteLength b"utf8bytelength" 0,
    Keys b"keys" 0, KeysUnsorted b"keys_unsorted" 0, Has b"has" 1, In b"in" 1,
    Array b"arrays" 0, Object b"objects" 0, Iterable b"iterables" 0, Bool b"booleans" 0, Number b"numbers" 0,
    Normal b"normals" 0, Finite b"finites" 0, String b"strings" 0, Null b"nulls" 0, Value b"values" 0, Scalar b"scalars" 0,
    ToNumber b"tonumber" 0, ToBoolean b"toboolean" 0, ToString b"tostring" 0, ToJson b"tojson" 0, FromJson b"fromjson" 0,
    ToEntries b"to_entries" 0, FromEntries b"from_entries" 0, WithEntries b"with_entries" 1,
    Select b"select" 1, Map b"map" 1, MapValues b"map_values" 1, Walk b"walk" 1,
    First b"first" 0..=1, Last b"last" 0..=1, Nth b"nth" 1..=2, Limit b"limit" 2, Skip b"skip" 2, IsEmpty b"isempty" 1,
    Add b"add" 0..=1, Any b"any" 0..=2, All b"all" 0..=2, Range b"range" 1..=3, Flatten b"flatten" 0..=1,
    Sort b"sort" 0, SortBy b"sort_by" 1, GroupBy b"group_by" 1, Unique b"unique" 0, UniqueBy b"unique_by" 1,
    Min b"min" 0, Max b"max" 0, MinBy b"min_by" 1, MaxBy b"max_by" 1, Reverse b"reverse" 0,
    Transpose b"transpose" 0, Bsearch b"bsearch" 1, Contains b"contains" 1, Inside b"inside" 1,
    Indices b"indices" 1, Index b"index" 1, Rindex b"rindex" 1, Starts b"startswith" 1, Ends b"endswith" 1,
    Trim b"trim" 0, Ltrim b"ltrim" 0, Rtrim b"rtrim" 0, TrimStr b"trimstr" 1, LtrimStr b"ltrimstr" 1, RtrimStr b"rtrimstr" 1,
    Explode b"explode" 0, Implode b"implode" 0, Split b"split" 1, Join b"join" 1,
    Lower b"ascii_downcase" 0, Upper b"ascii_upcase" 0, Format b"format" 1,
    Abs b"abs" 0, Floor b"floor" 0, Ceil b"ceil" 0, Sqrt b"sqrt" 0, Round b"round" 0, Trunc b"trunc" 0, Fabs b"fabs" 0,
    Nan b"nan" 0, Infinite b"infinite" 0, IsNan b"isnan" 0, IsInfinite b"isinfinite" 0, IsFinite b"isfinite" 0, IsNormal b"isnormal" 0,
    Decnum b"have_decnum" 0, LiteralNumbers b"have_literal_numbers" 0,
    Now b"now" 0, FromDate b"fromdate"|b"fromdateiso8601" 0, ToDate b"todate"|b"todateiso8601" 0,
    Gmtime b"gmtime" 0, Localtime b"localtime" 0, Mktime b"mktime" 0,
    Strptime b"strptime" 1, Strftime b"strftime" 1, Strflocaltime b"strflocaltime" 1,
    Path b"path" 1, Paths b"paths" 0..=1, GetPath b"getpath" 1, SetPath b"setpath" 2,
    Del b"del" 1, DelPaths b"delpaths" 1, Pick b"pick" 1, Recurse b"recurse" 0..=2,
    ToStream b"tostream" 0, FromStream b"fromstream" 1, TruncateStream b"truncate_stream" 1,
    While b"while" 2, Until b"until" 2, Repeat b"repeat" 1, Combinations b"combinations" 0..=1,
    Input b"input" 0, Inputs b"inputs" 0, Filename b"input_filename" 0, LineNumber b"input_line_number" 0,
    Debug b"debug" 0..=1, Stderr b"stderr" 0, Error b"error" 0..=1, Halt b"halt" 0, HaltError b"halt_error" 0..=1,
    Env b"env" 0, IndexBy b"INDEX" 1..=2, JoinBy b"JOIN" 2..=4, InStream b"IN" 1..=2,
}

use Func::*;

impl Func {
    pub fn predicate(self,v:&V) -> Option<bool> {
        Some(match self {
            Array => matches!(v,V::Array(_)), Object => matches!(v,V::Obj(_)),
            Iterable => matches!(v,V::Array(_) | V::Obj(_)), Scalar => !matches!(v,V::Array(_) | V::Obj(_)),
            Bool => matches!(v,V::Bool(_)), Number => v.num().is_some(), Normal => v.num().is_some_and(f64::is_normal),
            Finite => v.num().is_some_and(|n| !n.is_infinite()), String => matches!(v,V::Str(_)),
            Null => matches!(v,V::Null), Value => !matches!(v,V::Null),
            _ => return None,
        })
    }
    pub fn run(self,a:&[Expr],ctx:&mut Context,input:V,out:&mut Emit) -> Result {
        if let Some(pass) = self.predicate(&input) { return if pass { out(ctx,input) } else { Ok(()) }; }
        let v = match self {
            Empty => return Ok(()),
            Input | Inputs => {
                loop {
                    match ctx.input.next(false) {
                        Ok(Some(x)) => { out(ctx,x)?; if self == Input { return Ok(()); } }
                        Ok(None) if self == Input => return err("break"),
                        Ok(None) => return Ok(()),
                        Err(e) => return err(e),
                    }
                }
            }
            Filename => ctx.input.name.map_or(V::Null,|name| V::Str(text(name))),
            LineNumber => V::n(ctx.input.line),
            Halt => return Err(Stop::Halt(0)),
            Error | HaltError => {
                let arg = if let Some(arg) = a.first() {
                    let Some(x) = arg.first(ctx,input.clone())? else { return Ok(()); }; x
                } else if self == Error { input.clone() } else { V::Num(5.) };
                if self == Error { return Err(Stop::Error(arg)); }
                let Some(status) = arg.num() else { return err(format!("{} halt_error/1: number required",input.desc())); };
                if !matches!(input,V::Null) {
                    let mut msg = input.text();
                    if input.string().is_none() { msg.push('\n'); }
                    let _ = sys::write_all(2,msg.as_bytes());
                }
                return Err(Stop::Halt(status as i32));
            }
            Debug | Stderr => {
                let print = |_:&mut Context,x:V| {
                    let s = if self == Stderr { x.text() } else { format!("[\"DEBUG:\",{}]\n",x.json()) };
                    let _ = sys::write_all(2,s.as_bytes()); Ok(())
                };
                a.first().unwrap_or(&Expr::Dot).eval(ctx,input.clone(),&mut {print})?;
                input
            }
            Select => return a[0].eval(ctx,input.clone(),&mut |ctx,test| {
                if test.truth() { out(ctx,input.clone()) } else { Ok(()) }
            }),
            Map | WithEntries => {
                let values = if self == WithEntries { input.entries()? } else { input };
                let mut items = vec![];
                values.each(|item| a[0].eval(ctx,item.clone(),&mut |_,x| { items.push(x); Ok(()) }))?;
                let array = V::array(items);
                if self == WithEntries { array.from_entries()? } else { array }
            }
            MapValues => map_values(ctx,&a[0],input,0)?,
            Walk => return walk(ctx,&a[0],input,1,out),
            First | Last if !a.is_empty() => {
                let value = if self == First { a[0].first(ctx,input)? } else {
                    let mut last = None;
                    a[0].eval(ctx,input,&mut |_,x| { last = Some(x); Ok(()) })?;
                    last
                };
                let Some(value) = value else { return Ok(()); };
                value
            }
            IsEmpty => V::Bool(a[0].first(ctx,input)?.is_none()),
            Limit | Skip | Nth if a.len() == 2 => return a[0].eval(ctx,input.clone(),&mut |ctx,count| {
                if count.cmp(&V::Int(0)).is_lt() { return err(match self { Limit => "limit doesn't support negative count", Skip => "skip doesn't support negative count", _ => "nth doesn't support negative indices" }); }
                let Some(mut n) = count.num() else {
                    return a[1].eval(ctx,input.clone(),&mut |_,_| err(format!("{} and number (1) cannot be subtracted",count.desc())));
                };
                if self == Limit && n == 0. { return Ok(()); }
                a[1].until(ctx,input.clone(),|ctx,x| {
                    if self == Limit || n < 1. { out(ctx,x)?; }
                    n -= 1.;
                    Ok(self == Limit && n <= 0. || self == Nth && n < 0.)
                })
            }),
            Any | All => {
                let mut yes = self == All;
                a[0].until(ctx,input,|ctx,x| {
                    a[1].until(ctx,x,|_,b| { yes = b.truth(); Ok(yes != (self == All)) })?;
                    Ok(yes != (self == All))
                })?;
                V::Bool(yes)
            }
            Add => {
                let mut acc = V::Null;
                let mut string = None;
                a[0].eval(ctx,input,&mut |_,x| {
                    if matches!(x,V::Null) { return Ok(()); }
                    if let (V::Null,V::Str(s)) = (&acc,&x) {
                        string.get_or_insert_with(alloc::string::String::new).push_str(s);
                        return Ok(());
                    }
                    if let Some(s) = string.take() { acc = V::s(&s); }
                    acc = core::mem::take(&mut acc).binary(Op::Add,&x)?; Ok(())
                })?;
                string.map_or(acc,|s| V::s(&s))
            }
            IndexBy => {
                let mut map = value::Object::new();
                a[0].eval(ctx,input,&mut |ctx,x| {
                    a[1].eval(ctx,x.clone(),&mut |_,k| {
                        let key = if let V::Str(s) = k { s } else { k.json().into() };
                        map.put(key,x.clone()); Ok(())
                    })
                })?;
                V::Obj(Rc::new(map))
            }
            JoinBy => return a[0].eval(ctx,input.clone(),&mut |ctx,index| {
                let pair = |ctx:&mut Context,x:V,key:&Expr| {
                    let mut values = vec![x.clone()];
                    key.eval(ctx,x,&mut |_,k| { values.push(index.get(&k)?); Ok(()) })?;
                    Ok(V::array(values))
                };
                if a.len() == 2 {
                    let mut rows = vec![];
                    input.each(|x| { rows.push(pair(ctx,x.clone(),&a[1])?); Ok(()) })?;
                    out(ctx,V::array(rows))
                } else {
                    a[1].eval(ctx,input.clone(),&mut |ctx,x| {
                        let row = pair(ctx,x,&a[2])?;
                        a.get(3).unwrap_or(&Expr::Dot).eval(ctx,row,out)
                    })
                }
            }),
            InStream => {
                let (values,test) = if a.len() == 1 { (&Expr::Dot,&a[0]) } else { (&a[0],&a[1]) };
                let mut present = false;
                values.until(ctx,input.clone(),|ctx,x| {
                    test.until(ctx,input.clone(),|_,y| { present = x == y; Ok(present) })?;
                    Ok(present)
                })?;
                V::Bool(present)
            }
            Range => return range(ctx,a,input,out),
            Repeat => loop {
                let mut any = false;
                a[0].eval(ctx,input.clone(),&mut |ctx,x| { any = true; out(ctx,x) })?;
                if !any { return Ok(()); }
            },
            While | Until => {
                let mut x = input;
                while let Some(test) = a[0].first(ctx,x.clone())? {
                    if test.truth() { out(ctx,x.clone())?; }
                    if test.truth() != (self == While) { break; }
                    let Some(next) = a[1].first(ctx,x)? else { break; };
                    x = next;
                }
                return Ok(());
            }
            Combinations if a.is_empty() => {
                let n = input.length()?.num().unwrap();
                let mut rows = vec![];
                for i in 0..n as usize { rows.push(input.get(&V::n(i))?); }
                return combinations(ctx,&rows,out);
            }
            Combinations => return a[0].eval(ctx,input.clone(),&mut |ctx,x| {
                let Some(n) = x.num() else { return err("Range bounds must be numeric"); };
                if n > 1e7 { return err("Array too large"); }
                let count = n as usize + usize::from(n > n as usize as f64);
                combinations(ctx,&vec![input.clone();count],out)
            }),
            Flatten if a.is_empty() => self.scalar(input,&V::Num(f64::INFINITY))?,
            Sort | Unique | Min | Max | SortBy | GroupBy | UniqueBy | MinBy | MaxBy => ordered(ctx,input,self,a.first())?,
            Path | Paths | Pick | Del | Recurse | ToStream | FromStream | TruncateStream => return path::run(ctx,input,self,a,out),
            SetPath => return a[1].eval(ctx,input.clone(),&mut |ctx,x| {
                a[0].eval(ctx,input.clone(),&mut |ctx,path| out(ctx,path::set(input.clone(),path,x.clone())?))
            }),
            _ if a.is_empty() => self.scalar(input,&V::Null)?,
            _ => return a[0].eval(ctx,input.clone(),&mut |ctx,x| out(ctx,self.scalar(input.clone(),&x)?)),
        };
        out(ctx,v)
    }
}

fn range(ctx:&mut Context,a:&[Expr],input:V,out:&mut Emit) -> Result {
    let zero = Expr::Const(V::Num(0.));
    let one = Expr::Const(V::Num(1.));
    let (from,to,step) = match a { [to] => (&zero,to,&one), [from,to] => (from,to,&one), [from,to,step] => (from,to,step), _ => unreachable!() };
    from.eval(ctx,input.clone(),&mut |ctx,start| {
        to.eval(ctx,input.clone(),&mut |ctx,end| {
            step.eval(ctx,input.clone(),&mut |ctx,step| {
                if a.len() < 3 && (start.num().is_none() || end.num().is_none()) { return err("Range bounds must be numeric"); }
                let sign = step.cmp(&V::Num(0.));
                if sign.is_eq() { return Ok(()); }
                let mut x = start.clone();
                while end.cmp(&x) == sign {
                    out(ctx,x.clone())?;
                    x = x.binary(Op::Add,&step)?;
                }
                Ok(())
            })
        })
    })
}

fn map_values(ctx:&mut Context,f:&Expr,input:V,depth:usize) -> Result<V> {
    let mut array = vec![];
    let mut obj = value::Object::new();
    input.pairs(|key,v| {
        let mut append = |_:&mut Context,x| {
            match &key { V::Str(k) => obj.put(k.clone(),x), _ => array.push(x) }
            Ok(())
        };
        if depth > 0 {
            if matches!(key,V::Str(_)) {
                let mut first = true;
                walk(ctx,f,v.clone(),depth+1,&mut |ctx,x| {
                    if first { append(ctx,x)?; first = false; }
                    Ok(())
                })?;
            } else { walk(ctx,f,v.clone(),depth+1,&mut append)?; }
        } else if let Some(x) = f.first(ctx,v.clone())? { append(ctx,x)?; }
        Ok(())
    })?;
    Ok(if matches!(input,V::Obj(_)) { V::Obj(Rc::new(obj)) } else { V::array(array) })
}

fn walk(ctx:&mut Context,f:&Expr,input:V,depth:usize,out:&mut Emit) -> Result {
    if depth > 1024 { return err("Maximum walk depth exceeded"); }
    let v = if matches!(input,V::Array(_) | V::Obj(_)) { map_values(ctx,f,input,depth)? } else { input };
    f.eval(ctx,v,out)
}

fn ordered(ctx:&mut Context,input:V,op:Func,key:Option<&Expr>) -> Result<V> {
    let minmax = matches!(op,Min|Max|MinBy|MaxBy);
    let V::Array(a) = &input else {
        let keys = if let Some(f) = key {
            let mut keys = vec![];
            input.each(|v| { keys.push(V::array(f.collect(ctx,v.clone())?)); Ok(()) })?;
            V::array(keys)
        } else { input.clone() };
        if minmax { return err(format!("{} and {} cannot be iterated over",input.desc(),keys.desc())); }
        if key.is_none() { return err(format!("{} cannot be sorted, as it is not an array",input.desc())); }
        return err(format!("{} and {} cannot be sorted, as they are not both arrays",input.desc(),keys.desc()));
    };
    if minmax {
        let mut best = None;
        for v in a.iter() {
            let k = if let Some(f) = key { V::array(f.collect(ctx,v.clone())?) } else { v.clone() };
            if best.as_ref().is_none_or(|(b,_)| k.cmp(b).is_lt() == matches!(op,Min|MinBy)) { best = Some((k,v)); }
        }
        return Ok(best.map_or(V::Null,|(_,x)| x.clone()));
    }
    let mut values;
    if let Some(f) = key {
        let mut keys = Vec::with_capacity(a.len());
        for x in a.iter() { keys.push(f.collect(ctx,x.clone())?); }
        let mut order: Vec<_> = (0..a.len()).collect();
        order.sort_by(|&i,&j| value::compare(&keys[i],&keys[j]));
        values = if op == SortBy { Vec::with_capacity(a.len()) } else { vec![] };
        let mut prev = None;
        for i in order {
            if op != SortBy && prev.is_some_and(|j:usize| keys[i] == keys[j]) {
                if let Some(V::Array(group)) = values.last_mut().filter(|_| op == GroupBy) { Rc::make_mut(group).push(a[i].clone()); }
            } else {
                values.push(if op == GroupBy { V::array(vec![a[i].clone()]) } else { a[i].clone() });
                prev = Some(i);
            }
        }
    } else {
        let V::Array(a) = input else { unreachable!() };
        values = Rc::unwrap_or_clone(a);
        values.sort_by(V::cmp);
        if op == Unique { values.dedup(); }
    }
    Ok(V::array(values))
}

fn combinations(ctx:&mut Context,rows:&[V],out:&mut Emit) -> Result {
    let mut indices = vec![0;rows.len()];
    let mut tuple = Vec::with_capacity(rows.len());
    loop {
        while tuple.len() < rows.len() {
            let i = tuple.len();
            let x = match &rows[i] {
                V::Array(a) => a.get(indices[i]),
                V::Obj(o) => o.items.get(indices[i]).map(|p| &p.1),
                v => return err(format!("Cannot iterate over {}",v.desc())),
            };
            let Some(x) = x else { return Ok(()); };
            tuple.push(x.clone());
        }
        out(ctx,V::array(tuple.clone()))?;
        loop {
            if tuple.pop().is_none() { return Ok(()); }
            let i = tuple.len();
            indices[i] += 1;
            if indices[i] < rows[i].length()?.num().unwrap() as usize { break; }
            indices[i] = 0;
        }
    }
}
