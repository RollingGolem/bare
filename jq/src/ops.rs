use super::*;
use core::ops::Range;

pub fn index(i:f64,len:usize) -> Option<usize> {
    if i.is_nan() { return None; }
    let i = i as isize;
    if i < 0 { len.checked_add_signed(i) } else { Some(i as usize) }
}

pub fn bounds(slice:&Object,len:usize) -> Result<Range<usize>> {
    let bound = |field:&str, end:bool| {
        let x = match slice.get(field) {
            Some(V::Null) => return Ok(if end { len } else { 0 }),
            Some(v) if v.num().is_some() => v.num().unwrap(),
            _ => return err("Array/string slice indices must be integers"),
        };
        let x = if x < 0. { x+len as f64 } else { x };
        let i = x.clamp(0.,len as f64) as usize;
        Ok(i + usize::from(end && i < len && x > i as f64))
    };
    let start = bound("start",false)?;
    Ok(start..bound("end",true)?.max(start))
}

pub fn split(s:&str,sep:&str) -> V {
    V::array(if sep.is_empty() { s.chars().map(|c| V::s(c.encode_utf8(&mut [0;4]))).collect() }
        else if s.is_empty() { vec![] } else { s.split(sep).map(V::s).collect() })
}

pub fn indices(arr:&[V],needle:&[V]) -> Vec<V> {
    if needle.is_empty() { return vec![]; }
    arr.windows(needle.len()).enumerate().filter_map(|(i,w)| (w == needle).then(|| V::n(i))).collect()
}

