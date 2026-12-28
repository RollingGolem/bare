use super::*;
use compare::{header, Stats};
use Layout::*;

pub const MISSING: &[u8] = b"\\ No newline at end of file\n";
impl Out {
    pub fn range(&mut self, lo: usize, hi: usize, sep: u8) {
        self.num(lo + usize::from(lo != hi), 0);
        if hi > lo + 1 { self.put(&[sep]); self.num(hi, 0); }
    }
    fn unified(&mut self, lo: usize, hi: usize) {
        self.num(lo + usize::from(lo != hi), 0);
        if hi != lo + 1 { self.put(b","); self.num(hi - lo, 0); }
    }
    pub fn spaces(&mut self, mut n: usize) {
        const PAD: [u8; 256] = [b' '; 256];
        while n > PAD.len() { self.put(&PAD); n -= PAD.len(); }
        self.put(&PAD[..n]);
    }
}
impl Diff {
    pub fn render(&mut self, out: &mut Out, names: [&[u8]; 2], st: &Stats, f: [&Lines; 2], changes: &[Change]) {
        match self.style {
            Unified | Context => {
                self.headers(out, names, st);
                let mut first = 0;
                let mut heading = (0, None);
                while first < changes.len() {
                    let mut last = first;
                    while let Some(next) = changes.get(last + 1) {
                        let gap = next.lo[0] - changes[last].hi[0];
                        if if next.ignore { gap >= self.context } else { gap > 2 * self.context } { break; }
                        last += 1;
                    }
                    let group = &changes[first..=last];
                    if group.iter().any(|e| !e.ignore) {
                        let lo = changes[first].lo.map(|v| v.saturating_sub(self.context));
                        let hi = core::array::from_fn(|k| f[k].len().min(changes[last].hi[k] + self.context));
                        if let Some(re) = &mut self.heading {
                            if let Some(i) = (heading.0..lo[0]).rev().find(|&i| { let s = f[0].raw(i); re.find(&s[..s.len() - 1], 0).is_some() }) { heading.1 = Some(i); }
                            heading.0 = lo[0];
                        }
                        self.hunk(out, f, group, lo, hi, heading.1);
                    }
                    first = last + 1;
                }
            }
            Side | Format => {
                let mut pos = [0, 0];
                for e in changes.iter().filter(|e| !e.ignore) {
                    self.block(out, f, pos, e.lo, true);
                    self.block(out, f, e.lo, e.hi, false);
                    pos = e.hi;
                }
                self.block(out, f, pos, f.map(Lines::len), true);
            }
            Ed => for e in changes.iter().rev().filter(|e| !e.ignore) { self.edit(out, f, *e); },
            _ => for e in changes.iter().filter(|e| !e.ignore) { self.edit(out, f, *e); },
        }
    }

    fn block(&self, o: &mut Out, f: [&Lines; 2], lo: [usize; 2], hi: [usize; 2], common: bool) {
        if lo == hi { return; }
        if self.style == Side { self.side(o, f, lo, hi, common); }
        else { self.format(o, f, lo, hi, common); }
    }

    fn headers(&self, o: &mut Out, names: [&[u8]; 2], st: &Stats) {
        for k in 0..2 {
            o.put(&self.color[3]);
            o.put(if self.style == Context && k == 0 { b"*** " } else if self.style == Unified && k == 1 { b"+++ " } else { b"--- " });
            if let Some(label) = self.labels.get(k) { o.put(label); }
            else {
                o.put(&header(names[k]));
                let (sec, ns) = if names[k] == b"-" {
                    let t = sys::now(0); (t.sec, t.nsec)
                } else { st[k].map_or((0, 0), |s| (s.mtime, s.mtimensec)) };
                let t = bare::time::local(sec);
                if self.style == Context && !locale::cur(2).utf8 && !locale::cur(2).iso {
                    bare::time::strftime(b"\t%a %b %e %T %Y", &t, false, &mut o.0);
                } else {
                    let off = t.gmtoff.unsigned_abs() / 60;
                    o.put(format!("\t{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{ns:09} {}{:02}{:02}", t.year + 1900, t.mon + 1, t.mday,
                        t.hour, t.min, t.sec, if t.gmtoff < 0 { '-' } else { '+' }, off / 60, off % 60).as_bytes());
                }
            }
            o.put(&self.color[4]); o.put(b"\n");
        }
    }

