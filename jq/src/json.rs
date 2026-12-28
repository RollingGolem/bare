use super::*;
use core::result::Result as R;

// Input is split anywhere, even inside an escape. Only unfinished tokens are copied.
#[derive(Default)]
pub struct Json {
    stack: Vec<Frame>,
    active_keys: usize,
    pending: Option<V>,
    tail: Vec<u8>,
    quoted: bool,
    escape: bool,
    line: usize,
    column: usize,
    bom: usize,
    pub stream: bool,
    pub seq: bool,
    started: bool,
    whitespace: bool,
    to_rs: usize,
    end: Option<V>,
    keys: Vec<Option<Rc<str>>>,
}

const RS:u8 = 0x1e;
const TRUNCATED:&str = "Potentially truncated top-level numeric value";

struct Frame {
    object: bool,
    key: Option<Rc<str>>,
    n: usize,
    array: Vec<V>,
    fields: Object,
}

pub fn decode(s: &[u8]) -> R<Rc<str>, &'static str> {
    const CONTROL: &str = "Invalid string: control characters from U+0000 through U+001F must be escaped";
    const PAIR: &str = "Invalid \\uXXXX\\uXXXX surrogate pair escape";
    let Some(first) = s.iter().position(|&b| b == b'\\' || b < 32) else { return Ok(text(s)); };
    let mut out = Vec::with_capacity(s.len());
    out.extend_from_slice(&s[..first]);
    let mut i = first;
    while i < s.len() {
        let b = s[i]; i += 1;
        if b < 32 { return Err(CONTROL); }
        if b != b'\\' { out.push(b); continue; }
        let esc = *s.get(i).ok_or("Invalid escape")?; i += 1;
        let hex = |i| {
            let digits = s.get(i..i+4).ok_or("Invalid \\uXXXX escape")?;
            core::str::from_utf8(digits).ok().filter(|t| !t.starts_with('+')).and_then(|t| u32::from_str_radix(t,16).ok()).ok_or("Invalid characters in \\uXXXX escape")
        };
        match esc {
            b'"' | b'\\' | b'/' => out.push(esc),
            b'n' => out.push(10), b'b' => out.push(8), b't' => out.push(9), b'f' => out.push(12), b'r' => out.push(13),
            b'u' => {
                let mut c = hex(i)?; i += 4;
                if (0xd800..0xdc00).contains(&c) {
                    if !s[i..].starts_with(b"\\u") { return Err(PAIR); }
                    let lo = hex(i+2).map_err(|_| PAIR)?; i += 6;
                    if !(0xdc00..0xe000).contains(&lo) { return Err(PAIR); }
                    c = 0x10000 + ((c - 0xd800) << 10) + lo - 0xdc00;
                }
                out.extend_from_slice(char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut [0;4]).as_bytes());
            }
            _ => return Err("Invalid escape"),
        }
    }
    Ok(text(&out))
}

fn literal(s: &[u8]) -> R<V,&'static str> {
    match s {
        b"true" => Ok(V::Bool(true)), b"false" => Ok(V::Bool(false)), b"null" => Ok(V::Null),
        [b't' | b'f', ..] | [b'n', b'u', ..] => Err("Invalid literal"),
        _ => value::number(s).or_else(|| value::number(&s[..rt::memchr(s,0)?])).ok_or("Invalid numeric literal"),
    }
}

