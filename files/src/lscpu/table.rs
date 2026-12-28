use super::*;
use bare::locale;
use Col::*;

// The same column descriptions drive selection, --list-columns and terminal tooltips.
macro_rules! columns {
    ($($group:ident { $($col:ident: $name:literal, $desc:literal;)* })*) => {
        #[derive(Clone, Copy, PartialEq)]
        pub(super) enum Col { $($($col,)*)* Field, Data, Holder, Kind, Description }
        $(const $group: &[Col] = &[$($col,)*];)*
        impl Col {
            fn info(self) -> (Arg, Arg) {
                match self {
                    $($($col => ($name, $desc),)*)*
                    Field => (b"field", b""), Data => (b"data", b""), Holder => (b"holder", b""),
                    Kind => (b"type", b""), Description => (b"description", b""),
                }
            }
        }
    }
}
columns! {
    CPUS {
        Bogo: b"BOGOMIPS", b"crude measurement of CPU speed";
        Cpu: b"CPU", b"logical CPU number";
        Core: b"CORE", b"logical core number";
        Socket: b"SOCKET", b"logical socket number";
        Cluster: b"CLUSTER", b"logical cluster number";
        Node: b"NODE", b"logical NUMA node number";
        Book: b"BOOK", b"logical book number";
        Drawer: b"DRAWER", b"logical drawer number";
        Cache: b"CACHE", b"shows how caches are shared between CPUs";
        Polarization: b"POLARIZATION", b"CPU dispatching mode on virtual hardware";
        Address: b"ADDRESS", b"physical address of a CPU";
        Configured: b"CONFIGURED", b"shows if the hypervisor has allocated the CPU";
        Online: b"ONLINE", b"shows if Linux currently makes use of the CPU";
        Microcode: b"MICROCODE", b"shows the loaded CPU microcode version";
        Mhz: b"MHZ", b"shows the current MHz of the CPU";
        Scaling: b"SCALMHZ%", b"shows scaling percentage of the CPU frequency";
        Max: b"MAXMHZ", b"shows the maximum MHz of the CPU";
        Min: b"MINMHZ", b"shows the minimum MHz of the CPU";
        Model: b"MODELNAME", b"shows CPU model name";
    }
    CACHES {
        Total: b"ALL-SIZE", b"size of all system caches";
        Level: b"LEVEL", b"cache level";
        Name: b"NAME", b"cache name";
        Size: b"ONE-SIZE", b"size of one cache";
        Type: b"TYPE", b"cache type";
        Ways: b"WAYS", b"ways of associativity";
        Allocation: b"ALLOC-POLICY", b"allocation policy";
        Write: b"WRITE-POLICY", b"write policy";
        Line: b"PHY-LINE", b"number of physical cache lines per cache tag";
        Sets: b"SETS", b"number of sets in the cache (lines in a set have the same cache index)";
        Coherency: b"COHERENCY-SIZE", b"minimum amount of data in bytes transferred from memory to cache";
    }
}

impl Col {
    fn number(self) -> bool {
        matches!(self, Bogo | Cpu | Core | Socket | Cluster | Node | Book | Mhz | Max | Min | Level | Ways | Line | Sets | Coherency)
    }
    fn right(self) -> bool { self.number() || matches!(self, Drawer | Online | Scaling | Total | Size | Holder) }
    fn heading(self, o: &Opt) -> Bytes {
        let mut s = self.info().0.to_vec();
        if o.parse() && !matches!(self, Bogo | Cpu | Drawer | Scaling | Cache) { s[1..].make_ascii_lowercase(); }
        s
    }
}

impl Opt {
    pub(super) fn defaults(&self) -> bool { !self.all && self.list.is_none_or(|s| s.starts_with(b"+")) }
    pub(super) fn select(&mut self) {
        let cols = if self.mode == b'C' { CACHES } else { CPUS };
        if self.all && self.list.is_none_or(|s| s.starts_with(b"+")) { self.cols.extend(cols); }
        let Some(list) = self.list else { return };
        let mut more = list.strip_prefix(b"+").unwrap_or(list);
        loop {
            let end = rt::memchr(more, b',').filter(|n| *n + 1 < more.len()).unwrap_or(more.len());
            if end == 0 || self.cols.len() == CPUS.len() { cli::exit(1); }
            let Some(&col) = cols.iter().find(|c| c.info().0.eq_ignore_ascii_case(&more[..end])) else {
                die(1, &[b"unknown column: ", more]);
            };
            self.cols.push(col);
            if end == more.len() { break; }
            more = &more[end + 1..];
        }
    }
    pub(super) fn finish(&self, mut defaults: Vec<Col>) -> Vec<Col> {
        if !self.defaults() { defaults.clear(); }
        defaults.extend(&self.cols);
        if defaults.len() > CPUS.len() { cli::exit(1); }
        defaults
    }
}