    fn hunk(&self, o: &mut Out, f: [&Lines; 2], group: &[Change], lo: [usize; 2], hi: [usize; 2], heading: Option<usize>) {
        if self.style == Unified {
            o.put(&self.color[2]); o.put(b"@@ -"); o.unified(f[0].base + lo[0], f[0].base + hi[0]);
            o.put(b" +"); o.unified(f[1].base + lo[1], f[1].base + hi[1]); o.put(b" @@"); o.put(&self.color[4]);
        } else { o.put(b"***************"); }
        if let Some(i) = heading {
            let s = f[0].body(i);
            o.put(b" "); o.put(trim(&s[..s.len().min(40)]));
        }
        o.put(b"\n");
        if self.style == Unified {
            let mut at = lo[0];
            for e in group {
                for i in at..e.lo[0] { self.line(o, f[0].raw(i), b' ', 2); }
                for k in 0..2 { for i in e.lo[k]..e.hi[k] { self.line(o, f[k].raw(i), b"-+"[k], k); } }
                at = e.hi[0];
            }
            for i in at..hi[0] { self.line(o, f[0].raw(i), b' ', 2); }
        } else {
            for k in 0..2 {
                o.put(&self.color[2]); o.put(if k == 0 { b"*** " } else { b"--- " });
                o.range(f[k].base + lo[k], f[k].base + hi[k], b',');
                o.put(if k == 0 { b" ****" } else { b" ----" }); o.put(&self.color[4]); o.put(b"\n");
                if !group.iter().any(|e| e.len(k) != 0) { continue; }
                let mut at = lo[k];
                for e in group {
                    for i in at..e.lo[k] { self.line(o, f[k].raw(i), b' ', k); }
                    let mark = if e.len(1 - k) == 0 { b"-+"[k] } else { b'!' };
                    for i in e.lo[k]..e.hi[k] { self.line(o, f[k].raw(i), mark, k); }
                    at = e.hi[k];
                }
                for i in at..hi[k] { self.line(o, f[k].raw(i), b' ', k); }
            }
        }
    }

    fn line(&self, o: &mut Out, raw: &[u8], mark: u8, color: usize) {
        let blank = self.suppress && raw == b"\n";
        let mut prefix = [mark, if self.initial { b'\t' } else { b' ' }];
        let n = if blank { usize::from(mark != b' ') } else if self.style != Unified { 2 }
            else if mark == b' ' { prefix[0] = prefix[1]; 1 } else { 1 + self.initial as usize };
        if color < 2 { o.put(&self.color[color]); }
        o.put(&prefix[..n]);
        let s = engine::body(raw);
        self.text_line(o, s, if self.style == Unified { b"" } else { &prefix[..n] });
        if color < 2 { o.put(&self.color[4]); }
        o.put(b"\n");
        if s.len() == raw.len() { o.put(MISSING); }
    }

    pub fn text_line(&self, o: &mut Out, s: &[u8], prefix: &[u8]) {
        if !self.expand { o.put(s); return; }
        let mut i = 0;
        let mut col = 0usize;
        while i < s.len() {
            let n = engine::printable(&s[i..]);
            if n != 0 { o.put(&s[i..i + n]); col += n; i += n; continue; }
            let (c, n) = engine::decode(s, i, locale::cur(0).utf8);
            match c {
                9 => { let n = self.rules.tab - col % self.rules.tab; o.spaces(n); col += n; }
                13 => { o.put(b"\r"); if i + 1 < s.len() { o.put(prefix); } col = 0; }
                8 => if col != 0 { o.put(b"\x08"); col -= 1; },
                _ => { o.put(&s[i..i + n]); if c >= 32 && c != 127 { col += engine::width(c); } }
            }
            i += n;
        }
    }

    fn edit(&self, o: &mut Out, f: [&Lines; 2], e: Change) {
        let (lo, hi) = (f[0].base + e.lo[0], f[0].base + e.hi[0]);
        let op = e.op();
        match self.style {
            Normal => {
                o.put(&self.color[2]); o.range(lo, hi, b','); o.put(&[op]);
                o.range(f[1].base + e.lo[1], f[1].base + e.hi[1], b','); o.put(&self.color[4]); o.put(b"\n");
                for k in 0..2 {
                    if k == 1 && op == b'c' { o.put(b"---\n"); }
                    for i in e.lo[k]..e.hi[k] { self.line(o, f[k].raw(i), b"<>"[k], k); }
                }
                return;
            }
            Ed => { o.range(lo, hi, b','); o.put(&[op, b'\n']); }
            Forward => { o.put(&[op]); o.range(lo, hi, b' '); o.put(b"\n"); }
            Rcs => {
                for k in 0..2 {
                    if e.len(k) == 0 { continue; }
                    o.put(&[b"da"[k]]); o.num(if k == 0 { lo + 1 } else { hi }, 0);
                    o.put(b" "); o.num(e.len(k), 0); o.put(b"\n");
                }
            }
            _ => unreachable!(),
        }
        if e.len(1) == 0 { return; }
        for i in e.lo[1]..e.hi[1] {
            let s = f[1].raw(i);
            if self.style == Ed && s == b".\n" {
                o.put(b"..\n.\ns/.//\n");
                if i + 1 == e.hi[1] { return; }
                o.put(b"a\n");
            } else { self.text_line(o, s, b""); }
        }
        if self.style != Rcs { o.put(b".\n"); }
    }
}
