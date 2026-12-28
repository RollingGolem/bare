use super::*;

// Truncation goes through wide characters. The byte cursor for wrapping
// counts a complete backslash-x escape as one byte, even in literal input.
fn fit<'a>(s: &'a [u8], limit: usize, scratch: &'a mut Vec<u8>) -> (&'a [u8], usize, usize) {
    let (mut start, mut i, mut w) = (0, 0, 0);
    scratch.clear();
    while i < s.len() {
        let (c, n) = glyph(&s[i..]);
        if c == u32::MAX { return (s, 2, s.len()); }
        let bad = !bare::quote::printable(c);
        let k = if bad { 1 } else { locale::width(c) };
        if w + k > limit { break; }
        if bad {
            if !locale::cur(0).utf8 { return (&[], 0, 0); }
            scratch.extend_from_slice(&s[start..i]);
            scratch.extend_from_slice("�".as_bytes());
            start = i + n.max(1);
        }
        w += k;
        i += n.max(1);
    }
    let v = if start == 0 { &s[..i] } else {
        scratch.extend_from_slice(&s[start..i]);
        // Converted text must fit in the original byte buffer.
        let mut end = scratch.len().min(s.len());
        while scratch.get(end).is_some_and(|b| b & 0xc0 == 0x80) { end -= 1; }
        &scratch[..end]
    };
    let mut pos = v.len();
    let mut tail = v;
    while let Some(i) = rt::memmem(tail, b"\\x") {
        tail = &tail[i+2..];
        if tail.len() >= 2 && tail[0].is_ascii_hexdigit() && tail[1].is_ascii_hexdigit() { pos -= 3; }
    }
    (v, w, pos)
}

pub(super) fn split<'a>(s: &'a [u8], sep: &[u8]) -> (&'a [u8], Option<&'a [u8]>) {
    match rt::memmem(s, sep) {
        Some(i) => (&s[..i], Some(&s[i+sep.len()..])),
        None => (s, None),
    }
}

fn widest(s: &[u8], sep: &[u8]) -> usize {
    let mut part = Some(s);
    let mut w = 0;
    while let Some(s) = part {
        let (s, rest) = split(s, sep);
        w = w.max(width(s, true));
        part = rest;
    }
    w
}

struct Rank {
    j: usize,
    mean: f64,
    dev: f64,
}

impl Rank {
    fn score(&self) -> u64 { (self.mean + 3.0 * self.dev).to_bits() }
}

fn deviation(variance: f64) -> f64 {
    use core::arch::x86_64::*;
    unsafe { let v = _mm_set_sd(variance); _mm_cvtsd_f64(_mm_sqrt_sd(v, v)) }
}

