use super::*;

impl Diff {
    pub fn side(&self, o: &mut Out, f: [&Lines; 2], lo: [usize; 2], hi: [usize; 2], common: bool) {
        if common && self.skip { return; }
        let (n, m) = (hi[0] - lo[0], hi[1] - lo[1]);
        if self.assist {
            o.put(if common { b"i" } else { b"c" }); o.num(n, 0); o.put(b","); o.num(m, 0); o.put(b"\n");
        }
        let m = if common && self.left { 0 } else { m };
        let step = if self.expand { 1 } else { self.rules.tab };
        let right = if self.width <= step { self.width } else { ((self.width + 3 + step) / (2 * step) * step).min(self.width) };
        let half = right.saturating_sub(3).min(self.width - right);
        let mid = (right + half - 1) / 2;
        for i in 0..n.max(m) {
            let a = if i < n { f[0].raw(lo[0] + i) } else { b"" };
            let b = if i < m { f[1].raw(lo[1] + i) } else { b"" };
            let (a_nl, b_nl) = (a.ends_with(b"\n"), b.ends_with(b"\n"));
            let mark = if a.is_empty() { if common { b')' } else { b'>' } }
                else if b.is_empty() { if common { b'(' } else { b'<' } }
                else if common { 0 } else if a_nl == b_nl { b'|' } else if a_nl { b'/' } else { b'\\' };
            if mark == b'<' || mark == b'>' { o.put(&self.color[usize::from(mark == b'>')]); }
            let mut col = self.column(o, engine::body(a), 0, half);
            if mark != 0 {
                self.pad(o, col, mid); o.put(&[mark]); col = mid + 1;
            }
            if !engine::body(b).is_empty() {
                self.pad(o, col, right);
                self.column(o, engine::body(b), right, half);
            }
            if a_nl || b_nl { o.put(b"\n"); }
            if mark == b'<' || mark == b'>' { o.put(&self.color[4]); }
        }
    }

    fn pad(&self, o: &mut Out, mut col: usize, to: usize) {
        if !self.expand {
            while col < to {
                let next = col + self.rules.tab - col % self.rules.tab;
                if next > to { break; }
                o.put(b"\t"); col = next;
            }
        }
        o.spaces(to.saturating_sub(col));
    }

    fn column(&self, o: &mut Out, s: &[u8], start: usize, width: usize) -> usize {
        let (mut i, mut col, mut printed) = (0, 0usize, 0);
        while i < s.len() {
            let (c, n) = locale::decode(s, i, locale::cur(0).utf8);
            match c {
                9 => {
                    col += self.rules.tab - col % self.rules.tab;
                    if self.expand { o.spaces(col.min(width).saturating_sub(printed)); printed = col.min(width); }
                    else if col <= width { o.put(b"\t"); printed = col; }
                }
                13 => { o.put(b"\r"); self.pad(o, 0, start); col = 0; printed = 0; }
                8 => if col > 0 {
                    col -= 1;
                    if col < printed { o.put(b"\x08"); printed -= 1; }
                },
                _ => {
                    if c >= 32 && c != 127 { col += engine::width(c); }
                    if col <= width { o.put(&s[i..i + n]); printed = col; }
                }
            }
            i += n;
        }
        printed
    }
}