pub(super) fn columns(o: &Opt) -> Bytes {
    let mut out = vec![];
    for (title, name, cols) in [(b"-e or -p".as_slice(), b"lscpu-columns".as_slice(), CPUS), (b"-C", b"lscpu-caches-columns", CACHES)] {
        if !out.is_empty() { out.push(b'\n'); }
        out.extend(b"Available output columns for ");
        out.extend(title);
        out.extend(b":\n");
        let mut t = Table::new(o, name, vec![Holder, Kind, Description]);
        for &col in cols {
            let (name, desc) = col.info();
            t.push(0, vec![name.to_vec(), if col.number() { b"<integer>".to_vec() } else { b"<string>".to_vec() }, desc.to_vec()]);
        }
        t.print(o, &mut out);
    }
    out
}

struct Row { depth: usize, cells: Vec<Bytes> }
pub(super) struct Table {
    name: Arg,
    pub(super) cols: Vec<Col>,
    pub(super) headers: Vec<Bytes>,
    rows: Vec<Row>,
    pub(super) text: u32,
}
impl Table {
    pub(super) fn new(o: &Opt, name: Arg, cols: Vec<Col>) -> Self {
        let headers = cols.iter().map(|c| c.heading(o)).collect();
        Self { name, cols, headers, rows: vec![], text: 0 }
    }
    pub(super) fn push(&mut self, depth: usize, cells: Vec<Bytes>) { self.rows.push(Row { depth, cells }); }
    pub(super) fn print(mut self, o: &Opt, out: &mut Bytes) {
        let summary = self.cols.first() == Some(&Field);
        let help = self.cols.first() == Some(&Holder);
        if o.parse() && !help {
            out.extend(b"# The following is the parsable format, which can be fed to other\n# programs. Each different item in every column has an unique ID\n# starting usually from zero.\n# ");
            for row in core::iter::once(&self.headers).chain(self.rows.iter().map(|r| &r.cells)) {
                for (i, v) in row.iter().enumerate() {
                    if i > 0 { out.push(b','); }
                    if o.legacy() && self.cols[i] == Cache { out.push(b','); }
                    out.extend(v);
                }
                out.push(b'\n');
            }
        } else if o.json && (help || !o.raw) {
            for key in &mut self.headers { key.make_ascii_lowercase(); }
            Json::new(out).table(&self);
        } else if !self.rows.is_empty() {
            let head = !summary && !help;
            if head { self.rows.insert(0, Row { depth: 0, cells: core::mem::take(&mut self.headers) }); }
            let mut widths = vec![0; self.cols.len()];
            if !o.raw {
                for row in &mut self.rows {
                    for (i, cell) in row.cells.iter_mut().enumerate() {
                        if self.cols[i] == Data && o.width != 0 { continue; }
                        clean(cell);
                        widths[i] = widths[i].max(width(cell) + if i == 0 { 2 * row.depth } else { 0 });
                    }
                }
            }
            for (r, row) in self.rows.iter().enumerate() {
                let indent = 2 * row.depth;
                spaces(out, indent);
                for (i, s) in row.cells.iter().enumerate() {
                    if i > 0 { out.push(b' '); }
                    if o.raw { raw(out, s); continue; }
                    let col = self.cols[i];
                    if col == Data && o.width != 0 { wrap(out, s, widths[0] + 1, o.width); continue; }
                    let pad = widths[i] - width(s) - if i == 0 { indent } else { 0 };
                    if col.right() && !s.is_empty() { spaces(out, pad); }
                    let tooltip = head && r == 0 && o.annotate;
                    if tooltip { out.extend(b"\x1b]8;;"); out.extend(col.info().1); out.extend(b"\x1b\\"); }
                    out.extend(s);
                    if tooltip { out.extend(b"\x1b]8;;\x1b\\"); }
                    if (!col.right() || s.is_empty()) && i + 1 < self.cols.len() { spaces(out, pad); }
                }
                out.push(b'\n');
            }
        }
    }
}

fn spaces(out: &mut Bytes, n: usize) { out.resize(out.len() + n, b' '); }
fn width(s: &[u8]) -> usize {
    if s.is_ascii() { return s.len(); }
    let (mut i, mut n) = (0, 0);
    while i < s.len() {
        let (c, len) = locale::decode(s, i, true);
        n += locale::width(c);
        i += len;
    }
    n
}
fn wrap(out: &mut Bytes, s: &[u8], indent: usize, width: usize) {
    let room = width.saturating_sub(indent).max(1);
    let (mut i, mut col) = (0, 0);
    while i < s.len() {
        let (c, n) = locale::decode(s, i, locale::cur(0).utf8);
        if col == room { out.push(b'\n'); spaces(out, indent); col = 0; }
        if unsafe_char(s, i, c, n) {
            let k = (room - col).min(4);
            escape(out, s[i]);
            out.truncate(out.len() - 4 + k);
            col += k;
            i += if k == 4 { 1 } else { k };
            if k < 4 && i == s.len() { out.push(b'\n'); spaces(out, indent); }
        } else {
            let w = locale::width(c);
            if col != 0 && col + w > room { out.push(b'\n'); spaces(out, indent); col = 0; }
            if w > room { break; }
            out.extend(&s[i..i + n]);
            col += w;
            i += n;
        }
    }
}