impl V {
    pub fn get(&self,key:&V) -> Result<V> {
        match (self,key) {
            (V::Null,V::Str(_) | V::Int(_) | V::Num(_) | V::Dec(_) | V::Obj(_)) => Ok(V::Null),
            (V::Obj(o),V::Str(k)) => Ok(o.get(k).cloned().unwrap_or_default()),
            (V::Array(a),V::Int(_) | V::Num(_) | V::Dec(_)) => Ok(index(key.num().unwrap(),a.len()).and_then(|i| a.get(i)).cloned().unwrap_or_default()),
            (V::Array(a),V::Array(k)) => Ok(V::array(indices(a,k))),
            (V::Array(a),V::Obj(s)) => Ok(V::array(a[bounds(s,a.len())?].to_vec())),
            (V::Str(s),V::Obj(slice)) => {
                let r = bounds(slice,s.chars().count())?;
                let mut chars = s.char_indices().map(|(i,_)| i);
                let i = chars.nth(r.start).unwrap_or(s.len());
                let j = if r.is_empty() { i } else { chars.nth(r.len()-1).unwrap_or(s.len()) };
                Ok(V::s(&s[i..j]))
            }
            _ => err(format!("Cannot index {} with {}",self.kind(),key.desc())),
        }
    }
    pub fn each(&self, mut f:impl FnMut(&V)->Result) -> Result {
        match self {
            V::Array(a) => for v in a.iter() { f(v)?; },
            V::Obj(o) => for (_,v) in &o.items { f(v)?; },
            _ => return err(format!("Cannot iterate over {}",self.desc())),
        }
        Ok(())
    }
    pub fn pairs(&self, mut f:impl FnMut(V,&V)->Result) -> Result {
        match self {
            V::Array(a) => for (i,v) in a.iter().enumerate() { f(V::n(i),v)?; },
            V::Obj(o) => for (k,v) in &o.items { f(V::Str(k.clone()),v)?; },
            _ => return err(format!("Cannot iterate over {}",self.desc())),
        }
        Ok(())
    }
    pub fn has(&self,key:&V) -> Result<V> {
        Ok(V::Bool(match (self,key) {
            (V::Null,_) => false,
            (V::Obj(o),V::Str(s)) => o.get(s).is_some(),
            (V::Array(a),k) if k.num().is_some() => {
                let n = k.num().unwrap(); !n.is_nan() && n as isize >= 0 && (n as usize) < a.len()
            }
            _ => return err(format!("Cannot check whether {} has a {} key",self.kind(),key.kind())),
        }))
    }
    fn contains(&self,other:&V) -> bool {
        match (self,other) {
            (V::Str(a),V::Str(b)) => rt::memmem(a.as_bytes(),b.as_bytes()).is_some(),
            (V::Array(a),V::Array(b)) => b.iter().all(|e| a.iter().any(|x| x.contains(e))),
            (V::Obj(a),V::Obj(b)) => b.items.iter().all(|(k,v)| a.get(k).is_some_and(|x| x.contains(v))),
            _ => self == other,
        }
    }
    pub fn containment(&self,b:&V) -> Result<V> {
        if self.kind() != b.kind() || matches!((self,b),(V::Bool(x),V::Bool(y)) if x != y) { return err(format!("{} and {} cannot have their containment checked",self.desc(),b.desc())); }
        Ok(V::Bool(self.contains(b)))
    }
    pub fn merge(&mut self, b:&V,deep:bool) {
        if let (V::Obj(a),V::Obj(b)) = (&mut *self,b) {
            let a = Rc::make_mut(a);
            for (key,val) in &b.items {
                if deep {
                    if let Some(i) = a.find(key) { a.items[i].1.merge(val,true); continue; }
                }
                a.put(key.clone(),val.clone());
            }
        } else { *self = b.clone(); }
    }
    pub fn binary(mut self,op:Op,other:&V) -> Result<V> {
        use Op::*;
        match op {
            Alt => return Ok(if self.truth() { self } else { other.clone() }),
            Eq | Ne => return Ok(V::Bool((self == *other) == (op == Eq))),
            Lt | Gt | Le | Ge => {
                if self.num().is_some_and(f64::is_nan) && other.num().is_some_and(f64::is_nan) { return Ok(V::Bool(matches!(op,Lt | Le))); }
                let cmp = self.cmp(other);
                return Ok(V::Bool(match op { Lt => cmp.is_lt(), Gt => cmp.is_gt(), Le => cmp.is_le(), _ => cmp.is_ge() }));
            }
            _ => (),
        }
        let mut zero = false;
        if let (Some(a),Some(b)) = (self.num(),other.num()) {
            match op {
                Add => return Ok(V::Num(a+b)), Sub => return Ok(V::Num(a-b)), Mul => return Ok(V::Num(a*b)),
                Div if b != 0. => return Ok(V::Num(a/b)),
                Mod if a.is_nan() || b.is_nan() => return Ok(V::Num(f64::NAN)),
                Mod if b as i64 != 0 => return Ok(V::Num((a as i64).wrapping_rem(b as i64) as f64)),
                _ => zero = true,
            }
        }
        match (op,&mut self,other) {
            (Add,V::Null,_) => return Ok(other.clone()),
            (Add,_,V::Null) => return Ok(self),
            (Add,V::Array(a),V::Array(b)) => { Rc::make_mut(a).extend_from_slice(b); return Ok(self); }
            (Add,V::Str(a),V::Str(b)) => {
                let mut s = String::with_capacity(a.len()+b.len());
                s.push_str(a); s.push_str(b); return Ok(V::s(&s));
            }
            (Add | Mul,V::Obj(_),V::Obj(_)) => { self.merge(other,op == Mul); return Ok(self); }
            (Sub,V::Array(a),V::Array(b)) => { Rc::make_mut(a).retain(|x| !b.contains(x)); return Ok(self); }
            (Div,V::Str(a),V::Str(b)) => return Ok(split(a,b)),
            (Mul,V::Str(_),_) | (Mul,_,V::Str(_)) => {
                if let Some(n) = self.num().or_else(|| other.num()) {
                    let s = self.string().or_else(|| other.string()).unwrap();
                    if n < 0. || n.is_nan() { return Ok(V::Null); }
                    if s.len().saturating_mul(n as usize) > i32::MAX as usize { return err("string too long"); }
                    return Ok(V::s(&s.repeat(n as usize)));
                }
            }
            _ => (),
        }
        let verb = match op { Add => "added", Sub => "subtracted", Mul => "multiplied", Div => "divided", _ => "divided (remainder)" };
        let why = if zero { " because the divisor is zero" } else { "" };
        err(format!("{} and {} cannot be {verb}{why}",self.desc(),other.desc()))
    }
}
