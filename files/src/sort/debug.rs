// --debug shows the columns used by each key, then the last-resort comparison if enabled.
use super::*;

impl Sort {
    pub(super) fn warnings(&self) {
        let l = locale_name(b"LC_COLLATE");
        if matches!(l, b"C" | b"POSIX") { say(&[b"text ordering performed using simple byte comparison"]); }
        else { say(&[b"text ordering performed using ", &quoted(l), b" sorting rules"]); }
        let (mut used, mut spans) = (0, 0);
        for (i, k) in self.keys.iter().enumerate() {
            let n = (i + 1).to_string();
            if k.old {
                let (mut old, mut new) = (format!("+{}", k.first), format!("-k {}", k.first + 1));
                if k.last != usize::MAX { old.push_str(&format!(" -{}", k.last)); new.push_str(&format!(",{}", k.last)); }
                say(&[b"obsolescent key ", &quoted(old.as_bytes()), b" used; consider ", &quoted(new.as_bytes()), b" instead"]);
            }
            let f = k.flags;
            used |= f;
            if !self.explicit { continue; }
            if k.last <= k.first {
                say(&[b"key ", n.as_bytes(), b" has zero width and will be ignored"]);
                continue;
            }
            let start = f & BLANK == 0 && (k.skip != 0 || f & (NUMBERS | MONTH) == 0);
            let stop = f & END_BLANK == 0 && k.take != 0;
            if self.tab.is_none() && (start || stop) && (k.last != 1 || k.take == 0) {
                say(&[b"leading blanks are significant in key ", n.as_bytes(), b"; consider also specifying 'b'"]);
            }
            if f & NUMBERS != 0 && k.last > k.first + 1 {
                say(&[b"key ", n.as_bytes(), b" is numeric and spans multiple fields"]);
                spans |= f;
            }
        }
        if used & NUMBERS != 0 {
            let mut decimal = true;
            if let Some(t) = self.tab.filter(|_| spans != 0) {
                let what: &[u8] = match t {
                    b"." => { decimal = false; b"decimal point" }
                    b"," if self.comma && spans & (NUMERIC | HUMAN) != 0 => { decimal = false; b"group separator" }
                    b"-" => b"minus sign", b"+" if spans & GENERAL != 0 => b"plus sign", _ => b"",
                };
                if !what.is_empty() { say(&[b"field separator ", &quoted(t), b" is treated as a ", what, b" in numbers"]); }
            }
            if decimal { say(&[b"numbers use ", &quoted(b"."), b" as a decimal point in this locale"]); }
        }
        let mut ignored = self.global & !used;
        if self.global & DICT != 0 { ignored &= !IGNORE; }
        if ignored & END_BLANK != 0 { ignored |= BLANK; }
        let reverse = ignored & REVERSE != 0 && !self.stable;
        if reverse { ignored &= !REVERSE; }
        let opt = letters(ignored);
        if opt.len() == 1 { say(&[b"option '-", &opt, b"' is ignored"]); }
        else if !opt.is_empty() { say(&[b"options '-", &opt, b"' are ignored"]); }
        if reverse { say(&[b"option '-r' only applies to last-resort comparison"]); }
    }
    pub(super) fn annotate(&self, line: &[u8], out: &mut Vec<u8>) {
        let s = &line[..line.len() - 1];
        out.extend(s.iter().map(|&c| if c == b'\t' { b'>' } else { c }));
        out.push(b'\n');
        let mark = |out: &mut Vec<u8>, i: usize, j: usize| {
            out.resize(out.len() + width(&s[..i], self.utf8), b' ');
            let n = width(&s[i..j.max(i)], self.utf8);
            if n == 0 { out.extend_from_slice(b"^ no match for key"); } else { out.resize(out.len() + n, b'_'); }
            out.push(b'\n');
        };
        for k in &self.keys {
            let r = k.range(s, self);
            let (mut i, mut j) = (r.start, r.end);
            if k.flags & (NUMBERS | MONTH) != 0 {
                i = blanks(&s[..j.max(i)], i, self.utf8);
                let part = &s[i..j.max(i)];
                j = i + if k.flags & GENERAL != 0 { bare::num::parse(part).1 }
                    else if k.flags & MONTH != 0 {
                        if self.utf8 && core::str::from_utf8(part).is_err() { cli::write(out); out.clear(); }
                        (self.month_key(part) != 0) as usize * 3
                    }
                    else { number_len(part, self.comma, k.flags & HUMAN != 0) };
            }
            mark(out, i, j);
        }
        if !self.stable && (self.explicit || self.global & !REVERSE != 0) { mark(out, 0, s.len()); }
    }
}

fn number_len(s: &[u8], comma: bool, human: bool) -> usize {
    let mut i = (s.first() == Some(&b'-')) as usize;
    let start = i;
    while s.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
        if comma && s.get(i) == Some(&b',') && s.get(i + 1).is_some_and(u8::is_ascii_digit) { i += 1; }
    }
    if s.get(i) == Some(&b'.') {
        i += 1;
        while s.get(i).is_some_and(u8::is_ascii_digit) { i += 1; }
    }
    if i == start || i == start + 1 && s[start] == b'.' { return 0; }
    i + (human && i < s.len() && suffix(s[i]) != 0) as usize
}

fn width(s: &[u8], utf8: bool) -> usize {
    let mut i = 0;
    let mut n = 0;
    while i < s.len() {
        let (c, k) = loc::decode(s, i, utf8);
        if (0xdc80..=0xdcff).contains(&c) && s.len() - i <= 3 && core::str::from_utf8(&s[i..]).is_err_and(|e| e.error_len().is_none()) { return n + 1; }
        i += k;
        n += match c {
            9 => 1, 0..=31 | 127 => 0,
            _ if !utf8 || c < 128 => 1,
            _ if !loc::is(8, c) && !loc::is(10, c) => 1,
            _ => loc::width(c),
        };
    }
    n
}
