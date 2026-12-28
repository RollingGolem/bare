use super::*;
use crate::Buf;

const MAX_CPUS: usize = 1 << 20;

struct Dir(i32);
impl Drop for Dir { fn drop(&mut self) { unsafe { sys::close(self.0); } } }
impl Dir {
    fn open(fd: i32, path: &[u8], flags: i32) -> Result<Self, i32> {
        let p = sys::cstr(path);
        let r = unsafe { rt::call(257, fd as usize, p.as_ptr() as usize, (flags | sys::O_CLOEXEC) as usize, 0, 0, 0) };
        if r < 0 { Err(-r as i32) } else { Ok(Self(r as i32)) }
    }
    fn sub(&self, name: &[u8]) -> Result<Self, i32> { Self::open(self.0, name, 0o200000) }
    fn entries(&self) -> Bytes { sys::list(self.0).unwrap_or_default() }
    fn read<'b>(&self, name: &[u8], b: &'b mut Buf) -> Result<&'b [u8], i32> {
        let f = Self::open(self.0, name, 0)?;
        let v = b.fill(f.0, 4096)?;
        let s = v.strip_suffix(b"\n").unwrap_or(v);
        Ok(&s[..rt::memchr(s, 0).unwrap_or(s.len())])
    }
    fn num(&self, name: &[u8], b: &mut Buf) -> Option<usize> { usize::try_from(integer(self.read(name, b).ok()?)?).ok() }
}

fn integer(s: &[u8]) -> Option<i32> {
    let s = s.trim_ascii_start();
    let digits = &s[matches!(s.first(), Some(b'+' | b'-')) as usize..];
    let end = digits.iter().position(|c| !c.is_ascii_digit()).unwrap_or(digits.len());
    let n = number(&digits[..end])? as i32;
    Some(if s.starts_with(b"-") { n.wrapping_neg() } else { n })
}

fn split(s: &[u8], c: u8) -> (&[u8], Option<&[u8]>) {
    match rt::memchr(s, c) { Some(i) => (&s[..i], Some(&s[i + 1..])), None => (s, None) }
}
fn list(s: &[u8]) -> Option<Vec<usize>> {
    let mut ids = vec![];
    for part in s.split(|&b| b == b',') {
        if !part.iter().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b':')) { return None; }
        let (start, range) = split(part, b'-');
        let start = number(start)?;
        let (end, step) = if let Some(range) = range {
            let (end, step) = split(range, b':');
            (number(end)?, number(step.unwrap_or(b"1"))?)
        } else { (start, 1) };
        if start > end || end >= MAX_CPUS || step == 0 || ids.len() > MAX_CPUS { return None; }
        ids.extend((start..=end).step_by(step));
    }
    ids.sort_unstable();
    ids.dedup();
    Some(ids)
}

// A map is hexadecimal, in most significant word first order. Iterate set bits only.
fn mask(s: &[u8]) -> Vec<usize> {
    let mut ids = vec![];
    for (i, &b) in s.iter().rev().filter(|&&b| b != b',').enumerate() {
        let Some(mut bits) = (b as char).to_digit(16) else { break };
        while bits != 0 {
            ids.push(i * 4 + bits.trailing_zeros() as usize);
            bits &= bits - 1;
        }
    }
    ids
}