impl Json {
    pub fn has_end(&self) -> bool { self.end.is_some() }
    pub fn reset(&mut self) { self.stack.clear(); self.active_keys = 0; self.pending = None; self.tail.clear(); self.quoted = false; self.escape = false; self.end = None; }
    pub fn path(&self) -> V {
        V::array(self.stack.iter().map(|p| if p.object { p.key.clone().map_or(V::Null,V::Str) } else { V::n(p.n) }).collect())
    }
    fn item(&mut self, value: V) -> R<Option<V>, &'static str> {
        if self.pending.is_some() { return Err("Expected separator between values"); }
        if self.stack.is_empty() {
            return Ok(Some(if self.stream { V::array(vec![V::array(vec![]),value]) } else { value }));
        }
        self.pending = Some(value);
        Ok(None)
    }
    fn finish(&mut self, close: bool) -> R<Option<V>, &'static str> {
        let Some(frame) = self.stack.last() else { return Err("Expected value before ','"); };
        let Some(value) = self.pending.take() else {
            return Err(if !close { "Expected value before ','" } else if frame.object { "Expected another key-value pair" } else { "Expected another array element" });
        };
        if frame.object && frame.key.is_none() { return Err("Objects must consist of key:value pairs"); }
        let event = if self.stream && !matches!(value, V::Array(_) | V::Obj(_)) {
            Some(V::array(vec![self.path(),value.clone()]))
        } else { None };
        let frame = self.stack.last_mut().unwrap();
        if !self.stream {
            if let Some(key) = frame.key.take() { self.active_keys -= 1; frame.fields.put(key,value); } else { frame.array.push(value); }
        }
        if !close { frame.n += 1; frame.key = None; }
        Ok(event)
    }
    fn close(&mut self, object: bool) -> R<Option<V>, &'static str> {
        if let Some(frame) = self.stack.last() {
            if !self.stream && object && !frame.object && self.pending.is_some() { return Err("Objects must consist of key:value pairs"); }
            if self.stream {
                if object && frame.n > 0 && frame.key.is_none() && self.pending.is_none() { return Err("Expected another key:value pair"); }
                if object && !frame.object { return Err("Unmatched '}' in the middle of an array"); }
                if !object && frame.object { return Err("Unmatched ']' in the middle of an object"); }
                if frame.key.is_some() && self.pending.is_none() { return Err("Missing value in key:value pair"); }
            }
        }
        let Some(frame) = self.stack.last().filter(|f| f.object == object) else {
            return Err(match (object,self.stream && self.stack.is_empty()) {
                (true,true) => "Unmatched '}' at the top-level", (false,true) => "Unmatched ']' at the top-level",
                (true,_) => "Unmatched '}'", _ => "Unmatched ']'",
            });
        };
        if self.pending.is_none() && frame.key.is_some() { return Err("Unmatched '}'"); }
        let empty = frame.n == 0 && self.pending.is_none();
        let event = if empty { None } else { self.finish(true)? };
        let path = self.stream.then(|| self.path());
        let frame = self.stack.pop().unwrap();
        let value = if object { V::Obj(Rc::new(frame.fields)) } else { V::array(frame.array) };
        if let Some(path) = path {
            let end = if empty { V::array(vec![self.path(),value.clone()]) } else { V::array(vec![path]) };
            if !self.stack.is_empty() { self.pending = Some(value); }
            if event.is_some() { self.end = Some(end); return Ok(event); }
            return Ok(Some(end));
        }
        self.item(value)
    }
    fn parse(&mut self, data: &mut &[u8], eof: bool) -> R<Option<V>, &'static str> {
        if let Some(end) = self.end.take() { return Ok(Some(end)); }
        while !data.is_empty() || (eof && !self.tail.is_empty()) {
            let s = *data;
            if self.quoted {
                let mut n = 0;
                while n < s.len() {
                    let b = s[n];
                    if self.escape { self.escape = false; }
                    else if b == b'"' { break; }
                    else if b == b'\\' { self.escape = true; }
                    n += 1;
                }
                if n == s.len() {
                    self.tail.extend_from_slice(s); *data = &[];
                    if eof { return Err("Unfinished string"); }
                    return Ok(None);
                }
                *data = &s[n+1..]; self.quoted = false;
                let raw = if self.tail.is_empty() { &s[..n] } else { self.tail.extend_from_slice(&s[..n]); &self.tail };
                let key = self.stack.last().is_some_and(|f| f.object && f.key.is_none());
                let string = if key && !raw.is_empty() && raw.len() <= 128 {
                    if self.keys.is_empty() { self.keys.resize(64,None); }
                    let slot = &mut self.keys[(raw.len()*13 + raw[0] as usize + raw[raw.len()-1] as usize) & 63];
                    if let Some(k) = slot.as_ref().filter(|k| k.as_bytes() == raw) { k.clone() }
                    else { let k = decode(raw)?; *slot = Some(k.clone()); k }
                } else { decode(raw)? };
                self.tail.clear();
                if let Some(v) = self.item(V::Str(string))? { return Ok(Some(v)); }
                continue;
            }
            let delimiter = |b: u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'[' | b']' | b'{' | b'}' | b',' | b':' | b'"');
            if !self.tail.is_empty() || !delimiter(s[0]) {
                let n = s.iter().position(|&b| delimiter(b)).unwrap_or(s.len());
                *data = &s[n..];
                if n == s.len() && !eof { self.tail.extend_from_slice(s); return Ok(None); }
                let raw = if self.tail.is_empty() { &s[..n] } else { self.tail.extend_from_slice(&s[..n]); &self.tail };
                let token = literal(raw); self.tail.clear();
                if token.is_err() || self.pending.is_some() {
                    if !data.is_empty() { *data = &data[1..]; }
                    token?;
                    return Err("Expected separator between values");
                }
                if self.stack.is_empty() && matches!(data.first(),Some(b',' | b':' | b']' | b'}')) { self.pending = Some(token?); }
                else if let Some(v) = self.item(token?)? { return Ok(Some(v)); }
                continue;
            }
            *data = &s[1..];
            match s[0] {
                b'"' => self.quoted = true,
                b'[' | b'{' => {
                    if self.pending.is_some() { return Err(if self.stream { "Expected a separator between values" } else { "Expected separator between values" }); }
                    if let Some(f) = self.stack.last().filter(|f| self.stream && f.object && f.key.is_none()) {
                        return Err(match (f.n,s[0]) {
                            (0,b'{') => "Expected string key after '{', not '{'",
                            (0,_) => "Expected string key after '{', not '['",
                            (_,b'{') => "Expected string key after ',' in object, not '{'",
                            _ => "Expected string key after ',' in object, not '['",
                        });
                    }
                    if !self.stream && self.stack.len()+self.active_keys >= 10000 { return Err("Exceeds depth limit for parsing"); }
                    self.stack.push(Frame { object:s[0] == b'{', key:None, n:0, array:vec![], fields:Object::new() });
                }
                b':' => {
                    let Some(frame) = self.stack.last_mut() else {
                        return Err(if self.stream { "':' not as part of an object" } else { "Expected string key before ':'" });
                    };
                    if self.pending.is_none() && (!self.stream || frame.object) { return Err("Expected string key before ':'"); }
                    if !frame.object || !self.stream && frame.key.is_some() { return Err("':' not as part of an object"); }
                    frame.key = Some(match self.pending.take() {
                        Some(V::Obj(_) | V::Array(_)) if self.stream => return Err("Expected string key before ':'"),
                        Some(V::Str(k)) => k, Some(_) => return Err("Object keys must be strings"), None => return Err("Expected string key before ':'"),
                    });
                    self.active_keys += usize::from(!self.stream);
                }
                b',' => if let Some(v) = self.finish(false)? { return Ok(Some(v)); },
                b']' | b'}' => if let Some(v) = self.close(s[0] == b'}')? { return Ok(Some(v)); },
                _ => (),
            }
        }
        if eof {
            if self.quoted { return Err("Unfinished string"); }
            if !self.stack.is_empty() { return Err("Unfinished JSON term"); }
        }
        Ok(None)
    }
    fn sequence(&mut self,data:&mut &[u8],eof:bool) -> R<Option<V>,&'static str> {
        if eof && self.bom > 3 { return Ok(None); }
        if !self.started {
            if let Some(i) = rt::memchr(data,RS) {
                *data = &data[i+1..];
                self.started = true;
            } else {
                *data = &[];
                if eof { self.started = true; return Err("Unfinished abandoned text"); }
            }
            return Ok(None);
        }
        if data.first() == Some(&RS) {
            *data = &data[1..];
            let mut event = None;
            if !self.stack.is_empty() {
                if self.stream || !self.whitespace { return Err("Truncated value"); }
            } else if !self.tail.is_empty() {
                let token = literal(&self.tail);
                if !self.stream {
                    return Err(if token.is_ok_and(|v| v.num().is_some()) { TRUNCATED } else { "Truncated value" });
                }
                let v = token?;
                if !self.quoted { event = self.item(v)?; }
            }
            self.reset();
            return Ok(event);
        }
        // Cache the boundary while --stream returns multiple events from the same chunk.
        let n = if self.to_rs > 0 { self.to_rs } else { rt::memchr(data,RS).unwrap_or(data.len()) };
        let mut part = &data[..n];
        let v = self.parse(&mut part,eof);
        self.to_rs = part.len();
        let consumed = n-part.len();
        if consumed > 0 { self.whitespace = !self.quoted && data[consumed-1].is_ascii_whitespace(); }
        *data = &data[consumed..];
        let value = v?;
        if eof && !self.stream && value.as_ref().and_then(V::num).is_some() { return Err(TRUNCATED); }
        Ok(value)
    }
    pub fn next(&mut self, data: &mut &[u8], eof: bool) -> R<Option<V>, String> {
        while self.bom < 3 && !data.is_empty() {
            if self.bom == 0 && data[0] != 0xef { self.bom = 3; break; }
            if data[0] != b"\xef\xbb\xbf"[self.bom] {
                if !self.seq { return Err("Malformed BOM".into()); }
                self.bom = 4; self.started = true; break;
            }
            self.bom += 1; *data = &data[1..];
        }
        let before = *data;
        let result = if self.seq && self.end.is_none() { self.sequence(data,eof) } else { self.parse(data,eof) };
        if eof {
            let mut read = &before[..before.len()-data.len()];
            while let Some(i) = rt::memchr(read,b'\n') {
                self.line += 1; self.column = 0; read = &read[i+1..];
            }
            self.column += read.len();
        } else {
            // Input::more splits at newlines. Finish a whole JSON line in one pass.
            if *data == b"\n" && result.is_ok() {
                *data = &[];
                if self.seq { self.to_rs = 0; self.whitespace = true; }
            }
            if data.is_empty() && before.last() == Some(&b'\n') { self.line += 1; self.column = 0; }
            else { self.column += before.len()-data.len(); }
        }
        result.map_err(|why| {
            let at_eof = eof && data.is_empty() && (why == TRUNCATED || why.starts_with("Unfinished") || ((why.contains("literal") || why.starts_with("Expected separator")) && !before.last().is_some_and(|b| b.is_ascii_whitespace() || b"[]{}:,\"".contains(b))));
            let suffix = if self.seq && !eof && before.first() != Some(&RS) { " (need RS to resync)" } else { "" };
            format!("{why}{} at line {}, column {}{suffix}",if at_eof { " at EOF" } else { "" },self.line+1,self.column)
        })
    }
}

pub fn one(mut data: &[u8]) -> R<V,String> {
    let mut json = Json::default();
    let v = json.next(&mut data,true)?.ok_or("Expected JSON value")?;
    if json.next(&mut data,true)?.is_some() { return Err("Unexpected extra JSON values".into()); }
    Ok(v)
}