impl Table {
    fn size(&mut self, cfg: &Config, data: &Cells) {
        let n = self.rows.len();
        let mut total = self.order.len().saturating_sub(1) * width(cfg.output, true);
        let mut minimum = total;
        let mut hints = false;
        for &j in &self.order {
            if self.cols[j].has(WRAP | LINES) {
                if let Some(sep) = cfg.wrap_sep {
                    let mut max = 0;
                    let mut sum = 0;
                    for r in 0..n {
                        let w = widest(self.value(data, r, j).0, sep);
                        max = max.max(w);
                        sum += w;
                    }
                    let c = &mut self.cols[j];
                    (c.width, c.sum) = (max, sum);
                    c.flags = c.flags & !WRAP | LINES;
                }
            }
            let c = &mut self.cols[j];
            c.min = (c.width > 0) as usize;
            if self.header {
                if let Some(name) = &c.name { c.min = width(name, true).max(1); }
            }
            if cfg.maxout && c.hint < 1.0 {
                let hint = (cfg.width as f64 * c.hint) as usize;
                c.min = c.min.max(hint.saturating_sub((self.order.last() != Some(&j)) as usize));
            }
            if c.width > c.min || c.has(STRICT) && c.hint as usize > c.min { c.width = c.width.max(c.hint as usize); }
            else if !c.has(STRICT) { c.width = c.min; }
            if c.hint.is_nan() { c.hint = cfg.width as f64; }
            hints |= c.hint as usize > c.width || c.width < c.min;
            minimum += c.min;
            total = total.saturating_add(c.width);
        }
        if cfg.width == 0 || self.order.is_empty() { return; }
        if total <= cfg.width && !cfg.maxout && !hints {
            self.extend_last(cfg.width - total);
            return;
        }
        let mut rank: Vec<_> = self.order.iter().map(|&j| {
            let c = &self.cols[j];
            let mean = c.sum as f64 / n as f64;
            let mut sum = 0.0;
            for row in 0..n {
                let node = self.node(row);
                let (s, w) = self.value(data, node.row, j);
                let mut w = cfg.wrap_sep.filter(|_| c.has(LINES)).map_or(w, |sep| widest(s, sep));
                if c.has(TREE) { w += 2 * node.depth; }
                let d = w as f64 - mean;
                sum += d * d;
            }
            let dev = if n < 2 { 0.0 } else { deviation(sum / (n-1) as f64) };
            Rank { j, mean, dev }
        }).collect();
        rank.sort_by_key(Rank::score);
        rank.reverse();
        if total <= cfg.width {
            let mut space = cfg.width - total;
            while space > 0 && hints {
                let before = space;
                let rounds = (space / rank.len()).max(1);
                for r in &rank {
                    let c = &mut self.cols[r.j];
                    let add = (c.hint as usize).saturating_sub(c.width).min(rounds).min(space);
                    c.width += add;
                    space -= add;
                }
                if space == before { break; }
            }
            if cfg.maxout {
                for (i, r) in rank.iter().enumerate() {
                    self.cols[r.j].width += space / rank.len() + (i < space % rank.len()) as usize;
                }
            } else { self.extend_last(space); }
            return;
        }
        if cfg.maxout {
            for &j in &self.order {
                let c = &mut self.cols[j];
                if minimum > cfg.width { c.min = c.min.saturating_sub(1); minimum -= 1; }
            }
        }
        let mut left = total - cfg.width;
        let depth = self.nodes.iter().map(|node| node.depth * 2).max().unwrap_or(0);
        // First remove outliers, then share any remaining reduction in rank order.
        for phase in 0..5 {
            for (i, r) in rank.iter().enumerate() {
                let c = &mut self.cols[r.j];
                if !c.has(WRAP | TRUNC | IGNORE) || r.dev < 1.0 || c.has(TREE) && left + cfg.width <= depth { continue; }
                let stage = if i == 0 { 0 }
                    else if c.has(IGNORE) { if r.dev * 2.0 > r.mean { 1 } else { 2 } }
                    else if c.hint > 0.0 && c.hint < 1.0 && c.width > (cfg.width as f64 * c.hint) as usize {
                        if r.dev * 2.0 > r.mean { 3 } else { 4 }
                    } else { continue; };
                if stage != phase { continue; }
                let take = c.width.saturating_sub(c.min.max((r.mean + r.dev) as usize)).min(left);
                c.width -= take;
                left -= take;
            }
        }
        for first in [true, false] {
            while left > 0 {
                let before = left;
                let rounds = ((left.saturating_sub(depth)) / (rank.len() + 2)).max(1);
                for (i, r) in rank.iter().enumerate() {
                    let c = &mut self.cols[r.j];
                    if c.width == 0 || !c.has(WRAP | TRUNC | IGNORE) || first && r.dev * 2.2 < r.mean { continue; }
                    if c.has(TREE) && left + cfg.width <= depth { continue; }
                    if c.width < c.min { left += c.min - c.width; c.width = c.min; }
                    let take = (rounds * if i == 0 { 3 } else { 1 }).min(left).min(c.width - c.min);
                    c.width -= take;
                    left -= take;
                    if take > 0 && c.width == 0 { c.flags |= HIDE; }
                    if left == 0 { break; }
                }
                if before == left { break; }
            }
        }
        self.order.retain(|&j| !self.cols[j].has(HIDE));
    }

    fn extend_last(&mut self, space: usize) {
        if self.all.len() != self.cols.len() || self.all.last() != self.order.last() { return; }
        let last = &mut self.cols[*self.order.last().unwrap()];
        if !last.has(RIGHT) { last.width += space; }
    }

