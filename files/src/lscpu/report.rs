use super::*;
use data::Machine;
use Col::*;

fn cpu_set(ids: &[usize], hex: bool) -> Bytes {
    if hex {
        let mut buf = vec![0; ids.last().copied().unwrap_or(0) / 4 + 1];
        for &id in ids { buf[id / 4] |= 1 << (id % 4); }
        for n in &mut buf { *n = b"0123456789abcdef"[*n as usize]; }
        buf.reverse();
        return buf;
    }
    let mut out = vec![];
    let mut i = 0;
    while i < ids.len() {
        if i > 0 { out.push(b','); }
        out.extend(digits(ids[i] as u64, &mut [0; 20]));
        if i + 2 < ids.len() {
            let step = ids[i + 1] - ids[i];
            if ids[i + 2] - ids[i + 1] == step {
                i += 2;
                while i + 1 < ids.len() && ids[i + 1] - ids[i] == step { i += 1; }
                out.push(b'-');
                out.extend(digits(ids[i] as u64, &mut [0; 20]));
                if step != 1 { out.push(b':'); out.extend(digits(step as u64, &mut [0; 20])); }
            }
        }
        i += 1;
    }
    out
}

fn size(bytes: usize, o: &Opt) -> Bytes {
    if bytes == 0 { return vec![]; }
    if o.bytes { return decimal(bytes); }
    let power = bytes.ilog2() / 10;
    let unit = 1usize << (power * 10);
    let tenths = ((bytes as u128 * 10 + unit as u128 / 2) / unit as u128) as usize;
    let mut s = decimal(tenths / 10);
    if tenths % 10 != 0 { s.extend([b'.', b'0' + (tenths % 10) as u8]); }
    if o.summary() { s.push(b' '); }
    s.push(b"BKMGTPE"[power as usize]);
    if o.summary() && power > 0 { s.extend(b"iB"); }
    s
}

fn percent(current: f32, max: f32) -> Bytes {
    if current == 0. || max == 0. { return vec![]; }
    let mut s = fixed((current * 100. / max) as f64, 0);
    s.push(b'%');
    s
}
fn mhz(n: f32) -> Bytes { fixed(n as f64, 4) }
fn bool_text(value: Option<bool>, short: bool) -> Bytes {
    match (value, short) {
        (Some(true), true) => b"Y".to_vec(), (Some(false), true) => b"N".to_vec(),
        (Some(true), false) => b"yes".to_vec(), (Some(false), false) => b"no".to_vec(), _ => vec![],
    }
}