#[derive(Default)]
pub(super) struct Processor {
    pub id: usize, pub present: bool, pub online: Option<bool>, pub model: usize, pub node: Option<usize>,
    pub location: [Option<usize>; 4], pub bogo: Option<f32>, pub freq: [f32; 3],
    pub address: Option<usize>, pub configured: Option<bool>, pub polarization: usize,
}
#[derive(Default)]
pub(super) struct Model<'a> {
    pub vendor: &'a [u8], pub name: &'a [u8], pub family: &'a [u8], pub model: &'a [u8], pub stepping: &'a [u8],
    pub code: &'a [u8], pub flags: &'a [u8], pub sizes: &'a [u8], pub bogo: Option<f32>, ordinal: usize,
    pub counts: [usize; 4], pub threads: usize, pub freq: bool,
    pub max: f32, pub min: f32, pub current: f32, pub total: f32,
}
impl Model<'_> {
    fn key(&self) -> (&[u8], &[u8], &[u8]) { (self.vendor, self.model, self.name) }
}
#[derive(Default)]
pub(super) struct Cache {
    pub name: Bytes, pub level: usize, pub kind: Bytes, pub one: usize, pub total: usize,
    pub ways: usize, pub sets: usize, pub line: usize, pub coherency: usize, pub allocation: Bytes, pub write: Bytes,
    pub ids: Vec<usize>, pub shared: Vec<Option<usize>>,
}
#[derive(Default)]
pub(super) struct Machine<'a> {
    pub cpus: Vec<Processor>, pub models: Vec<Model<'a>>, pub present: Option<Vec<usize>>, pub online: Option<Vec<usize>>,
    pub caches: Vec<Cache>, pub nodes: Vec<(usize, Vec<usize>)>, pub vulnerabilities: Vec<(Bytes, Bytes)>,
    pub extra: [bool; 3], pub dispatch: Option<usize>, pub boost: Option<bool>, pub big: bool, pub guest: Option<(Arg, Arg)>,
}

fn index(cpus: &[Processor], id: usize) -> Option<usize> {
    if cpus.get(id).is_some_and(|c| c.id == id) { Some(id) } else { cpus.binary_search_by_key(&id, |p| p.id).ok() }
}

impl<'a> Machine<'a> {
    fn record(&mut self, cpu: Option<usize>, m: &mut Model<'a>) {
        let mut model = core::mem::take(m);
        let id = match self.models.binary_search_by(|v| v.key().cmp(&model.key())) {
            Ok(i) => self.models[i].ordinal,
            Err(i) => {
                let id = self.models.len() + 1;
                model.ordinal = id;
                self.models.insert(i, model);
                id
            }
        };
        if let Some(i) = cpu { self.cpus[i].model = id; }
    }
    fn cpuinfo(&mut self, mut info: &'a [u8]) {
        let mut current = None;
        let mut model = Model::default();
        let mut known = false;
        while !info.is_empty() {
            // Each cpuinfo record is read in lines of at most 4095 bytes.
            let (line, rest) = split(&info[..info.len().min(4095)], b'\n');
            info = &info[line.len() + rest.is_some() as usize..];
            let (key, value) = split(split(line, 0).0, b':');
            let Some(s) = value.map(<[u8]>::trim_ascii).filter(|v| !v.is_empty()) else { continue };
            let field = match key.trim_ascii() {
                b"processor" => {
                    if known { self.record(current, &mut model); known = false; }
                    current = number(s).and_then(|i| index(&self.cpus, i));
                    continue;
                }
                b"vendor_id" | b"vendor" => &mut model.vendor,
                b"model name" | b"Model Name" | b"cpu" => &mut model.name,
                b"cpu family" | b"CPU Family" => &mut model.family,
                b"model" | b"cpu model" | b"revision" | b"CPU revision" => &mut model.model,
                b"stepping" => &mut model.stepping,
                b"microcode" => &mut model.code,
                b"flags" | b"Features" | b"features" => &mut model.flags,
                b"address sizes" | b"Address Sizes" => &mut model.sizes,
                b"cpu MHz" | b"CPU MHz" => {
                    if let Some(i) = current { self.cpus[i].freq[0] = float(s); }
                    continue;
                }
                b"bogomips" | b"BogoMIPS" | b"bogomips per cpu" => {
                    model.bogo = Some(float(s));
                    if let Some(i) = current { self.cpus[i].bogo = model.bogo; }
                    continue;
                }
                _ => continue,
            };
            known = true;
            *field = s;
        }
        if known { self.record(current, &mut model); }
        let mut order = vec![0; self.models.len() + 1];
        for (i, m) in self.models.iter().enumerate() { order[m.ordinal] = i; }
        for p in &mut self.cpus { p.model = order[p.model]; }
    }

