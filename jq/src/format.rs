use super::*;

#[derive(Clone,Copy,PartialEq)]
pub enum Format { Text, Json, Csv, Tsv, Sh, Html, Uri, Urid, Base64, Base64d }
use Format::*;

impl Format {
    pub fn parse(name:&[u8]) -> Option<Self> {
        Some(match name {
            b"text" => Text, b"json" => Json, b"csv" => Csv, b"tsv" => Tsv, b"sh" => Sh,
            b"html" => Html, b"uri" => Uri, b"urid" => Urid, b"base64" => Base64, b"base64d" => Base64d,
            _ => return None,
        })
    }
    pub fn apply(self,v:&V) -> Result<V> {
        let mut result = String::new();
        match self {
            Text if v.string().is_some() => return Ok(v.clone()),
            Text | Json => return Ok(V::s(&v.json())),
            Csv | Tsv | Sh => {
                let row = match v {
                    V::Array(a) => a.as_slice(),
                    _ if self == Sh => core::slice::from_ref(v),
                    _ => return err(format!("{} cannot be {}-formatted, only array",v.desc(),if self == Csv { "csv" } else { "tsv" })),
                };
                for (i,x) in row.iter().enumerate() {
                    if i > 0 { result.push(match self { Csv => ',', Tsv => '\t', _ => ' ' }); }
                    match x {
                        V::Null if self != Sh => (),
                        V::Num(n) if n.is_nan() && self != Sh => (),
                        V::Array(_) | V::Obj(_) => {
                            let why = if self == Sh { "can not be escaped for shell" } else { "is not valid in a csv row" };
                            return err(format!("{} {why}",x.desc()));
                        }
                        V::Str(s) => escape(s,&mut result,self),
                        _ => Print::default().dump(x,&mut result,0),
                    }
                }
            }
            Html => escape(&v.text(),&mut result,Html),
            Uri => for b in v.text().bytes() {
                if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { result.push(b as char); }
                else { let _ = write!(result,"%{b:02X}"); }
            }
            Urid => {
                let s = v.text();
                let Some(decoded) = unescape(s.as_bytes()) else { return err(format!("{} is not a valid uri encoding",V::s(&s).desc())); };
                return Ok(V::s(&decoded));
            }
            Base64 | Base64d => {
                const ALPHABET:&[u8;64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                let s = v.text();
                let mut bits = 0;
                let mut acc = 0u32;
                if self == Base64d {
                    let mut data = Vec::with_capacity(s.len()*3/4);
                    for b in s.bytes().take_while(|&c| c != b'=') {
                        let n = match b {
                            b'A'..=b'Z' => b-b'A', b'a'..=b'z' => b-b'a'+26, b'0'..=b'9' => b-b'0'+52,
                            b'+' => 62, b'/' => 63,
                            _ => return err(format!("{} is not valid base64 data",V::s(&s).desc())),
                        };
                        acc = acc << 6 | n as u32; bits += 6;
                        if bits >= 8 { bits -= 8; data.push((acc >> bits) as u8); }
                    }
                    if bits == 6 { return err(format!("{} trailing base64 byte found",V::s(&s).desc())); }
                    return Ok(V::Str(text(&data)));
                }
                result.reserve(s.len().div_ceil(3)*4);
                for b in s.bytes() {
                    acc = acc << 8 | b as u32; bits += 8;
                    while bits >= 6 { bits -= 6; result.push(ALPHABET[((acc >> bits)&63) as usize] as char); }
                }
                if bits > 0 { result.push(ALPHABET[((acc << (6-bits))&63) as usize] as char); }
                while result.len() % 4 != 0 { result.push('='); }
            }
        }
        Ok(V::s(&result))
    }
}

fn escape(s:&str,out:&mut String,fmt:Format) {
    let quote = match fmt { Csv => "\"", Sh => "'", _ => "" };
    out.push_str(quote);
    for c in s.chars() {
        out.push_str(match (fmt,c) {
            (_, '\0') => "\\0",
            (Csv,'"') => "\"\"", (Sh,'\'') => "'\\''",
            (Tsv,'\n') => "\\n", (Tsv,'\r') => "\\r", (Tsv,'\t') => "\\t", (Tsv,'\\') => "\\\\",
            (Html,'<') => "&lt;", (Html,'>') => "&gt;", (Html,'&') => "&amp;", (Html,'\'') => "&apos;", (Html,'"') => "&quot;",
            _ => { out.push(c); continue; }
        });
    }
    out.push_str(quote);
}

fn unescape(mut data:&[u8]) -> Option<String> {
    let mut out = Vec::with_capacity(data.len());
    while let Some((&b,s)) = data.split_first() {
        data = s;
        if b == b'%' {
            let hex = s.get(..2)?.iter().try_fold(0, |n,&c| Some(n*16 + (c as char).to_digit(16)? as u8))?;
            out.push(hex); data = &s[2..];
        } else { out.push(b); }
    }
    String::from_utf8(out).ok()
}
