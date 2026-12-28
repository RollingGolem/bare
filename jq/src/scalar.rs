use super::*;
use Func::*;

impl V {
    pub fn length(&self) -> Result<V> {
        Ok(match self {
            V::Null => V::n(0), V::Array(a) => V::n(a.len()), V::Obj(o) => V::n(o.items.len()),
            V::Str(s) => V::n(s.chars().count()),
            V::Bool(_) => return err(format!("{} has no length",self.desc())),
            _ if self.num().unwrap().is_sign_negative() => return self.clone().negate(),
            _ => self.clone(),
        })
    }
    pub fn entries(&self) -> Result<V> {
        if !matches!(self,V::Array(_)|V::Obj(_)) { return err(format!("{} has no keys",self.desc())); }
        let mut rows = vec![];
        self.pairs(|k,v| {
            rows.push(V::object([("key",k),("value",v.clone())])); Ok(())
        })?;
        Ok(V::array(rows))
    }
    pub fn from_entries(&self) -> Result<V> {
        let mut obj = value::Object::new();
        self.each(|x| {
            let mut key = V::Null;
            for name in ["key","Key","name","Name"] {
                key = x.get(&V::s(name))?;
                if key.truth() { break; }
            }
            let V::Str(key) = key else { return err(format!("Cannot use {} as object key",key.desc())); };
            let value = if let V::Obj(o) = x { o.get("value").or_else(|| o.get("Value")).cloned().unwrap_or_default() } else { V::Null };
            obj.put(key,value);
            Ok(())
        })?;
        Ok(V::Obj(Rc::new(obj)))
    }
    fn join(&self,sep:&V) -> Result<V> {
        let mut result = alloc::string::String::new();
        let mut first = true;
        self.each(|v| {
            if !first {
                match sep {
                    V::Str(s) => result.push_str(s),
                    V::Null => (),
                    _ => return V::s(&result).binary(Op::Add,sep).map(|_| ()),
                }
            }
            first = false;
            match v {
                V::Null => (),
                V::Str(s) => result.push_str(s),
                V::Obj(_) | V::Array(_) => return V::s(&result).binary(Op::Add,v).map(|_| ()),
                _ => Print::default().dump(v,&mut result,0),
            }
            Ok(())
        })?;
        Ok(V::s(&result))
    }
    fn indices(&self,key:&V,op:Func) -> Result<V> {
        match (self,key) {
            (V::Array(a),k) => {
                let needle = if let V::Array(k) = k { k.as_slice() } else { core::slice::from_ref(k) };
                if op == Indices { return Ok(V::array(ops::indices(a,needle))); }
                if needle.is_empty() { return Ok(V::Null); }
                let mut windows = a.windows(needle.len());
                let i = if op == Index { windows.position(|w| w == needle) } else { windows.rposition(|w| w == needle) };
                Ok(i.map_or(V::Null,V::n))
            }
            (V::Str(s),V::Str(pattern)) => {
                let t = pattern.as_ref();
                if op != Indices {
                    if t.is_empty() { return Ok(V::Null); }
                    let i = if op == Index { s.find(t) } else { s.rfind(t) };
                    return Ok(i.map_or(V::Null,|i| V::n(s[..i].chars().count())));
                }
                let mut found = vec![];
                if !t.is_empty() {
                    for (i,(offset,_)) in s.char_indices().enumerate() {
                        if s[offset..].starts_with(t) { found.push(V::n(i)); }
                    }
                }
                Ok(V::array(found))
            }
            _ => {
                let positions = self.get(key)?;
                if op == Indices { Ok(positions) } else { positions.get(&V::Num(if op == Index { 0. } else { -1. })) }
            }
        }
    }
    fn flatten(&self,depth:usize,out:&mut Vec<V>) -> Result {
        self.each(|x| {
            if depth > 0 && matches!(x,V::Array(_)) { x.flatten(depth-1,out) }
            else { out.push(x.clone()); Ok(()) }
        })
    }
}