    fn numa(&mut self, d: &Dir, buf: &mut Buf) {
        for (_, _, name) in sys::entries(&d.entries()) {
            let Some(n) = name[..name.len()-1].strip_prefix(b"node").and_then(number) else { continue };
            let path = format!("node{n}/cpumap");
            let Ok(s) = d.read(path.as_bytes(), buf) else { continue };
            let at = self.nodes.partition_point(|v| v.0 < n);
            self.nodes.insert(at, (n, mask(s)));
        }
        for (n, ids) in &self.nodes {
            for &id in ids {
                if let Some(i) = index(&self.cpus, id) { self.cpus[i].node.get_or_insert(*n); }
            }
        }
    }
    fn vulnerabilities(&mut self, d: &Dir, buf: &mut Buf) {
        for (_, kind, name) in sys::entries(&d.entries()) {
            if kind != 8 || name[0] == b'.' { continue; }
            let mut name = name[..name.len() - 1].to_vec();
            let Ok(value) = d.read(&name, buf) else { continue };
            if value.is_empty() { continue; }
            name[0].make_ascii_uppercase();
            for c in &mut name { if *c == b'_' { *c = b' '; } }
            let mut text = value.to_vec();
            if text.starts_with(b"Mitigation") {
                if text.get(10) == Some(&b':') { text[10] = b';'; }
                text.retain(|&c| c != b':');
            }
            let at = self.vulnerabilities.partition_point(|v| v.0 < name);
            self.vulnerabilities.insert(at, (name, text));
        }
    }

    fn topology(&mut self, i: usize, d: &Dir, b: &mut Buf, o: &Opt) {
        let model = self.cpus[i].model;
        let cols = [Col::Core, Col::Socket, Col::Book, Col::Drawer];
        let logical = o.summary() || o.mode == b'e' && o.defaults() || !o.physical;
        let keys: &[&[u8]] = &[b"topology/thread_siblings", b"topology/core_siblings", b"topology/book_siblings", b"topology/drawer_siblings"];
        let ids: &[&[u8]] = &[b"topology/core_id", b"topology/physical_package_id", b"topology/book_id", b"topology/drawer_id"];
        let mut siblings = true;
        for k in 0..4 {
            if k >= 2 && o.root.is_empty() { break; }
            let want = o.summary() || o.defaults() && (o.mode == b'e' || k < 2) || o.cols.contains(&cols[k]);
            if logical && siblings && (want || k == 0) && self.cpus[i].location[k].is_none() {
                if let Ok(v) = d.read(keys[k], b) {
                    let group = mask(v);
                    let m = &mut self.models[model];
                    if k == 0 { m.threads = m.threads.max(group.len().max(1)); }
                    let n = m.counts[k];
                    m.counts[k] += 1;
                    if !o.physical || o.summary() {
                        for id in group {
                            if let Some(j) = index(&self.cpus, id).filter(|&j| self.cpus[j].model == model) {
                                self.cpus[j].location[k].get_or_insert(n);
                            }
                        }
                    }
                } else if k == 0 { siblings = false; }
            }
            if o.physical && !o.summary() && want { self.cpus[i].location[k] = d.num(ids[k], b); }
        }
    }
    fn attributes(&mut self, i: usize, d: &Dir, b: &mut Buf, o: &Opt) {
        let cpu = &mut self.cpus[i];
        let all = o.summary() || o.mode == b'e' && o.defaults();
        let freq = [Col::Mhz, Col::Max, Col::Min];
        let files: &[&[u8]] = &[b"cpufreq/scaling_cur_freq", b"cpufreq/cpuinfo_max_freq", b"cpufreq/cpuinfo_min_freq"];
        for k in 0..3 {
            if all || o.cols.contains(&freq[k]) || k < 2 && o.cols.contains(&Col::Scaling) {
                if let Some(v) = d.read(files[k], b).ok().and_then(integer) { cpu.freq[k] = v as f32 / 1000.; }
            }
        }
        let model = &mut self.models[cpu.model];
        let [cur, max, min] = cpu.freq;
        model.freq |= max != 0. || min != 0.;
        if cpu.present && self.present.is_some() {
            model.max = model.max.max(max);
            if min != 0. && (model.min == 0. || min < model.min) { model.min = min; }
            if cur > 0. && max > 0. { model.total += max; model.current += cur; }
        }
        if o.summary() || o.root.is_empty() { return; }
        let fields = [(Col::Configured, b"configure".as_slice()), (Col::Polarization, b"polarization"), (Col::Address, b"address")];
        for (k, (col, name)) in fields.iter().enumerate() {
            if !all && !o.cols.contains(col) { continue; }
            let Ok(s) = d.read(name, b) else { continue };
            self.extra[k] = true;
            match k {
                0 => cpu.configured = integer(s).filter(|&v| v >= 0).map(|n| n != 0),
                1 => cpu.polarization = match s {
                    b"horizontal" => 1, b"vertical:low" => 2, b"vertical:medium" => 3, b"vertical:high" => 4, _ => 0,
                },
                _ => cpu.address = integer(s).and_then(|v| v.try_into().ok()),
            }
        }
    }
}

