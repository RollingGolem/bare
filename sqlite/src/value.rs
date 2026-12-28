use bare::{num, prelude::*, rt};
use core::cmp::Ordering;
use crate::db::Overflow;

#[inline(always)]
pub fn varint(src: &mut &[u8]) -> Option<u64> {
    let (&first, rest) = src.split_first()?;
    *src = rest;
    if first < 128 { return Some(first as u64); }
    longer(first, src)
}

fn longer(first: u8, src: &mut &[u8]) -> Option<u64> {
    let mut n = (first & 127) as u64;
    for _ in 1..8 {
        let (&byte, rest) = src.split_first()?;
        *src = rest;
        n = n << 7 | (byte & 127) as u64;
        if byte < 128 { return Some(n); }
    }
    let (&last, rest) = src.split_first()?;
    *src = rest;
    Some(n << 8 | last as u64)
}

pub const ROWID: usize = usize::MAX;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value<'a> { Null, Int(i64), Real, Text(&'a [u8]), Blob(&'a [u8]) }
pub enum Literal { Null, Int(i64), Text(Vec<u8>) }
impl Literal {
    pub fn value(&self) -> Value<'_> {
        match self { Self::Null => Value::Null, Self::Int(i) => Value::Int(*i), Self::Text(s) => Value::Text(s) }
    }
}

pub struct Field { code: u32, end: u32 }
pub struct Row<'a> {
    pub id: i64, body: &'a [u8], fields: &'a [Field], index: usize,
    overflow: Option<&'a Overflow<'a>>,
}
impl<'a> Row<'a> {
    pub fn read(id: i64, data: &'a [u8], fields: &'a mut Vec<Field>) -> Option<Self> {
        Self::partial(id, data, data.len(), fields, None)
    }
    pub fn partial(id: i64, data: &'a [u8], len: usize, fields: &'a mut Vec<Field>, overflow: Option<&'a Overflow<'a>>) -> Option<Self> {
        let mut header = data;
        let h = varint(&mut header)? as usize;
        let body = data.get(h..)?;
        header = header.get(..header.len().checked_sub(body.len())?)?;
        let size = (len - h) as u64;
        fields.clear();
        let mut end = 0;
        while !header.is_empty() {
            let code = varint(&mut header)?;
            let len = if code >= 12 { (code-12)/2 } else { *[0u64,1,2,3,4,6,8,8,0,0].get(code as usize)? };
            end += len;
            if end > size || fields.len() == 2000 { return None; }
            fields.push(Field { code: code as u32, end: end as u32 });
        }
        (end == size).then_some(Self { id, body, fields, index: ROWID, overflow })
    }
    pub fn len(&self) -> usize { self.fields.len() }
    pub fn fits(&self, columns: usize, key: Option<usize>) -> bool {
        self.index != ROWID || self.len() == columns && key.is_none_or(|k| self.fields[k].code == 0)
    }
    pub fn bind_index(&mut self, column: usize) -> Option<()> {
        let Value::Int(id) = self.get(1)? else { return None };
        self.index = column;
        self.id = id;
        (self.len() == 2).then_some(())
    }
    #[inline(always)]
    pub fn get(&self, i: usize) -> Option<Value<'a>> {
        if i == ROWID { return Some(Value::Int(self.id)); }
        let i = if self.index != ROWID { if self.index != i { return None; } 0 } else { i };
        let field = self.fields.get(i)?;
        let start = if i == 0 { 0 } else { self.fields[i-1].end };
        let data = if field.end as usize > self.body.len() { self.overflow?.body(self.body.len())? } else { self.body };
        let bytes = data.get(start as usize..field.end as usize)?;
        Some(match field.code {
            0 => Value::Null,
            1..=6 => {
                let mut n = bytes[0] as i8 as i64;
                for &b in &bytes[1..] { n = n << 8 | b as i64; }
                Value::Int(n)
            }
            7 => Value::Real,
            8 | 9 => Value::Int(field.code as i64 - 8),
            code if code & 1 == 0 => Value::Blob(bytes),
            _ => Value::Text(bytes),
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Collation { Binary, NoCase, RTrim }
impl Collation {
    pub fn compare(self, a: Value, b: Value) -> Option<Ordering> {
        if a == Value::Real || b == Value::Real { return None; }
        if let (Value::Text(a), Value::Text(b)) = (a,b) {
            match self {
                Self::NoCase => {
                    if a.contains(&0) || b.contains(&0) { return None; }
                    return Some(a.iter().map(u8::to_ascii_lowercase).cmp(b.iter().map(u8::to_ascii_lowercase)));
                }
                Self::RTrim => {
                    fn trim(s: &[u8]) -> &[u8] { &s[..s.iter().rposition(|&c| c != b' ').map_or(0, |i| i+1)] }
                    return Some(trim(a).cmp(trim(b)));
                }
                _ => (),
            }
        }
        Some(a.cmp(&b))
    }
}

pub fn decimal(i: i64, buf: &mut [u8; 20]) -> &[u8] {
    let n = num::digits(i.unsigned_abs(), buf).len();
    if i >= 0 { return &buf[20-n..]; }
    buf[19-n] = b'-';
    &buf[19-n..]
}

pub fn text(s: &[u8]) -> &[u8] { &s[..rt::memchr(s, 0).unwrap_or(s.len())] }

pub fn print(v: Value, out: &mut Vec<u8>) -> Option<()> {
    let s = match v {
        Value::Null => return Some(()),
        Value::Int(i) => { out.extend_from_slice(decimal(i, &mut [0; 20])); return Some(()); }
        Value::Real => return None,
        Value::Text(s) => text(s),
        Value::Blob(s) => s,
    };
    if out.len() + s.len() > crate::MAX_BYTES { return None; }
    // List mode writes control bytes in caret notation except HT, LF and CRLF.
    let mut start = 0;
    for (i, &b) in s.iter().enumerate() {
        if b < 32 && b != 9 && b != 10 && !(b == 13 && s.get(i+1) == Some(&10)) {
            out.extend_from_slice(&s[start..i]);
            out.extend_from_slice(&[b'^', b+64]);
            start = i+1;
        }
    }
    out.extend_from_slice(&s[start..]);
    Some(())
}
