use alloc::vec::Vec;
use crate::{font::Fonts, Mode};

#[derive(Clone, Copy)]
pub struct Letter {
    pub x: f64, pub end: f64, pub y: f64, pub em: f64, pub c: char, pub font: u8, pub space: bool,
}
impl Letter {
    fn top(&self, fonts: &Fonts) -> f64 { self.y - fonts.list[self.font as usize].ascent * self.em }
    fn bottom(&self, fonts: &Fonts) -> f64 { self.y + fonts.list[self.font as usize].descent * self.em }
}
#[inline]
fn put(out: &mut Vec<u8>, c: char) {
    if c.is_ascii() { out.push(c as u8); } else { out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()); }
}
fn raw(letters: &[Letter], out: &mut Vec<u8>) -> Option<()> {
    put(out, letters[0].c);
    for pair in letters.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if (b.y - a.y).abs() >= a.em * 0.5 { out.push(b'\n'); }
        else {
            let gap = (b.x - a.end).abs();
            if (gap - a.em * 0.2).abs() < 1e-9 && gap != a.em * 0.2 { return None; }
            if gap > a.em * 0.2 { out.push(b' '); }
        }
        put(out, b.c);
    }
    Some(())
}

struct Line {
    x: f64, end: f64, y: f64, em: f64, top: f64, bottom: f64,
    from: usize, len: usize, col: usize, block: usize,
}
impl Line {
    fn gather(&mut self, letters: &[Letter], cells: &mut Vec<(f64, char)>) -> Option<()> {
        let row = &letters[self.from..self.from+self.len];
        let em = self.em;
        self.from = cells.len();
        let mut least = em;
        let mut single = true;
        for pair in row.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let gap = b.x - a.end;
            if gap <= em * 0.1 && !a.space { single = false; break; }
            least = least.min(gap);
        }
        let threshold = if single { (least.max(0.) * 1.3).min(0.4 * em) } else { 0.1 * em };
        for pair in row.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let gap = b.x - a.end;
            if gap < -em * 0.2 || b.end <= a.end || (b.em - em).abs() > em * 0.01 { return None; }
            let split = gap > threshold || single && gap > 0. && gap == threshold || !single && a.space && gap > em * 0.03;
            cells.push(((a.x + if split { a.end } else { b.x }) * 0.5, a.c));
            if split { cells.push(((a.end + b.x) * 0.5, ' ')); }
        }
        let last = row.last()?;
        cells.push(((last.x + last.end) * 0.5, last.c));
        self.len = cells.len() - self.from;
        Some(())
    }
}
struct Block { x: f64, end: f64, start: f64, y: f64, em: f64, lines: Vec<usize>, col: usize, width: usize }
struct Text { cells: Vec<(f64, char)>, lines: Vec<Line>, blocks: Vec<Block> }
impl Text {
    fn add(&mut self, from: usize, row: &[Letter], fonts: &Fonts) -> Option<()> {
        let (first, last) = (row.first()?, row.last()?);
        let (x, end, y, em) = (first.x, last.end, first.y, first.em);
        let len = row.len();
        let idx = self.lines.len();
        if idx >= 2048 { return None; }
        self.lines.push(Line { x, end, y, em, top: first.top(fonts), bottom: first.bottom(fonts), from, len, col: 0, block: 0 });
        let mut b = Block { x, end, start: y, y, em, col: 0, width: 0, lines: Vec::new() };
        let mut i = 0;
        while i < self.blocks.len() {
            let prev = &self.blocks[i];
            let height = prev.em.max(em);
            let dy = y - prev.y;
            if dy <= height * 1.5 + 1e-8 && (prev.em - em).abs() <= height * 0.05 &&
                b.x < prev.end && b.end > prev.x {
                if (em - prev.em).abs() > 0.001 ||
                    x != prev.x && dy != height * 1.5 && (dy - height * 1.5).abs() < 1e-8 { return None; }
                let prev = self.blocks.swap_remove(i);
                b.start = b.start.min(prev.start);
                b.x = b.x.min(prev.x);
                b.end = b.end.max(prev.end);
                if b.lines.is_empty() { b.lines = prev.lines; } else { b.lines.extend(prev.lines); }
            } else { i += 1; }
        }
        b.lines.push(idx);
        self.blocks.push(b);
        (self.blocks.len() <= 512).then_some(())
    }
    fn collect(letters: &mut [Letter], fonts: &Fonts) -> Option<Self> {
        let mut text = Self { cells: Vec::with_capacity(letters.len() + letters.len() / 3), lines: Vec::new(), blocks: Vec::new() };
        letters.sort_unstable_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
        let mut rows = Vec::new();
        let mut i = 0;
        while i < letters.len() {
            let (base, em) = (letters[i].y, letters[i].em);
            let mut j = i + 1;
            while j < letters.len() && letters[j].y - base < 0.01 { j += 1; }
            if let Some(next) = letters.get(j) {
                if next.y - base <= em.max(next.em) * 0.5 ||
                    next.em != em && next.x != letters[i].x && next.top(fonts) < letters[i].bottom(fonts) { return None; }
            }
            let line = &mut letters[i..j];
            if line.last()?.y != base {
                line.sort_unstable_by(|a, b| a.x.total_cmp(&b.x));
                for a in line { a.y = base; }
            }
            rows.push(i..j);
            i = j;
        }
        for (idx, range) in rows.iter().enumerate() {
            let row = &letters[range.clone()];
            let mut start = 0;
            for j in 1..row.len() {
                let (a, b) = (&row[j-1], &row[j]);
                if b.x < a.end + 0.7 * a.em { continue; }
                // A repeated gutter separates columns at a smaller gap than isolated words.
                if b.x < a.end + a.em {
                    let mid = (a.end + b.x) * 0.5;
                    let aligned = |r: &core::ops::Range<usize>| {
                        let other = &letters[r.clone()];
                        let k = other.partition_point(|l| l.x < mid);
                        k != 0 && k < other.len() && other[k-1].end < mid && other[k].x >= other[k-1].end + a.em * 0.7 &&
                            (other[0].y - a.y).abs() <= a.em * 4.5
                    };
                    if rows[..idx].iter().rev().take(3).take_while(|r| aligned(r)).count() +
                        rows[idx+1..].iter().take(3).take_while(|r| aligned(r)).count() < 3 { continue; }
                }
                text.add(range.start + start, &row[start..j], fonts)?;
                start = j;
            }
            text.add(range.start + start, &row[start..], fonts)?;
        }
        // A staggered column can leave too little room for a continuous gutter.
        text.blocks.sort_unstable_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.start.total_cmp(&b.start)));
        let mut i = 0;
        while i < text.blocks.len() {
            let mut j = i + 1;
            while j < text.blocks.len() {
                let (a, b) = (&text.blocks[i], &text.blocks[j]);
                if b.x >= a.end + a.em { break; }
                if a.em != b.em { j += 1; continue; }
                if a.y < b.start || b.y < a.start {
                    // The grouping of disconnected lines that widen into a neighbouring block is ambiguous.
                    if b.x < a.end && (a.start - b.y).max(b.start - a.y) <= a.em * 1.5 { return None; }
                    j += 1;
                    continue;
                }
                if b.start <= a.start && b.y > a.y { return None; }
                if b.x >= a.end + 0.7 * a.em && b.lines.iter().filter(|&&id| text.lines[id].x < a.end + a.em).take(4).count() == 4 {
                    j += 1;
                    continue;
                }
                let b = text.blocks.remove(j);
                let a = &mut text.blocks[i];
                a.end = a.end.max(b.end);
                a.start = a.start.min(b.start);
                a.y = a.y.max(b.y);
                a.lines.extend(b.lines);
            }
            i += 1;
        }
        for (id, block) in text.blocks.iter_mut().enumerate() {
            for i in block.lines.drain(..) { text.lines[i].block = id; }
        }
        let mut ambiguous = false;
        text.lines.dedup_by(|b, a| {
            if a.y != b.y || a.block != b.block { return false; }
            if b.x >= a.end + 1.5 * a.em { ambiguous = true; }
            a.len += b.len;
            a.end = b.end;
            true
        });
        if ambiguous { return None; }
        for (i, line) in text.lines.iter_mut().enumerate() {
            line.gather(letters, &mut text.cells)?;
            text.blocks[line.block].lines.push(i);
        }
        Some(text)
    }
    fn columns(&mut self) {
        for j in 0..self.blocks.len() {
            let (previous, current) = self.blocks.split_at_mut(j);
            let b = &mut current[0];
            for p in previous {
                let n = if b.x > p.end { p.width + 3 } else { ((b.x - p.x) / (p.end - p.x) * p.width as f64) as usize };
                b.col = b.col.max(p.col + n);
            }
            b.lines.sort_unstable_by(|&a, &b| self.lines[a].x.total_cmp(&self.lines[b].x));
            let mut i = 0;
            while i < b.lines.len() {
                let x = self.lines[b.lines[i]].x;
                let mut col = b.col;
                for &id in &b.lines[..i] {
                    let l = &self.lines[id];
                    let n = if x >= l.end { l.len + 1 } else { self.cells[l.from..l.from+l.len].partition_point(|p| p.0 <= x) };
                    col = col.max(l.col + n);
                }
                while i < b.lines.len() && self.lines[b.lines[i]].x == x {
                    let l = &mut self.lines[b.lines[i]];
                    l.col = col;
                    b.width = b.width.max(col - b.col + l.len);
                    i += 1;
                }
            }
        }
    }
    fn layout(&mut self, out: &mut Vec<u8>) -> Option<()> {
        self.columns();
        let (mut col, mut y, mut em) = (0, self.lines.first()?.y, 1.);
        for line in &self.lines {
            if line.y != y {
                let n = (((line.y - y) / em) as usize).clamp(1, 5);
                out.resize(out.len() + n, b'\n');
                col = 0;
            }
            if line.col < col || line.col > 8192 { return None; }
            out.resize(out.len() + line.col - col, b' ');
            self.print(line, out);
            (col, y, em) = (line.col + line.len, line.y, line.em);
        }
        out.push(b'\n');
        Some(())
    }
    fn print(&self, line: &Line, out: &mut Vec<u8>) {
        for &(_, c) in &self.cells[line.from..line.from+line.len] { put(out, c); }
    }
    fn reading_order(&mut self, out: &mut Vec<u8>) -> Option<()> {
        for b in &mut self.blocks { b.lines.sort_unstable(); }
        self.blocks.sort_unstable_by_key(|b| b.lines[0]);
        let rows: Vec<_> = self.blocks.chunk_by(|a, b| a.start == b.start).collect();
        let mut order = Vec::with_capacity(self.blocks.len());
        let mut j = 0;
        while j < rows.len() {
            let row = rows[j];
            let y = row[0].y;
            if row.iter().any(|b| b.y != y) || rows.get(j+1).is_some_and(|next| next[0].start <= y) { return None; }
            if row.len() == 1 {
                order.push((&row[0], false));
                j += 1;
                continue;
            }
            let mut k = j + 1;
            while k < rows.len() && rows[k].len() > 1 {
                // Rectangular tables with one block per cell read across. Reject ambiguous grids.
                if rows[k].len() != row.len() || row.iter().zip(rows[k]).any(|(a, b)| a.lines.len() != 1 ||
                    b.lines.len() != 1 || (a.x - b.x).abs() > 0.01) { return None; }
                k += 1;
            }
            if k > j + 1 {
                for r in &rows[j..k] {
                    for (i, b) in r.iter().enumerate() { order.push((b, i != 0 || r[0].start != row[0].start)); }
                }
                if let Some(footer) = rows.get(k) {
                    if footer[0].start - rows[k-1][0].y < 4.0 * row[0].em { return None; }
                    order.push((&footer[0], true));
                    k += 1;
                }
            } else {
                let next = rows.get(k).map(|r| &r[0]);
                let mut follow = None;
                if let Some(n) = next {
                    if k + 1 < rows.len() && (n.x >= row[0].end || n.end <= row.last()?.x ||
                        rows[k+1..].iter().any(|r| r.len() > 1)) { return None; }
                    let mut hits = row.iter().enumerate().filter(|(_, b)| n.end > b.x && n.x < b.end);
                    let first = hits.next().map(|(i, _)| i);
                    if hits.next().is_none() {
                        if first.is_none() && n.start - y < 4.0 * row[0].em { return None; }
                        follow = first;
                    } else if n.start - y < 4.0 * row[0].em && (n.x > row[0].x || n.end < row.last()?.end) { return None; }
                }
                for (i, b) in row.iter().enumerate() {
                    order.push((b, i != 0));
                    if follow == Some(i) { order.push((next?, false)); }
                }
                if let Some(n) = next {
                    if follow.is_none() { order.push((n, true)); }
                    k += 1;
                }
            }
            j = k;
        }
        let mut prev: Option<&Line> = None;
        for (block, split) in order {
            for &i in &block.lines {
                let line = &self.lines[i];
                if let Some(p) = prev {
                    if !split && i == block.lines[0] && line.top < p.bottom && (self.blocks.len() > 2 || block.x < p.x || block.end > p.end) { return None; }
                    if i == block.lines[0] && (split || line.top - p.bottom > 2.5 * p.em || line.em > p.em) {
                        out.extend(b"\n\n");
                    } else if let Some(n) = [b"-".as_slice(), "‐".as_bytes(), "﹣".as_bytes(), "－".as_bytes(), "\u{ad}".as_bytes()]
                        .iter().find(|s| out.ends_with(s)).map(|s| s.len()) {
                        out.truncate(out.len() - n);
                    } else { out.push(b'\n'); }
                }
                self.print(line, out);
                prev = Some(line);
            }
        }
        out.extend(b"\n\n");
        Some(())
    }
}

pub fn render(mode: Mode, letters: &mut [Letter], fonts: &Fonts, out: &mut Vec<u8>) -> Option<()> {
    if letters.is_empty() { return Some(()); }
    out.reserve(letters.len());
    match mode {
        Mode::Raw => raw(letters, out),
        Mode::Text => Text::collect(letters, fonts)?.reading_order(out),
        Mode::Layout => Text::collect(letters, fonts)?.layout(out),
    }
}
