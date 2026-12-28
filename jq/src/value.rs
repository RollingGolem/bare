use super::*;
use core::cmp::Ordering;

#[derive(Clone, Default)]
pub enum V {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Dec(Rc<Decimal>),
    Str(Rc<str>),
    Array(Rc<Vec<V>>),
    Obj(Rc<Object>),
}

// jq retains the precision and scale of literals until arithmetic is performed.
#[derive(Clone)]
pub struct Decimal {
    digits: String,
    exponent: i32,
    pub value: f64,
}

impl Decimal {
    fn magnitude(&self) -> i64 { self.digits.len() as i64 + self.exponent as i64 }
    fn cmp_int(&self, n:i64) -> Ordering {
        let cmp = self.value.partial_cmp(&(n as f64)).unwrap();
        if !cmp.is_eq() { return cmp; }
        self.cmp(&Decimal { digits:n.unsigned_abs().to_string(), exponent:0, value:n as f64 })
    }
    fn cmp(&self, b: &Self) -> Ordering {
        let a0 = self.digits == "0";
        let b0 = b.digits == "0";
        let sign = |x: &Self, zero| if zero { 0 } else if x.value.is_sign_negative() { -1 } else { 1 };
        let s = sign(self, a0);
        let ord = s.cmp(&sign(b, b0));
        if ord != Ordering::Equal || a0 { return ord; }
        let cmp = self.magnitude().cmp(&b.magnitude()).then_with(||
            self.digits.trim_end_matches('0').cmp(b.digits.trim_end_matches('0')));
        if s < 0 { cmp.reverse() } else { cmp }
    }
    pub fn print(&self, out: &mut String) {
        if self.value.is_sign_negative() { out.push('-'); }
        let n = self.magnitude();
        let d = &self.digits;
        if self.exponent == 0 { out.push_str(d); }
        else if self.exponent > 0 || n < -5 {
            out.push(d.as_bytes()[0] as char);
            if d.len() > 1 { out.push('.'); out.push_str(&d[1..]); }
            let _ = write!(out, "E{:+}", n - 1);
        } else if n > 0 {
            out.push_str(&d[..n as usize]); out.push('.'); out.push_str(&d[n as usize..]);
        } else {
            out.push_str("0."); out.push_str(&"00000"[..(-n) as usize]); out.push_str(d);
        }
    }
}

pub fn number(bytes: &[u8]) -> Option<V> {
    let neg = bytes.first() == Some(&b'-');
    let s = if matches!(bytes.first(), Some(b'-' | b'+')) { &bytes[1..] } else { bytes };
    if !s.is_empty() && s.len() <= 15 {
        let mut n = 0u64;
        let mut i = 0;
        while i < s.len() && s[i].is_ascii_digit() { n = n * 10 + (s[i] - b'0') as u64; i += 1; }
        if i == s.len() { return Some(if neg && n == 0 { V::Num(-0.) } else { V::Int(if neg { -(n as i64) } else { n as i64 }) }); }
    }
    let mut value: f64 = core::str::from_utf8(bytes).ok()?.parse().ok()?;
    if s.first().is_some_and(u8::is_ascii_alphabetic) { return Some(V::Num(value)); }
    let s = core::str::from_utf8(s).ok()?;
    let (s, e) = s.split_once(['e','E']).unwrap_or((s,"0"));
    let mut exp = e.parse::<i32>().unwrap_or(if e.starts_with('-') { i32::MIN } else { i32::MAX });
    let (i, f) = s.split_once('.').unwrap_or((s,""));
    exp = exp.saturating_sub(f.len() as i32);
    let i = i.trim_start_matches('0');
    let f = if i.is_empty() { f.trim_start_matches('0') } else { f };
    let mut digits = String::with_capacity(i.len() + f.len());
    digits.push_str(i); digits.push_str(f);
    if exp < -1147483646 { digits.clear(); exp = -1147483646; }
    if digits.is_empty() { digits.push('0'); exp = exp.min(999999999); }
    if exp as i64 + digits.len() as i64 > 1000000000 { return Some(V::Num(value)); }
    // decNumber rounds to 17 significant digits, ties to even, before converting to binary64.
    if digits.len() > 17 && value.is_finite() {
        let mut mantissa = digits[..17].parse::<u64>().ok()?;
        let tail = &digits.as_bytes()[17..];
        if tail[0] > b'5' || tail[0] == b'5' && (mantissa & 1 != 0 || tail[1..].iter().any(|&d| d != b'0')) { mantissa += 1; }
        let rounded: f64 = format!("{mantissa}e{}",exp as i64 + digits.len() as i64 - 17).parse().ok()?;
        value = rounded.copysign(value);
    }
    Some(V::Dec(Rc::new(Decimal { digits, exponent: exp, value })))
}

#[derive(Clone, Default)]
pub struct Object {
    pub items: Vec<(Rc<str>, V)>,
    // Small records need only the ordered pairs. Larger objects index them by key.
    index: Vec<u32>,
}

fn hash(key: &str) -> usize {
    key.as_bytes().iter().fold(0x811c9dc5u32, |h, &b| (h ^ b as u32).wrapping_mul(16777619)) as usize
}