fn env() -> V {
    let mut obj = value::Object::new();
    unsafe {
        let mut env = rt::ENVP;
        while !(*env).is_null() {
            let entry = sys::from_c(*env);
            if let Some(i) = rt::memchr(&entry,b'=') { obj.put(text(&entry[..i]),V::Str(text(&entry[i+1..]))); }
            env = env.add(1);
        }
    }
    V::Obj(Rc::new(obj))
}

fn math(f:Func,x:f64) -> f64 {
    if f == Fabs { return x.abs(); }
    if f == Sqrt {
        use core::arch::x86_64::*;
        unsafe { let v = _mm_set_sd(x); return _mm_cvtsd_f64(_mm_sqrt_sd(v,v)); }
    }
    if x.abs() >= (1u64<<52) as f64 || !x.is_finite() { return x; }
    let whole = x as i64 as f64;
    let round = match f {
        Floor => x < whole, Ceil => x > whole, Round => (x-whole).abs() >= 0.5,
        _ => false,
    };
    (whole.abs()+u8::from(round) as f64).copysign(x)
}

impl Func {
    pub fn scalar(self,v:V,arg:&V) -> Result<V> {
        Ok(match self {
            Not => V::Bool(!v.truth()),
            Type => V::s(v.kind()),
            Length => return v.length(),
            ByteLength => match &v { V::Str(s) => V::n(s.len()), _ => return err(format!("{} only strings have UTF-8 byte length",v.desc())) },
            Keys | KeysUnsorted => match &v {
                V::Array(a) => V::array((0..a.len()).map(V::n).collect()),
                V::Obj(o) => {
                    let mut keys: Vec<_> = o.items.iter().map(|p| V::Str(p.0.clone())).collect();
                    if self == Keys { keys.sort_unstable_by(V::cmp); }
                    V::array(keys)
                }
                _ => return err(format!("{} has no keys",v.desc())),
            }
            Has => return v.has(arg),
            In => return arg.has(&v),
            Contains => return v.containment(arg),
            Inside => return arg.containment(&v),
            First => return v.get(&V::Num(0.)),
            Last => return v.get(&V::Num(-1.)),
            Nth => return v.get(arg),
            ToEntries => return v.entries(),
            FromEntries => return v.from_entries(),
            GetPath => return path::get(&v,arg),
            DelPaths => return path::delete(v,arg),
            ToNumber if v.num().is_some() => v,
            ToNumber => match v.string().and_then(|s| value::number(s.as_bytes())) {
                Some(n) => n, None => return err(format!("{} cannot be parsed as a number",v.desc())),
            }
            ToBoolean if matches!(v,V::Bool(_)) => v,
            ToBoolean => match v.string() { Some("true") => V::Bool(true), Some("false") => V::Bool(false), _ => return err(format!("{} cannot be parsed as a boolean",v.desc())) },
            ToString => return format::Format::Text.apply(&v),
            ToJson => V::s(&v.json()),
            FromJson => {
                let Some(s) = v.string() else { return err(format!("{} only strings can be parsed",v.desc())); };
                let raw = s.as_bytes(); let s = s.split('\0').next().unwrap();
                match json::one(raw) { Ok(x) => x, Err(e) => return err(format!("{e} (while parsing '{s}')")) }
            }
            Format => {
                let Some(name) = arg.string() else { return err(format!("{} is not a valid format",arg.desc())); };
                let Some(f) = format::Format::parse(name.as_bytes()) else { return err(format!("{name} is not a valid format")); };
                return f.apply(&v);
            }
            Reverse => if let V::Array(a) = v {
                let mut values = Rc::unwrap_or_clone(a);
                values.reverse(); V::array(values)
            } else {
                let n = v.length()?.num().unwrap();
                if n > 0. { v.get(&V::Num(n-1.))?; }
                V::array(vec![])
            },
            Flatten => {
                let depth = match arg {
                    n if n.cmp(&V::Num(0.)).is_lt() => return err("flatten depth must not be negative"),
                    n => n.num().unwrap_or(f64::INFINITY) as usize,
                };
                let mut values = vec![];
                v.flatten(depth,&mut values)?; V::array(values)
            }
            Transpose => {
                let mut len = 0;
                v.each(|x| { len = len.max(x.length()?.num().unwrap() as usize); Ok(()) })?;
                let mut columns = vec![];
                for i in 0..len {
                    let mut row = vec![];
                    v.each(|x| { row.push(x.get(&V::n(i))?); Ok(()) })?;
                    columns.push(V::array(row));
                }
                V::array(columns)
            }
            Bsearch => {
                let V::Array(a) = &v else { return err(format!("{} cannot be searched from",v.desc())); };
                let (mut l,mut h) = (0,a.len());
                while l < h {
                    let i = (l+h)/2;
                    match a[i].cmp(arg) {
                        core::cmp::Ordering::Equal => return Ok(V::n(i)),
                        core::cmp::Ordering::Greater => h = i,
                        _ => l = i+1,
                    }
                }
                V::Num(-(l as f64)-1.)
            }
            Index | Rindex | Indices => return v.indices(arg,self),
            Starts | Ends | TrimStr | LtrimStr | RtrimStr => {
                let (Some(s),Some(t)) = (v.string(),arg.string()) else {
                    return err(if matches!(self,Ends|RtrimStr) { "endswith() requires string inputs" } else { "startswith() requires string inputs" });
                };
                match self {
                    Starts => V::Bool(s.starts_with(t)), Ends => V::Bool(s.ends_with(t)),
                    _ => {
                        let s = if self == RtrimStr { s } else { s.strip_prefix(t).unwrap_or(s) };
                        V::s(if self == LtrimStr { s } else { s.strip_suffix(t).unwrap_or(s) })
                    }
                }
            }
            Trim | Ltrim | Rtrim => {
                let Some(s) = v.string() else { return err("trim input must be a string"); };
                V::s(match self { Trim => s.trim(), Ltrim => s.trim_start(), _ => s.trim_end() })
            }
            Upper | Lower | Explode => {
                let Some(s) = v.string() else { return err("explode input must be a string"); };
                match self {
                    Lower => V::s(&s.to_ascii_lowercase()), Upper => V::s(&s.to_ascii_uppercase()),
                    _ => V::array(s.chars().map(|c| V::n(c as usize)).collect()),
                }
            }
            Implode => {
                let V::Array(a) = &v else { return err("implode input must be an array"); };
                let mut s = alloc::string::String::with_capacity(a.len());
                for x in a.iter() {
                    let Some(n) = x.num() else { return err(format!("{} can't be imploded, unicode codepoint needs to be numeric",x.desc())); };
                    s.push(char::from_u32(n as i32 as u32).unwrap_or(char::REPLACEMENT_CHARACTER));
                }
                V::s(&s)
            }
            Split => {
                let (Some(s),Some(sep)) = (v.string(),arg.string()) else { return err("split input and separator must be strings"); };
                ops::split(s,sep)
            }
            Join => return v.join(arg),
            Abs if v.cmp(&V::Int(0)).is_lt() => return v.negate(),
            Abs => v,
            Floor | Ceil | Sqrt | Round | Trunc | Fabs => {
                let Some(n) = v.num() else { return err(format!("{} number required",v.desc())); };
                V::Num(math(self,n))
            }
            Nan => V::Num(f64::NAN), Infinite => V::Num(f64::INFINITY),
            IsNan => V::Bool(v.num().is_some_and(f64::is_nan)), IsInfinite => V::Bool(v.num().is_some_and(f64::is_infinite)),
            IsFinite => V::Bool(v.num().is_some_and(|n| !n.is_infinite())), IsNormal => V::Bool(v.num().is_some_and(f64::is_normal)),
            Decnum | LiteralNumbers => V::Bool(true),
            Now | FromDate | ToDate | Gmtime | Localtime | Mktime | Strptime | Strftime | Strflocaltime => return date::run(self,&v,arg),
            Env => env(),
            _ => unreachable!(),
        })
    }
}
