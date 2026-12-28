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
        let right = (self.width + 3 + step) / (2 * step) * step;
        let right = if right <= 3 || self.width <= step { self.width } else { right.min(self.width) };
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
            let n = engine::printable(&s[i..]);
            if n != 0 {
                let take = n.min(width.saturating_sub(col));
                if take != 0 { o.put(&s[i..i + take]); printed = col + take; }
                col = col.saturating_add(n);
                i += n;
                continue;
            }
            let (c, n) = engine::decode(s, i, locale::cur(0).utf8);
            match c {
                9 => {
                    let next = col.saturating_add(self.rules.tab - col % self.rules.tab);
                    if self.expand && col <= width {
                        col = next.min(width); o.spaces(col - printed); printed = col;
                    } else {
                        col = next;
                        if col < width { o.put(b"\t"); printed = col; }
                    }
                }
                13 => { o.put(b"\r"); self.pad(o, 0, start); col = 0; printed = 0; }
                8 => if col > 0 {
                    col -= 1;
                    if col < printed { o.put(b"\x08"); printed -= 1; }
                },
                _ => {
                    if c >= 32 && c != 127 { col = col.saturating_add(engine::width(c)); }
                    if col <= width { o.put(&s[i..i + n]); printed = col; }
                }
            }
            i += n;
        }
        printed
    }
}