impl Object {
    pub fn new() -> Self { Self::default() }
    fn slot(&self, key: &str) -> usize {
        let mask = self.index.len() - 1;
        let mut i = hash(key) & mask;
        while self.index[i] != 0 && self.items[self.index[i] as usize - 1].0.as_ref() != key { i = (i+1) & mask; }
        i
    }
    pub fn find(&self, key: &str) -> Option<usize> {
        if self.index.is_empty() { self.items.iter().position(|(k,_)| k.as_ref() == key) }
        else { (self.index[self.slot(key)] as usize).checked_sub(1) }
    }
    pub fn get(&self, key: &str) -> Option<&V> { self.find(key).map(|i| &self.items[i].1) }
    pub fn reindex(&mut self) {
        self.index.clear();
        if self.items.len() < 12 { return; }
        self.index.resize((self.items.len()*2).next_power_of_two(), 0);
        for (i, (key,_)) in self.items.iter().enumerate() {
            let slot = self.slot(key); self.index[slot] = i as u32 + 1;
        }
    }
    pub fn put(&mut self, key: Rc<str>, value: V) {
        let slot = (!self.index.is_empty()).then(|| self.slot(&key));
        let existing = match slot {
            Some(i) => (self.index[i] as usize).checked_sub(1),
            None => self.find(&key),
        };
        if let Some(i) = existing { self.items[i].1 = value; return; }
        let n = self.items.len() + 1;
        self.items.push((key,value));
        if n >= 12 && n*3 > self.index.len()*2 { self.reindex(); }
        else if let Some(i) = slot { self.index[i] = n as u32; }
    }
    pub fn sorted(&self) -> Vec<&(Rc<str>, V)> {
        let mut fields: Vec<_> = self.items.iter().collect();
        fields.sort_unstable_by(|a,b| a.0.cmp(&b.0));
        fields
    }
}

impl V {
    pub fn array(items: Vec<V>) -> V { V::Array(Rc::new(items)) }
    pub fn object(items: impl IntoIterator<Item=(&'static str,V)>) -> V {
        let mut obj = Object::new();
        for (k,v) in items { obj.put(k.into(), v); }
        V::Obj(Rc::new(obj))
    }
    pub fn s(s: &str) -> V { V::Str(s.into()) }
    pub fn n(n: usize) -> V { V::Num(n as f64) }
    pub fn string(&self) -> Option<&str> { if let V::Str(s) = self { Some(s) } else { None } }
    pub fn num(&self) -> Option<f64> { match self { V::Int(n) => Some(*n as f64), V::Num(n) => Some(*n), V::Dec(d) => Some(d.value), _ => None } }
    pub fn truth(&self) -> bool { !matches!(self, V::Null | V::Bool(false)) }
    pub fn kind(&self) -> &'static str {
        match self { V::Null => "null", V::Bool(_) => "boolean", V::Int(_) | V::Num(_) | V::Dec(_) => "number", V::Str(_) => "string", V::Array(_) => "array", V::Obj(_) => "object" }
    }
    fn rank(&self) -> u8 {
        match self { V::Null => 0, V::Bool(false) => 1, V::Bool(true) => 2, V::Int(_) | V::Num(_) | V::Dec(_) => 3, V::Str(_) => 4, V::Array(_) => 5, V::Obj(_) => 6 }
    }
    pub fn cmp(&self, b: &V) -> Ordering {
        match (self,b) {
            (V::Dec(x), V::Dec(y)) => x.cmp(y),
            (V::Dec(x), V::Int(i)) => x.cmp_int(*i),
            (V::Int(i), V::Dec(y)) => y.cmp_int(*i).reverse(),
            (V::Int(_) | V::Num(_) | V::Dec(_), V::Int(_) | V::Num(_) | V::Dec(_)) => {
                let (x,y) = (self.num().unwrap(), b.num().unwrap());
                x.partial_cmp(&y).unwrap_or_else(|| y.is_nan().cmp(&x.is_nan()))
            }
            (V::Str(x), V::Str(y)) => x.cmp(y),
            (V::Array(x), V::Array(y)) => compare(x,y),
            (V::Obj(x), V::Obj(y)) => {
                let (a,b) = (x.sorted(),y.sorted());
                a.iter().map(|p| &p.0).cmp(b.iter().map(|p| &p.0)).then_with(||
                    a.iter().zip(b).map(|(u,v)| u.1.cmp(&v.1)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal))
            }
            _ => self.rank().cmp(&b.rank()),
        }
    }
    pub fn negate(mut self) -> Result<V> {
        match &mut self {
            V::Int(n) => *n = -*n,
            V::Num(n) => *n = if *n == 0. { 0. } else { -*n },
            V::Dec(d) => Rc::make_mut(d).value = if d.digits == "0" { 0. } else { -d.value },
            _ => return err(format!("{} cannot be negated", self.desc())),
        }
        Ok(self)
    }
    pub fn json(&self) -> String { let mut s = String::new(); Print::default().dump(self, &mut s, 0); s }
    pub fn text(&self) -> String { self.string().map_or_else(|| self.json(), str::to_owned) }
    pub fn desc(&self) -> String {
        let mut s = self.json();
        if s.len() > 29 {
            let end = if matches!(self,V::Str(_) | V::Array(_) | V::Obj(_)) { s.pop() } else { None };
            s.truncate(s.floor_char_boundary(25)); s.push_str("...");
            if let Some(c) = end { s.push(c); }
        }
        format!("{} ({})",self.kind(),s)
    }
}

impl PartialEq for V {
    fn eq(&self, other: &V) -> bool {
        match (self,other) {
            (V::Array(a),V::Array(b)) => a == b,
            (V::Obj(a),V::Obj(b)) => a.items.len() == b.items.len() && a.items.iter().all(|(k,v)| b.get(k) == Some(v)),
            (V::Num(n),_) | (_,V::Num(n)) if n.is_nan() => false,
            _ => self.cmp(other).is_eq(),
        }
    }
}

pub fn compare(a: &[V], b: &[V]) -> Ordering {
    a.iter().zip(b).map(|(u,v)| u.cmp(v)).find(|o| o.is_ne()).unwrap_or_else(|| a.len().cmp(&b.len()))
}
