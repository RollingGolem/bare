use super::*;

mod layout;
mod json;
mod tree;

const HIDE: u16 = 1;
const RIGHT: u16 = 2;
const TRUNC: u16 = 4;
const IGNORE: u16 = 8;
const WRAP: u16 = 16;
const TREE: u16 = 32;
const STRICT: u16 = 64;
const LINES: u16 = 128;

#[derive(Default)]
struct Column {
    name: Option<Vec<u8>>,
    flags: u16,
    hint: f64,
    kind: json::Kind,
    color: [Vec<u8>; 2],
    width: usize,
    min: usize,
    sum: usize,
}

fn attributes(mut s: &'static [u8]) -> impl Iterator<Item = &'static [u8]> {
    core::iter::from_fn(move || {
        if s.is_empty() { return None; }
        let mut quoted = false;
        for (i, &b) in s.iter().enumerate() {
            if i != 0 && s[i-1] == b'\\' { continue; }
            if b == b'"' { quoted = !quoted; }
            if b == b',' && !quoted {
                let a = &s[..i];
                s = &s[i+1..];
                return Some(a);
            }
        }
        (!quoted).then(|| core::mem::take(&mut s))
    })
}

impl Column {
    fn has(&self, flag: u16) -> bool { self.flags & flag != 0 }

    fn define(spec: &'static [u8], cfg: &Config) -> Self {
        let mut col = Self::default();
        let mut keys = [None; 2];
        for attr in attributes(spec) {
            let eq = rt::memchr(attr, b'=');
            let (key, val) = match eq {
                Some(k) => (&attr[..k], &attr[k+1..]),
                None => (attr, &b""[..]),
            };
            const FLAGS: &[(&[u8], u16)] = &[(b"trunc", TRUNC), (b"tree", TREE), (b"right", RIGHT),
                (b"noextremes", IGNORE), (b"hidden", HIDE), (b"strictwidth", STRICT),
                (b"wrap", WRAP), (b"wrapnl", LINES), (b"wrapzero", LINES)];
            if key.is_empty() { continue; }
            if let Some(&(_, flag)) = FLAGS.iter().find(|(s, _)| s.starts_with(key)) { col.flags |= flag; continue; }
            if eq.is_none() { continue; }
            let matches = |name: &[u8]| name.starts_with(key);
            if matches(b"name") { col.name = Some(val.to_vec()); }
            else if matches(b"width") {
                let (v, used) = bare::num::parse(val);
                if used == 0 || !(-1085..=960).contains(&v.e) { col.flags = 0; break; }
                col.hint = if v.kind == bare::num::Kind::Nan { f64::NAN }
                    else if !v.neg && (-1022..=0).contains(&v.e) {
                        v.m as f64 * f64::from_bits(((v.e + 1023) as u64) << 52)
                    } else { 0.0 };
            } else if matches(b"json") { col.kind = json::Kind::parse(val); }
            else if cfg.color {
                let i = (key[0] == b'h') as usize;
                if matches(b"color") || matches(b"headercolor") { colors::set(&mut col.color[i], val, None); }
                else if matches(b"colorkey") || matches(b"headercolorkey") { keys[i] = Some(val); }
            }
        }
        for (out, key) in col.color.iter_mut().zip(keys) {
            if let Some(key) = key { colors::set(out, key, Some(&cfg.scheme)); }
        }
        col
    }
}

#[derive(Default)]
pub(super) struct Table {
    cols: Vec<Column>,
    rows: Vec<usize>,
    order: Vec<usize>,
    all: Vec<usize>,
    nodes: Vec<tree::Node>,
    header: bool,
    first: bool,
}

fn list(s: &[u8]) -> impl Iterator<Item=&[u8]> { s.split(|&b| b == b',').filter(|x| !x.is_empty()) }

fn fields(mut s: &[u8], sep: Option<&[u8]>, limit: usize, mut add: impl FnMut(&[u8])) {
    for n in 1..=limit {
        if sep.is_none() {
            while matches!(s.first(), Some(b' ' | b'\t')) { s = &s[1..]; }
            if s.is_empty() { break; }
        }
        if n == limit { add(s); break; }
        let found = match sep {
            None => s.iter().position(|b| matches!(b, b' ' | b'\t')).map(|i| (i, 1)),
            Some([b]) => rt::memchr(s, *b).map(|i| (i, 1)),
            Some(set) if set.is_ascii() => s.iter().position(|b| set.contains(b)).map(|i| (i, 1)),
            Some(set) => {
                let mut i = 0;
                while i < s.len() {
                    let n = glyph(&s[i..]).1.max(1);
                    if rt::memmem(set, &s[i..i+n]).is_some() { break; }
                    i += n;
                }
                (i < s.len()).then(|| (i, glyph(&s[i..]).1.max(1)))
            }
        };
        let Some((i, size)) = found else { add(s); break; };
        add(&s[..i]);
        s = &s[i+size..];
    }
}

impl Table {
    pub fn new(cfg: &Config) -> Self {
        let mut t = Table { first: cfg.first, header: cfg.header, ..Table::default() };
        if let Some(names) = cfg.names {
            for name in list(names) { t.named(name); }
        }
        for &p in &cfg.props { t.cols.push(Column::define(p, cfg)); }
        t
    }

    fn named(&mut self, name: &[u8]) {
        self.cols.push(Column { name: Some(name.to_vec()), ..Column::default() });
    }

    pub fn row(&mut self, cfg: &Config, data: &mut Cells, s: &[u8]) {
        if !s.is_empty() {
            if self.first {
                self.first = false;
                if self.rows.is_empty() { fields(s, cfg.input, usize::MAX, |s| self.named(s)); }
                else { self.header = false; }
                return;
            }
            let start = data.ends.len();
            fields(s, cfg.input, cfg.limit, |field| {
                let j = data.ends.len() - start;
                if j == self.cols.len() {
                    if cfg.json && !list(cfg.hide).any(|x| x == b"-") {
                        let line = self.rows.len() + 2 - self.cols.is_empty() as usize;
                        die(1, &[b"line ", bare::num::digits(line as u64, &mut [0; 20]), b": for JSON the name of the column ",
                            bare::num::digits(j as u64 + 1, &mut [0; 20]), b" is required"]);
                    }
                    self.cols.push(Column::default());
                }
                let w = if cfg.json { 0 } else { width(field, true) };
                let col = &mut self.cols[j];
                col.width = col.width.max(w);
                col.sum += w;
                data.add(field, w);
            });
        }
        self.rows.push(data.ends.len());
    }

    fn field<'a>(&self, data: &'a Cells, r: usize, j: usize) -> Option<(&'a [u8], usize)> {
        let i = if r == 0 { 0 } else { self.rows[r-1] } + j;
        (i < self.rows[r]).then(|| data.get(i))
    }

    fn value<'a>(&self, data: &'a Cells, r: usize, j: usize) -> (&'a [u8], usize) {
        self.field(data, r, j).unwrap_or((b"", 0))
    }

    fn index(&self, key: &[u8]) -> usize {
        let i = if key == b"-1" { self.cols.iter().rposition(|c| !c.has(HIDE)) }
        else if key.iter().all(u8::is_ascii_digit) {
            core::str::from_utf8(key).ok().and_then(|s| s.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)).filter(|&i| i < self.cols.len())
        } else { self.cols.iter().position(|c| c.name.as_deref() == Some(key)) };
        i.unwrap_or_else(|| die(1, &[b"undefined column name '", key, b"'"]))
    }

    fn select(&mut self, spec: &[u8], flag: u16) {
        if spec == b"0" {
            for c in &mut self.cols { c.flags |= flag; }
            return;
        }
        for key in list(spec) {
            if key == b"-" {
                for c in &mut self.cols { if c.name.is_none() { c.flags |= flag; } }
                continue;
            }
            if let Ok(s) = core::str::from_utf8(key) {
                let parse = |x: &str| x.parse::<isize>().ok();
                if let Some((a,b)) = rt::memchr(&key[1..], b'-').map(|i| (&s[..i+1], &s[i+2..])) {
                    if let (Some(a), Some(b)) = (parse(a), parse(b)) {
                        for n in a.max(-(self.cols.len() as isize))..=b.min(self.cols.len() as isize) {
                            if n > 0 { self.cols[n as usize - 1].flags |= flag; }
                            if n < 0 { self.back((-n) as usize, flag); }
                        }
                        continue;
                    }
                }
                if let Some(n) = s.strip_prefix('-').and_then(|s| s.parse::<usize>().ok()) {
                    self.back(n, flag);
                    continue;
                }
            }
            let i = self.index(key);
            self.cols[i].flags |= flag;
        }
    }

    fn back(&mut self, n: usize, flag: u16) {
        if let Some(c) = self.cols.iter_mut().rev().filter(|c| !c.has(HIDE)).nth(n.wrapping_sub(1)) { c.flags |= flag; }
    }

    // Moving an entry after itself detaches its heading. Further moves
    // still refer to its last position, while all data fields stay available.
    fn repeated_order(&mut self) {
        let n = self.cols.len();
        let mut headings: Vec<_> = (0..n).collect();
        let mut pos = headings.clone();
        let mut fields = headings.clone();
        let mut previous = None;
        for &j in &self.order {
            let from = pos[j];
            let dest = previous.map_or(0, |p: usize| pos[p] + 1);
            if from != dest {
                let linked = headings.get(from) == Some(&j);
                if linked { headings.remove(from); }
                let to = dest - (linked && from < dest) as usize;
                if previous.is_none() || to > 0 && headings.get(to-1) == previous.as_ref() { headings.insert(to, j); }
                for (i, &h) in headings.iter().enumerate() { pos[h] = i; }
                let value = fields.remove(from);
                fields.insert(pos[j], value);
            }
            previous = Some(j);
        }
        fields.truncate(headings.len());
        let mut cols = core::mem::take(&mut self.cols);
        self.cols.resize_with(n, Column::default);
        for &f in &fields {
            self.cols[f].width = cols[f].width;
            self.cols[f].sum = cols[f].sum;
        }
        for (&f, h) in fields.iter().zip(headings) {
            let c = &mut self.cols[f];
            *c = Column { width: c.width, sum: c.sum, ..core::mem::take(&mut cols[h]) };
        }
        self.order = fields;
    }

    fn reorder(&mut self, spec: &[u8]) {
        let n = self.cols.len();
        self.order.reserve(n);
        if spec.is_empty() { self.order.extend(0..n); }
        else {
            for key in list(spec).take(n) { self.order.push(self.index(key)); }
            if self.order.windows(2).any(|p| p[0] == p[1]) { self.repeated_order(); }
            else {
                let mut seen = vec![false; n];
                self.order.reverse();
                self.order.retain(|&j| !core::mem::replace(&mut seen[j], true));
                self.order.reverse();
                self.order.extend((0..n).filter(|&j| !seen[j]));
            }
        }
        self.all = self.order.clone();
        self.order.retain(|&i| !self.cols[i].has(HIDE));
    }

    pub fn print(&mut self, cfg: &Config, data: &Cells, status: i32) -> i32 {
        if self.rows.is_empty() { return (status != 0) as i32; }
        for (spec, flag) in [(cfg.hide, HIDE), (cfg.right, RIGHT), (cfg.truncate, TRUNC), (cfg.ignore, IGNORE), (cfg.wrap, WRAP)] {
            self.select(spec, flag);
        }
        if let Some(key) = cfg.tree {
            let j = self.index(key);
            self.cols[j].flags |= TREE;
            let p = self.index(cfg.parent.unwrap());
            let id = self.index(cfg.id.unwrap());
            self.tree(data, id, p);
        }
        if cfg.ignore.is_empty() {
            if let Some(last) = self.cols.iter_mut().rfind(|c| !c.has(HIDE)) { last.flags |= IGNORE; }
        }
        if self.cols.is_empty() { return 1; }
        self.reorder(cfg.order);
        if cfg.json { self.json(cfg, data); } else { self.text(cfg, data); }
        0
    }
}