impl Machine<'_> {
    pub(super) fn render(&self, o: &Opt, out: &mut Bytes) {
        match o.mode { 0 => self.summary(o), b'C' => self.cache_table(o), _ => self.cpu_table(o) }.print(o, out);
    }
    fn cache_table(&self, o: &Opt) -> Table {
        let cols = o.finish(vec![Name, Size, Total, Ways, Type, Level, Sets, Line, Coherency]);
        let mut t = Table::new(o, b"caches", cols);
        let count = |n| if n == 0 { vec![] } else { decimal(n) };
        for c in &self.caches {
            let cells = t.cols.iter().map(|col| match col {
                Name => c.name.clone(), Type => c.kind.clone(), Level => decimal(c.level),
                Total => size(c.total, o), Size => size(c.one, o), Ways => count(c.ways),
                Allocation => c.allocation.clone(), Write => c.write.clone(), Line => count(c.line),
                Sets => count(c.sets), Coherency => count(c.coherency), _ => vec![],
            }).collect();
            t.push(0, cells);
        }
        t
    }
    fn cpu_table(&self, o: &Opt) -> Table {
        let mut cols = vec![Cpu];
        if o.parse() { cols.extend([Core, Socket, Node, Cache]); }
        else {
            if !self.nodes.is_empty() { cols.push(Node); }
            for (k, col) in [Core, Socket, Book, Drawer].into_iter().enumerate().rev() {
                if self.models.first().is_some_and(|m| m.counts[k] != 0) { cols.push(col); }
            }
            if !self.caches.is_empty() { cols.push(Cache); }
            if self.online.is_some() { cols.push(Online); }
            for (yes, col) in self.extra.into_iter().zip([Configured, Polarization, Address]) { if yes { cols.push(col); } }
            if self.models.first().is_some_and(|m| m.freq) { cols.extend([Max, Min, Mhz]); }
        }
        let mut cols = o.finish(cols);
        if o.legacy() && self.caches.is_empty() { cols.retain(|&c| c != Cache); }
        let mut t = Table::new(o, b"cpus", cols);
        let sep = if o.legacy() { b',' } else { b':' };
        if !self.caches.is_empty() {
            for (col, h) in t.cols.iter().zip(&mut t.headers) {
                if *col == Cache { *h = self.caches.iter().map(|c| c.name.as_slice()).collect::<Vec<_>>().join(&sep); }
            }
        }
        for (i, p) in self.cpus.iter().enumerate() {
            if !p.present || matches!((p.online, o.filter), (Some(true), b'c') | (Some(false), b'b')) { continue; }
            let mut cells = Vec::with_capacity(t.cols.len());
            for &col in &t.cols {
                let mut s = if let Some(model) = self.models.get(p.model) {
                    match col {
                        Cpu => decimal(p.id),
                        Core | Socket | Book | Drawer => {
                            let k = match col { Core => 0, Socket => 1, Book => 2, _ => 3 };
                            p.location[k].map(decimal).unwrap_or_else(|| if o.physical { b"-".to_vec() } else { vec![] })
                        }
                        Node => p.node.map(decimal).unwrap_or_default(),
                        Cache => {
                            let mut ids = vec![];
                            for id in self.caches.iter().filter_map(|c| c.shared[i]) {
                                if !ids.is_empty() { ids.push(sep); }
                                ids.extend(digits(id as u64, &mut [0; 20]));
                            }
                            ids
                        }
                        Online => bool_text(p.online, o.parse() || o.json),
                        Configured => bool_text(p.configured, o.parse() || o.json),
                        Address => p.address.map(decimal).unwrap_or_default(),
                        Polarization => {
                            let values: &[Arg] = if o.parse() { &[b"U", b"H", b"VL", b"VM", b"VH"] }
                                else { &[b"", b"horizontal", b"vert-low", b"vert-medium", b"vert-high"] };
                            values[p.polarization].to_vec()
                        }
                        Microcode => model.code.to_vec(),
                        Mhz | Min | Max => {
                            let n = p.freq[match col { Mhz => 0, Max => 1, _ => 2 }];
                            if n == 0. { vec![] } else { mhz(n) }
                        }
                        Bogo => p.bogo.or(model.bogo).map(|n| fixed(n as f64, 2)).unwrap_or_default(),
                        Scaling => percent(p.freq[0], p.freq[1]),
                        Model => model.name.to_vec(),
                        _ => vec![],
                    }
                } else { vec![] };
                if s.is_empty() && !o.parse() {
                    // A missing value changes the JSON type of the entire column to text.
                    t.text |= 1 << cells.len();
                    s.push(b'-');
                }
                cells.push(s);
            }
            t.push(0, cells);
        }
        t
    }

    fn summary(&self, o: &Opt) -> Table {
        let mut t = Table::new(o, b"lscpu", vec![Field, Data]);
        let mut add = |depth: usize, key: &[u8], value: &[u8]| {
            let mut label = key.to_vec();
            label.push(b':');
            t.push(if o.tree { depth } else { 0 }, vec![label, value.to_vec()]);
        };
        let mut uts = [[0; 65]; 6];
        unsafe { sys::uname(&mut uts); }
        add(0, b"Architecture", &uts[4][..rt::memchr(&uts[4], 0).unwrap_or(65)]);
        let first = self.models.first();
        let flag = |s: &[u8]| first.is_some_and(|m| m.flags.split(|c| c.is_ascii_whitespace()).any(|f| f == s));
        if flag(b"lm") { add(1, b"CPU op-mode(s)", b"32-bit, 64-bit"); }
        if let Some(m) = first.filter(|m| !m.sizes.is_empty()) { add(1, b"Address sizes", m.sizes); }
        add(1, b"Byte Order", if self.big { b"Big Endian" } else { b"Little Endian" });
        let count = self.present.as_ref().map_or(0, Vec::len);
        add(0, b"CPU(s)", &decimal(count));
        if let Some(ids) = &self.online {
            add(1, if o.hex { b"On-line CPU(s) mask" } else { b"On-line CPU(s) list" }, &cpu_set(ids, o.hex));
            if ids.len() != count {
                let offline = self.cpus.iter().filter(|p| p.present && self.present.is_some() && p.online == Some(false)).map(|p| p.id).collect::<Vec<_>>();
                add(1, if o.hex { b"Off-line CPU(s) mask" } else { b"Off-line CPU(s) list" }, &cpu_set(&offline, o.hex));
            }
        }
        let vendor = first.filter(|m| !m.vendor.is_empty());
        if let Some(m) = vendor { add(0, b"Vendor ID", m.vendor); }
        let d = vendor.is_some() as usize + 1;
        for (i, m) in self.models.iter().enumerate() {
            add(d-1, b"Model name", if m.name.is_empty() { b"-" } else { m.name });
            if !m.family.is_empty() { add(d, b"CPU family", m.family); }
            if !m.model.is_empty() { add(d, b"Model", m.model); }
            let [cores, sockets, books, drawers] = m.counts;
            add(d, b"Thread(s) per core", &decimal(m.threads));
            add(d, b"Core(s) per socket", &decimal(cores.checked_div(sockets).unwrap_or(0)));
            if books != 0 {
                add(d, b"Socket(s) per book", &decimal(sockets / books));
                if drawers != 0 {
                    add(d, b"Book(s) per drawer", &decimal(books / drawers));
                    add(d, b"Drawer(s)", &decimal(drawers));
                } else { add(d, b"Book(s)", &decimal(books)); }
            } else { add(d, b"Socket(s)", &decimal(sockets)); }
            if !m.stepping.is_empty() { add(d, b"Stepping", m.stepping); }
            if !m.code.is_empty() { add(d, b"Microcode version", m.code); }
            if let Some(enabled) = self.boost.filter(|_| i == 0) {
                add(d, b"Frequency boost", if enabled { b"enabled" } else { b"disabled" });
            }
            if m.total != 0. { add(d, b"CPU(s) scaling MHz", &percent(m.current, m.total)); }
            if m.freq {
                add(d, b"CPU max MHz", &mhz(m.max));
                add(d, b"CPU min MHz", &mhz(if m.min == 0. { -1. } else { m.min }));
            }
            if let Some(v) = m.bogo { add(d, b"BogoMIPS", &fixed(v as f64, 2)); }
            if let Some(v) = self.dispatch.filter(|_| i == 0) {
                add(d, b"Dispatching mode", match v { 0 => b"horizontal", 1 => b"vertical", _ => b"(null)" });
            }
            if !m.flags.is_empty() { add(d, b"Flags", m.flags); }
        }
        let virt: Arg = if flag(b"svm") { b"AMD-V" } else if flag(b"vmx") { b"VT-x" } else { b"" };
        if o.tree && (!virt.is_empty() || self.guest.is_some()) { add(0, b"Virtualization features", b""); }
        if !virt.is_empty() { add(1, b"Virtualization", virt); }
        if let Some((vendor, kind)) = self.guest {
            add(1, b"Hypervisor vendor", vendor);
            add(1, b"Virtualization type", kind);
        }
        if o.tree && self.caches.iter().any(|c| c.total != 0) { add(0, b"Caches (sum of all)", b""); }
        for c in self.caches.iter().filter(|c| c.total != 0) {
            let mut value = size(c.total, o);
            let n = c.ids.len();
            value.extend(b" (");
            value.extend(decimal(n));
            value.extend(if n == 1 { b" instance)".as_slice() } else { b" instances)" });
            let mut name = c.name.clone();
            if !o.tree { name.extend(b" cache"); }
            add(1, &name, &value);
        }
        if !self.nodes.is_empty() {
            if o.tree { add(0, b"NUMA", b""); }
            add(1, b"NUMA node(s)", &decimal(self.nodes.len()));
            for (n, ids) in &self.nodes { add(1, format!("NUMA node{n} CPU(s)").as_bytes(), &cpu_set(ids, o.hex)); }
        }
        if o.tree && !self.vulnerabilities.is_empty() { add(0, b"Vulnerabilities", b""); }
        for (key, value) in &self.vulnerabilities {
            if o.tree { add(1, key, value); } else { add(0, &[b"Vulnerability ".as_slice(), key].concat(), value); }
        }
        t
    }
}