fn size(s: &[u8]) -> usize {
    let Some((whole, mut suffix)) = unsigned(s.strip_prefix(b"+").unwrap_or(s)) else { return 0 };
    if suffix.is_empty() { return whole; }
    let mut fraction = &[][..];
    if let Some(rest) = suffix.strip_prefix(b".") {
        let n = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        (fraction, suffix) = rest.split_at(n);
    }
    let Some((&letter, tail)) = suffix.split_first() else { return 0 };
    let Some(i) = rt::memchr(b"KMGTPE", letter.to_ascii_uppercase()) else { return 0 };
    let base: usize = match tail { b"" | b"iB" | b"ib" => 1024, b"B" | b"b" => 1000, _ => return 0 };
    let unit = base.pow(i as u32 + 1);
    let Some(mut bytes) = whole.checked_mul(unit) else { return 0 };
    // Fractional units are added one digit at a time, using integer divisors.
    let mut scale = 1usize;
    for &d in fraction.iter().take(19) {
        scale *= 10;
        if d != b'0' { bytes = bytes.saturating_add(unit / (scale / (d - b'0') as usize)); }
    }
    bytes
}

impl Machine<'_> {
    fn caches(&mut self, i: usize, d: &Dir, buf: &mut Buf, o: &Opt) {
        let per_cpu = matches!(o.mode, b'e' | b'p');
        let live = o.root.is_empty();
        // On a live system the kernel supplies both directions of each shared map.
        // A saved tree may include only part of either side.
        if live && !self.caches.is_empty() && self.caches.iter().all(|c| c.shared[i].is_some()) {
            let next = sys::cstr(format!("cache/index{}", self.caches.len()).as_bytes());
            if unsafe { sys::faccessat(d.0, next.as_ptr(), 0, 0) } != 0 { return; }
        }
        for index_no in 0.. {
            let Ok(dir) = d.sub(format!("cache/index{index_no}").as_bytes()) else { break };
            let Some(level) = dir.num(b"level", buf) else { continue };
            let Ok(kind) = dir.read(b"type", buf) else { continue };
            let mut name = format!("L{level}").into_bytes();
            match kind { b"Data" => name.push(b'd'), b"Instruction" => name.push(b'i'), _ => {} }
            let pos = match self.caches.binary_search_by(|c| c.name.cmp(&name)) {
                Ok(n) => n,
                Err(n) => {
                    let mut cache = Cache { name, kind: kind.to_vec(), level, shared: vec![None; self.cpus.len()], ..Cache::default() };
                    if o.mode == b'C' {
                        cache.ways = dir.num(b"ways_of_associativity", buf).unwrap_or(0);
                        cache.sets = dir.num(b"number_of_sets", buf).unwrap_or(0);
                        cache.line = dir.num(b"physical_line_partition", buf).unwrap_or(0);
                        cache.coherency = dir.num(b"coherency_line_size", buf).unwrap_or(0);
                        cache.allocation = dir.read(b"allocation_policy", buf).unwrap_or_default().to_vec();
                        cache.write = dir.read(b"write_policy", buf).unwrap_or_default().to_vec();
                    }
                    self.caches.insert(n, cache);
                    n
                }
            };
            let cache = &mut self.caches[pos];
            if live && cache.shared[i].is_some() { continue; }
            let given = dir.num(b"id", buf);
            let id = given.or(cache.shared[i]).unwrap_or(cache.ids.len());
            let Err(pos) = cache.ids.binary_search(&id) else { continue };
            if !per_cpu {
                let bytes = size(dir.read(b"size", buf).unwrap_or_default());
                if cache.ids.is_empty() { cache.one = bytes; }
                cache.total = cache.total.saturating_add(bytes);
            }
            cache.ids.insert(pos, id);
            if per_cpu || given.is_none() || live {
                if let Ok(v) = dir.read(b"shared_cpu_map", buf) {
                    for id_cpu in mask(v) {
                        if let Some(j) = index(&self.cpus, id_cpu) { cache.shared[j].get_or_insert(id); }
                    }
                }
            }
        }
    }
}