    pub(super) fn text(&mut self, cfg: &Config, data: &Cells) {
        self.size(cfg, data);
        let mut out = vec![];
        let mut extra: Vec<Option<(&[u8], usize)>> = vec![None; self.cols.len()];
        let mut scratch = vec![];
        let mut prefix = vec![];
        let mut lines = 0;
        let mut levels = vec![];
        for i in 0..self.rows.len() {
            let node = self.node(i);
            let r = node.row;
            levels.truncate(node.depth.saturating_sub(1));
            if node.depth != 0 { levels.push(node.last); }
            let mut header = self.header && (i == 0 || cfg.repeat && lines >= cfg.height);
            if header { lines = 0; }
            let mut continuation = false;
            loop {
                let mut more = false;
                for (k, &j) in self.order.iter().enumerate() {
                    if k != 0 { out.extend_from_slice(cfg.output); }
                    let c = &self.cols[j];
                    let last = k+1 == self.order.len() && !cfg.maxout;
                    let pending = extra[j].is_some();
                    if continuation && c.width == 0 && pending {
                        extra.fill(None);
                        more = false;
                        break;
                    }
                    let (s, mut w) = if header {
                        let s = c.name.as_deref().unwrap_or_default();
                        (s, width(s, true))
                    } else if continuation {
                        extra[j].take().unwrap_or((&[], 0))
                    } else { self.value(data, r, j) };
                    let field_width = w;
                    let empty = continuation && !pending;
                    let child = empty && self.node(i+1).depth > node.depth;
                    let branch = c.has(TREE) && !header && (!levels.is_empty() || child);
                    prefix.clear();
                    if branch {
                        tree::prefix(&mut prefix, &levels, empty);
                        if child { tree::prefix(&mut prefix, &[false], true); }
                        w += 2 * (node.depth + child as usize);
                    }
                    let mut print_prefix = branch;
                    let rendered;
                    if let Some(sep) = cfg.wrap_sep.filter(|_| !header && c.has(LINES)) {
                        let (head, tail) = split(s, sep);
                        rendered = head;
                        extra[j] = tail.map(|v| (v, 0));
                        w = width(head, true);
                    } else if !empty && w > c.width && c.has(WRAP | TRUNC) {
                        let indent = w - field_width;
                        print_prefix = branch && indent <= c.width;
                        let (field, limit) = if indent > c.width { (prefix.as_slice(), c.width) } else { (s, c.width - indent) };
                        let (text, taken, mut pos) = fit(field, limit, &mut scratch);
                        if print_prefix { pos += prefix.len(); }
                        if !header && pos > 0 && pos <= s.len() && !c.has(TRUNC) {
                            let rest = &s[pos..];
                            let remaining = if !branch && text == &s[..pos] { w.saturating_sub(taken) }
                                else if rest.first().is_some_and(|b| b & 0xc0 == 0x80) { 2 }
                                else if s[..pos].contains(&27) { width(rest, true) }
                                else { field_width.saturating_sub(width(&s[..pos], true)) };
                            extra[j] = Some((rest, remaining));
                        }
                        if continuation && pos == 0 && !locale::cur(0).utf8 { rendered = s; }
                        else { rendered = text; w = taken + if print_prefix { indent } else { 0 }; }
                    } else { rendered = s; }
                    let s = rendered;
                    more |= extra[j].is_some();
                    let color = &c.color[(header && !c.color[1].is_empty()) as usize];
                    out.extend_from_slice(color);
                    let right = c.has(RIGHT) && (branch || !s.is_empty()) && !continuation;
                    let spaces = c.width.saturating_sub(w);
                    if right { pad(&mut out, spaces, b' '); }
                    if print_prefix { out.extend_from_slice(&prefix); }
                    out.extend_from_slice(s);
                    if !right && !last { pad(&mut out, spaces, b' '); }
                    if !color.is_empty() { out.extend_from_slice(b"\x1b[0m"); }
                    if w > c.width && !last && !right && !continuation {
                        out.push(b'\n');
                        lines += (!header) as usize;
                        for (k, &p) in self.all.iter().enumerate() {
                            let col = &self.cols[p];
                            if k != 0 { out.extend_from_slice(cfg.output); }
                            let mut w = if col.has(HIDE) { 0 } else { col.width };
                            if col.has(TREE) && !header {
                                tree::prefix(&mut out, &levels, true);
                                w = w.saturating_sub(2 * node.depth);
                                if self.node(i+1).depth > node.depth {
                                    tree::prefix(&mut out, &[false], true);
                                    w = w.saturating_sub(2);
                                }
                            }
                            pad(&mut out, w, b' ');
                            if p == j { break; }
                        }
                    }
                }
                out.push(b'\n');
                if out.len() >= 128 << 10 { flush(&mut out, false); }
                if header { header = false; continue; }
                lines += 1;
                if !more { break; }
                continuation = true;
            }
        }
        write(&out, false);
    }
}
