use super::*;

#[derive(Default)]
pub struct Print {
    pub indent: Option<i8>,
    pub sort: bool,
    pub ascii: bool,
    pub color: bool,
    pub stdout: bool,
}

fn float(n: f64, out: &mut String) {
    if n.is_nan() { return out.push_str("null"); }
    let n = n.clamp(-f64::MAX, f64::MAX);
    if n == 0. && n.is_sign_negative() { return out.push_str("-0"); }
    if n.abs() < 1e16 && n == n as i64 as f64 { let _ = write!(out, "{}", n as i64); }
    else {
        let start = out.len();
        if (1e-4..1e32).contains(&n.abs()) {
            let _ = write!(out, "{n}");
            let s = &out[start..];
            if let Some(point) = s.find('.') {
                let places = (s.len()-point-1) as i32;
                let bits = n.abs().to_bits();
                let twos = (bits >> 52) as i32 - 1075 + bits.trailing_zeros() as i32;
                if twos + places == -1 && bits & 0xfffffffffffff != 0 && s.as_bytes().last().unwrap() & 1 != 0 {
                    let last = out.pop().unwrap();
                    out.push((last as u8-1) as char);
                }
                return;
            }
            if !s.ends_with("0000000000000000") { return; }
            out.truncate(start);
        }
        let _ = write!(out, "{n:e}");
        let i = start + out[start..].rfind('e').unwrap() + 1;
        if n.abs() >= 1. { out.insert(i,'+'); }
        else if out.len() == i + 2 { out.insert(i+1,'0'); }
    }
}

fn quote(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    let mut start = 0;
    let mut i = 0;
    while i < s.len() {
        let b = s.as_bytes()[i];
        if b >= 32 && b != b'"' && b != b'\\' && b != 127 && (!ascii || b < 128) { i += 1; continue; }
        out.push_str(&s[start..i]);
        match b {
            b'"' => out.push_str("\\\""), b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"), b'\t' => out.push_str("\\t"), b'\r' => out.push_str("\\r"),
            8 => out.push_str("\\b"), 12 => out.push_str("\\f"),
            _ => {
                let c = s[i..].chars().next().unwrap();
                for u in c.encode_utf16(&mut [0;2]) { let _ = write!(out, "\\u{u:04x}"); }
                i += c.len_utf8() - 1;
            }
        }
        i += 1; start = i;
    }
    out.push_str(&s[start..]); out.push('"');
}

pub fn flush(out: &mut String) {
    if let Err(e) = sys::write_all(1,out.as_bytes()) {
        let _ = sys::write_all(2, &[b"jq: error: writing output failed: ".as_slice(), &sys::strerr(e), b"\n"].concat());
        cli::exit(2);
    }
    out.clear();
}

impl Print {
    fn line(&self, out: &mut String, depth: usize) {
        if let Some(n) = self.indent {
            out.push('\n');
            let tab = if n < 0 { "\t" } else { &"       "[..n as usize] };
            for _ in 0..depth { out.push_str(tab); }
        }
    }
    pub fn dump(&self, v: &V, out: &mut String, depth: usize) {
        const RESET: &str = "\x1b[0m";
        const GROUP: &str = "\x1b[1;39m";
        if self.color {
            out.push_str(match v { V::Null => "\x1b[0;90m", V::Str(_) => "\x1b[0;32m", V::Obj(_) | V::Array(_) => GROUP, _ => "\x1b[0;39m" });
        }
        match v {
            V::Null => out.push_str("null"),
            V::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            V::Int(n) => { let _ = write!(out,"{n}"); }
            V::Num(n) => float(*n,out),
            V::Dec(d) => d.print(out),
            V::Str(s) => quote(out,s,self.ascii),
            V::Array(_) | V::Obj(_) => {
                let object = matches!(v,V::Obj(_));
                out.push(if object { '{' } else { '[' });
                let mut first = true;
                let mut entry = |key: Option<&str>, val: &V| {
                    if !first {
                        if self.color { out.push_str(GROUP); }
                        out.push(',');
                    }
                    first = false;
                    if self.color { out.push_str(RESET); }
                    self.line(out,depth+1);
                    if let Some(key) = key {
                        if self.color { out.push_str("\x1b[1;34m"); }
                        quote(out,key,self.ascii);
                        if self.color { out.push_str(RESET); out.push_str(GROUP); }
                        out.push(':');
                        if self.color { out.push_str(RESET); }
                        if self.indent.is_some() { out.push(' '); }
                    }
                    self.dump(val,out,depth+1);
                };
                match v {
                    V::Array(a) => for x in a.iter() { entry(None,x); },
                    V::Obj(o) if self.sort => for (k,x) in o.sorted() { entry(Some(k),x); },
                    V::Obj(o) => for (k,x) in &o.items { entry(Some(k),x); },
                    _ => unreachable!(),
                }
                if !first {
                    self.line(out,depth);
                    if self.color { out.push_str(GROUP); }
                }
                out.push(if object { '}' } else { ']' });
            }
        }
        if self.color { out.push_str(RESET); }
        if self.stdout && out.len() >= 65536 { flush(out); }
    }
}