const HEX: &[u8] = b"0123456789abcdef";
fn escape(out: &mut Bytes, b: u8) { out.extend([b'\\', b'x', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]); }
fn raw(out: &mut Bytes, s: &[u8]) {
    for &b in s { if b == b'\\' || !b.is_ascii_graphic() { escape(out, b); } else { out.push(b); } }
}
fn unsafe_char(s: &[u8], i: usize, c: u32, n: usize) -> bool {
    c < 32 || (127..160).contains(&c) || n == 1 && c >= 128 || c == 92 && s.get(i + 1) == Some(&b'x')
}
fn clean(s: &mut Bytes) {
    if s.iter().all(|&b| (32..127).contains(&b) && b != b'\\') { return; }
    let mut result = vec![];
    let mut i = 0;
    while i < s.len() {
        let (c, n) = locale::decode(s, i, locale::cur(0).utf8);
        if unsafe_char(s, i, c, n) {
            for &b in &s[i..i + n] { escape(&mut result, b); }
        } else { result.extend(&s[i..i + n]); }
        i += n;
    }
    *s = result;
}

struct Json<'a> { out: &'a mut Bytes, pretty: bool, lines: bool }
impl<'a> Json<'a> {
    fn new(out: &'a mut Bytes) -> Self {
        let style = rt::getenv(b"LIBSMARTCOLS_JSON").unwrap_or_default();
        Self { out, pretty: !matches!(style, b"lines" | b"compact"), lines: style == b"lines" }
    }
    fn indent(&mut self, n: usize) {
        if self.pretty { self.out.push(b'\n'); spaces(self.out, n * 3); }
    }
    fn string(&mut self, s: &[u8]) {
        self.out.push(b'"');
        for &b in s {
            match b {
                b'\\' | b'"' => self.out.extend([b'\\', b]),
                b'\n' => self.out.extend(b"\\n"),
                b'\r' => self.out.extend(b"\\r"),
                b'\t' => self.out.extend(b"\\t"),
                8 => self.out.extend(b"\\b"),
                12 => self.out.extend(b"\\f"),
                0..=31 => self.out.extend([b'\\', b'u', b'0', b'0', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]),
                _ => self.out.push(b),
            }
        }
        self.out.push(b'"');
    }
    fn key(&mut self, name: &[u8]) {
        self.string(name);
        self.out.push(b':');
        if self.pretty { self.out.push(b' '); }
    }
    fn table(&mut self, t: &Table) {
        if !self.lines { self.out.push(b'{'); self.indent(1); self.key(t.name); self.out.push(b'['); }
        self.rows(t, &mut 0, 0);
        if !self.lines {
            if !self.pretty { self.out.push(b'\n'); }
            self.indent(1);
            self.out.push(b']');
            self.indent(0);
            self.out.extend(b"}\n");
        }
    }
    fn rows(&mut self, t: &Table, at: &mut usize, depth: usize) {
        let level = 2 * (depth + 1);
        if self.pretty && t.rows.is_empty() { self.out.push(b'\n'); } else { self.indent(level); }
        let start = *at;
        while let Some(row) = t.rows.get(*at).filter(|r| r.depth == depth) {
            if *at != start && (!self.lines || depth != 0) { self.out.push(b','); }
            if depth == 0 && !self.pretty && !self.lines { self.out.push(b'\n'); }
            self.out.push(b'{');
            for (i, s) in row.cells.iter().enumerate() {
                if i > 0 { self.out.push(b','); }
                self.indent(level + 1);
                self.key(&t.headers[i]);
                let col = t.cols[i];
                if s.is_empty() { self.out.extend(b"null"); }
                else if t.text & (1 << i) != 0 { self.string(s); }
                else if col.number() { self.out.extend(s); }
                else if matches!(col, Online | Configured) { self.out.extend(if s == b"Y" { b"true".as_slice() } else { b"false" }); }
                else { self.string(s); }
            }
            *at += 1;
            if t.rows.get(*at).is_some_and(|r| r.depth > depth) {
                self.out.push(b',');
                self.indent(level + 1);
                if self.lines { self.string(b"children"); } else { self.key(b"children"); }
                self.out.push(b'[');
                self.rows(t, at, depth + 1);
                self.indent(level + 1);
                self.out.push(b']');
            }
            self.indent(level);
            self.out.push(b'}');
            if self.lines && depth == 0 { self.out.push(b'\n'); }
        }
    }
}