fn guest(proc: &Dir, b: &mut Buf) -> Option<(Arg, Arg)> {
    if proc.read(b"sys/kernel/osrelease", b).is_ok_and(|v| sys::find(v, b"Microsoft").is_some()) {
        return Some((b"Windows Subsystem for Linux", b"container"));
    }
    if let Ok(xen) = proc.sub(b"xen") {
        let host = xen.read(b"capabilities", b).is_ok_and(|v| v.split(|&c| c == b'\n').next() == Some(b"control_d"));
        return Some((b"Xen", if host { b"none" } else { b"para" }));
    }
    if proc.sub(b"vz").is_ok() && proc.sub(b"bc").is_err() { return Some((b"Parallels", b"container")); }
    if proc.read(b"self/status", b).is_ok_and(|v| {
        v.split(|&c| c == b'\n').any(|l| l.strip_prefix(b"VxID:").and_then(number).is_some())
    }) { return Some((b"Linux-VServer", b"container")); }
    None
}

#[cold]
fn possible_error(e: i32) -> ! {
    die(1, &[b"failed to determine number of CPUs: /sys/devices/system/cpu/possible: ", &sys::strerr(e)])
}

pub(super) fn render(o: &mut Opt, args: &[Arg], out: &mut Bytes) {
    let root = o.root;
    let path = |name: &[u8]| [root, name].concat();
    let dir = Dir::open(-100, &path(b"/sys/devices/system/cpu"), 0o200000).unwrap_or_else(|e| possible_error(e));
    let cpuinfo = path(b"/proc/cpuinfo");
    if o.summary() {
        // Leave firmware tables and foreign guests to the architecture-specific probes.
        if o.root.is_empty() {
            if unsafe { sys::access(c"/sys/firmware/dmi/tables/DMI".as_ptr().cast(), 4) } == 0
                || core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0 { cli::original(args); }
        } else if [b"/proc/device-tree".as_slice(), b"/proc/sysinfo"].iter().any(|p| sys::do_stat(&path(p), true).is_some()) {
            cli::original(args);
        }
    }
    // A snapshot may point at stdin. Check the inputs used to decide about handoff first.
    if !root.is_empty() {
        let special = |p: &[u8]| sys::do_stat(p, true).is_some_and(|s| s.mode & sys::S_IFMT != sys::S_IFREG);
        if special(&cpuinfo) || special(&path(b"/sys/devices/system/cpu/possible"))
            || special(&path(b"/sys/devices/system/cpu/kernel_max")) { cli::original(args); }
    }
    let mut b = Buf::new(4096);
    let possible = dir.read(b"possible", &mut b).unwrap_or_else(|e| possible_error(e));
    let possible = list(possible).unwrap_or_else(|| possible_error(22));
    let limit = dir.num(b"kernel_max", &mut b).unwrap_or(2047);
    if possible.last().is_some_and(|&n| n > limit) { cli::original(args); }

    let fail = |e| -> ! { die(1, &[b"cannot open /proc/cpuinfo: ", &sys::strerr(e)]) };
    let f = Dir::open(-100, &cpuinfo, 0).unwrap_or_else(|e| fail(e));
    o.select();
    let cpu = o.mode != b'C';
    let auto = cpu && (o.summary() || o.defaults());
    let topology = auto || o.cols.iter().any(|v| matches!(v, Col::Core | Col::Socket | Col::Book | Col::Drawer));
    let caches = !cpu || auto || o.cols.contains(&Col::Cache);
    let attrs = auto && !o.parse() || o.cols.iter().any(|v| matches!(v, Col::Mhz | Col::Min | Col::Max | Col::Scaling | Col::Configured | Col::Address | Col::Polarization));
    let brief = root.is_empty() && !topology && !attrs && !o.cols.iter().any(|v| matches!(v, Col::Model | Col::Microcode | Col::Bogo));
    let mut info = Buf::new(4096);
    if brief { info.fill(f.0, 4096).unwrap_or_else(|e| fail(e)); }
    else { sys::read_all(f.0, &mut info.0).unwrap_or_else(|e| fail(e)); }
    drop(f);
    if !root.is_empty() && sys::find(&info.0, b"CPU implementer").is_some() { cli::original(args); }

    let read_list = |name: &[u8], b: &mut Buf| {
        let mut ids = list(dir.read(name, b).ok()?)?;
        ids.truncate(ids.partition_point(|&n| n <= limit));
        Some(ids)
    };
    let present = read_list(b"present", &mut b);
    let online = read_list(b"online", &mut b);
    let cpus = possible.into_iter().map(|id| Processor {
        id, present: present.as_ref().is_none_or(|s| s.binary_search(&id).is_ok()),
        online: online.as_ref().map(|s| s.binary_search(&id).is_ok()), ..Processor::default()
    }).collect();
    let mut m = Machine { cpus, present, online, ..Machine::default() };
    m.cpuinfo(&info.0);

    if o.summary() {
        if let Ok(proc) = Dir::open(-100, &path(b"/proc"), 0o200000) { m.guest = guest(&proc, &mut b); }
        m.dispatch = dir.num(b"dispatching", &mut b);
        m.boost = dir.num(b"cpufreq/boost", &mut b).map(|n| n != 0);
        if let Ok(v) = dir.sub(b"vulnerabilities") { m.vulnerabilities(&v, &mut b); }
        m.big = sys::read_file(&path(b"/sys/kernel/cpu_byteorder")).is_ok_and(|s| s.trim_ascii() == b"big");
    }
    if auto || o.cols.contains(&Col::Node) {
        if let Ok(nodes) = Dir::open(-100, &path(b"/sys/devices/system/node"), 0o200000) { m.numa(&nodes, &mut b); }
    }
    if !m.models.is_empty() && (topology || caches || attrs) {
        for i in 0..m.cpus.len() {
            let Ok(d) = dir.sub(format!("cpu{}", m.cpus[i].id).as_bytes()) else { continue };
            if topology { m.topology(i, &d, &mut b, o); }
            if attrs { m.attributes(i, &d, &mut b, o); }
            if caches { m.caches(i, &d, &mut b, o); }
        }
    }
    m.render(o, out);
}
