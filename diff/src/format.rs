// The group and line languages shared by -D and the --*-format options.
use super::*;

impl Diff {
    pub fn format(&self, o: &mut Out, files: [&Lines; 2], lo: [usize; 2], hi: [usize; 2], common: bool) {
        let group = Change { lo, hi, ignore: false };
        let old = self.group[0].as_deref().or(self.group[3].as_deref()).unwrap_or(b"%<");
        let new = self.group[1].as_deref().or(self.group[3].as_deref()).unwrap_or(b"%>");
        if common { self.group_format(o, files, group, self.group[2].as_deref().unwrap_or(b"%=")); }
        else if group.len(0) == 0 { self.group_format(o, files, group, new); }
        else if group.len(1) == 0 { self.group_format(o, files, group, old); }
        else if let Some(s) = &self.group[3] { self.group_format(o, files, group, s); }
        else { self.group_format(o, files, group, old); self.group_format(o, files, group, new); }
    }

    fn group_format(&self, o: &mut Out, files: [&Lines; 2], g: Change, mut s: &[u8]) {
        let mut stack = vec![];
        let mut show = true;
        while let Some((&c, tail)) = s.split_first() {
            s = tail;
            if let Some(&mut (parent, yes, ref mut second)) = stack.last_mut() {
                if !*second && c == b':' { show = parent && !yes; *second = true; continue; }
                if *second && c == b')' { show = parent; stack.pop(); continue; }
            }
            if c == b'%' {
                if let Some((yes, tail)) = condition(s, g) {
                    stack.push((show, yes, false)); show &= yes;
                    s = tail; continue;
                }
                if let Some(k) = s.first().and_then(|c| b"<>=".iter().position(|b| c == b)) {
                    if show {
                        let side = k % 2;
                        self.line_format(o, files[side], g.lo[side], g.hi[side], k);
                    }
                    s = &s[1..]; continue;
                }
                if let Some(n) = conversion(s, show.then_some(&mut *o), |c| value(c, g)) { s = &s[n..]; continue; }
            }
            if show { o.put(&[c]); }
        }
    }

    fn line_format(&self, o: &mut Out, f: &Lines, lo: usize, hi: usize, kind: usize) {
        let fmt = self.line[kind].unwrap_or(b"%l\n");
        if fmt.is_empty() || lo == hi { return; }
        if !self.expand && matches!(fmt, b"%L" | b"%l\n") {
            let data = f.range(lo, hi);
            o.put(data);
            if fmt == b"%l\n" && !data.ends_with(b"\n") { o.put(b"\n"); }
            return;
        }
        for i in lo..hi {
            let mut s = fmt;
            while let Some(j) = rt::memchr(s, b'%') {
                o.put(&s[..j]); s = &s[j + 1..];
                match s.first() {
                    Some(b'l' | b'L') => {
                        self.text_line(o, if s[0] == b'l' { f.body(i) } else { f.raw(i) }, b"");
                        s = &s[1..];
                    }
                    _ => if let Some(n) = conversion(s, Some(o), |c| (c == b'n').then_some(f.base + i + 1)) { s = &s[n..]; }
                         else { o.put(b"%"); }
                }
            }
            o.put(s);
        }
    }
}

fn value(c: u8, g: Change) -> Option<usize> {
    let k = c.is_ascii_uppercase() as usize;
    Some(match c.to_ascii_lowercase() {
        b'e' => g.lo[k], b'f' => g.lo[k] + 1, b'l' => g.hi[k], b'm' => g.hi[k] + 1, b'n' => g.len(k), _ => return None,
    })
}
fn decimal(s: &[u8], i: &mut usize) -> usize {
    let mut n = 0usize;
    while let Some(c @ b'0'..=b'9') = s.get(*i) { n = n.saturating_mul(10).saturating_add((c - b'0') as usize); *i += 1; }
    n
}
fn condition(s: &[u8], g: Change) -> Option<(bool, &[u8])> {
    if !s.starts_with(b"(") { return None; }
    let mut i = 1;
    let operand = |i: &mut usize| {
        let &c = s.get(*i)?;
        if c.is_ascii_digit() { Some(decimal(s, i)) } else { *i += 1; value(c, g) }
    };
    let a = operand(&mut i)?;
    if s.get(i) != Some(&b'=') { return None; }
    i += 1;
    let b = operand(&mut i)?;
    if s.get(i) != Some(&b'?') { return None; }
    Some((a == b, &s[i + 1..]))
}

// Returns the number of bytes consumed after a percent sign.
fn conversion(s: &[u8], o: Option<&mut Out>, get: impl FnOnce(u8) -> Option<usize>) -> Option<usize> {
    if s.starts_with(b"%") { if let Some(o) = o { o.put(b"%"); } return Some(1); }
    if s.starts_with(b"c'") {
        let mut i = 2;
        let c = match *s.get(i)? {
            b'\\' => {
                i += 1;
                let mut c = 0u8;
                while let Some(b @ b'0'..=b'7') = s.get(i) { c = c.wrapping_mul(8) + (b - b'0'); i += 1; }
                if !(4..=6).contains(&i) { return None; }
                c
            }
            b'\'' => return None,
            c => { i += 1; c }
        };
        if s.get(i) != Some(&b'\'') { return None; }
        if let Some(o) = o { o.put(&[c]); }
        return Some(i + 1);
    }
    let (mut left, mut zero, mut i) = (false, false, 0);
    while let Some(&c @ (b'-' | b'0' | b'\'')) = s.get(i) { left |= c == b'-'; zero |= c == b'0'; i += 1; }
    let width = decimal(s, &mut i);
    let prec = if s.get(i) == Some(&b'.') { i += 1; zero = false; decimal(s, &mut i) } else { 1 };
    let base = match *s.get(i)? { b'd' => 10, b'o' => 8, b'x' | b'X' => 16, _ => return None };
    let mut v = get(*s.get(i + 1)?)?;
    if width.max(prec) > i32::MAX as usize { return Some(i + 2); }
    if let Some(o) = o {
        let alphabet = if s[i] == b'X' { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
        let mut digits = [0; 24];
        let mut start = digits.len();
        while v > 0 { start -= 1; digits[start] = alphabet[v % base]; v /= base; }
        let n = digits.len() - start;
        let pad = width.saturating_sub(n.max(prec));
        if !left && !zero { o.spaces(pad); }
        let mut zeros = prec.saturating_sub(n) + if zero && !left { pad } else { 0 };
        while zeros > 0 { let n = zeros.min(128); o.put(&[b'0'; 128][..n]); zeros -= n; }
        o.put(&digits[start..]);
        if left { o.spaces(pad); }
    }
    Some(i + 2)
}
