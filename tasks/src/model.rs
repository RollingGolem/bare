//! What the machine is doing, by app. An app is one or more systemd units: the kernel accounts for those as a whole,
//! so shared memory counts once and work done by helpers that are already gone still counts.
use crate::names::{self, read, text};
use alloc::{collections::BTreeMap, rc::Rc};
use bare::{fs, prelude::*, proc, rt, sys::{self, socket}, thread};
use files::nvidia::rm::Board;

pub const CPU: usize = 0;
pub const MEMORY: usize = 1;
pub const GPU: usize = 2;
pub const VRAM: usize = 3;
pub const DISK: usize = 4;
pub const NET: usize = 5;
/// One value per column. NaN where Linux won't tell us.
pub type Values = [f32; 6];

fn number(b: &[u8]) -> u64 { b.iter().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).fold(0, |n, c| n * 10 + (c - b'0') as u64) }
/// The number after a key at the start of a line.
fn field(file: &[u8], key: &str) -> u64 {
    file.split(|&c| c == b'\n').find_map(|l| l.strip_prefix(key.as_bytes()).filter(|r| r.first().is_some_and(|c| b" \t:".contains(c)))).map_or(0, number)
}
fn words(l: &[u8]) -> impl Iterator<Item = &[u8]> { l.split(|c| c.is_ascii_whitespace()).filter(|w| !w.is_empty()) }
fn total(file: &str) -> u64 { read(file).map_or(0, |b| number(&b)) }

pub struct Process {
    pub pid: i32, pub start: u64, pub comm: String, pub name: String, pub args: Vec<u8>, pub values: Values, pub app: Rc<str>,
    /** Its name when Firefox doesn't say which site it holds. */ plain: String, parent: i32, unit: String, ticks: u64, bytes: Option<u64>, seen: bool,
}
/// What one look at /proc says about a process.
#[derive(Default)]
struct Look { pid: i32, start: u64, parent: i32, ticks: u64, kernel: bool, comm: Vec<u8>, memory: u64, bytes: Option<u64>, unit: Vec<u8>, alive: bool }
fn look(l: &mut Look) {
    let file = |n: &str| read(&format!("/proc/{}/{n}", l.pid));
    let Some(stat) = file("stat") else { return };
    let (Some(a), Some(b)) = (sys::find_byte(&stat, b'('), stat.iter().rposition(|&c| c == b')')) else { return };
    let f: Vec<u64> = words(&stat[b + 1..]).map(number).collect();
    if f.len() < 20 { return; }
    let comm = stat[a + 1..b].to_vec();
    let kernel = f[6] & 0x20_0000 != 0; // PF_KTHREAD
    let (mut memory, mut bytes, mut unit) = (0, None, vec![]);
    if !kernel {
        let Some(s) = file("status") else { return };
        memory = (field(&s, "RssAnon") + field(&s, "VmSwap")) << 10;
        bytes = file("io").filter(|b| !b.is_empty()).map(|b| field(&b, "read_bytes") + field(&b, "write_bytes"));
        unit = file("cgroup").and_then(|c| c.split(|&c| c == b'\n').find_map(|l| l.strip_prefix(b"0::")).map(<[u8]>::to_vec)).unwrap_or_default();
    }
    *l = Look { pid: l.pid, start: f[19], parent: f[1] as i32, ticks: f[11] + f[12], kernel, comm, memory, bytes, unit, alive: true };
}

/// A unit's own accounts.
#[derive(Default)]
struct Group { id: u64, usec: u64, bytes: BTreeMap<String, u64>, memory: u64, moved: BTreeMap<String, f32>, accounted: bool, cpu: f32, net: f32, key: Rc<str>, seen: bool }

pub struct App {
    pub name: String, pub icon: String, pub about: String, pub system: bool, pub shell: bool, pub launched: bool,
    pub values: Values, pub shared: f32, pub units: Vec<String>, pub pids: Vec<i32>, pub titles: Vec<String>,
}
pub struct Drive { pub id: String, pub name: String, pub busy: f32, pub rate: f32, last: [u64; 2] }

#[derive(Default)]
pub struct Machine {
    pub processes: BTreeMap<i32, Process>, pub apps: BTreeMap<Rc<str>, App>, pub drives: Vec<Drive>,
    /// Now and capacity; for disk and network, read or received and written or sent.
    pub cpu: f32, pub memory: [f32; 2], pub vram: [f32; 2], pub gpu: f32, pub net: [f32; 2], pub swap: [f32; 2], pub cached: f32,
    /// How much of the last ten seconds some program waited for the processor, memory and disk, in percent.
    pub waits: [f32; 3], pub heat: f32,
    /// Counts from the last look, for rates.
    groups: BTreeMap<String, Group>, units: BTreeMap<String, Rc<names::Unit>>, jiffies: [u64; 2], kernel: u64, traffic: [u64; 2], sockets: BTreeMap<u64, u64>, when: i64,
    board: Option<Board>, sensor: Option<String>, cards: Vec<String>, pub cpus: f32,
}

fn pressure(kind: &str) -> f32 {
    read(&format!("/proc/pressure/{kind}")).and_then(|b| text(words(&b).nth(1)?).strip_prefix("avg10=")?.parse().ok()).unwrap_or(0.)
}

impl Machine {
    pub fn new() -> Self {
        let mut m = Self { board: Board::new(), cpus: thread::cpus().max(1) as f32, ..Self::default() };
        let _ = sys::visit(b"/sys/block", |n, _| {
            let n = text(n);
            // Whole drives only: what sits on top of them (zram, dm, loop) has no device.
            let Some(id) = read(&format!("/sys/block/{n}/dev")).filter(|_| sys::do_stat(format!("/sys/block/{n}/device").as_bytes(), true).is_some()) else { return };
            let size = total(&format!("/sys/block/{n}/size")) as f32 * 512.;
            if size == 0. { return; }
            let model = read(&format!("/sys/block/{n}/device/model")).map_or(n.clone(), |b| text(b.trim_ascii()));
            m.drives.push(Drive { id: text(id.trim_ascii()), name: format!("{model}, {}", bytes(size, 1000.)), busy: 0., rate: 0., last: [0; 2] });
        });
        let _ = sys::visit(b"/sys/class/net", |n, _| {
            let n = text(n);
            if sys::do_stat(format!("/sys/class/net/{n}/device").as_bytes(), true).is_some() { m.cards.push(n); }
        });
        m.sensor = (0..32).map(|i| format!("/sys/class/hwmon/hwmon{i}")).find(|d| read(&format!("{d}/name")).is_some_and(|n| matches!(n.trim_ascii(), b"k10temp" | b"coretemp"))).map(|d| d + "/temp1_input");
        m
    }

    pub fn update(&mut self, windows: &[(i32, String)]) {
        let now = proc::monotonic_ns();
        let first = self.when == 0;
        let secs = (now - self.when).max(1) as f32 / 1e9;
        self.when = now;
        let rate = |new: u64, old: u64| if first { 0. } else { new.saturating_sub(old) as f32 / secs };

        let sites = self.sites();
        let mut looks = vec![];
        let _ = sys::visit(b"/proc", |n, _| if n[0].is_ascii_digit() { looks.push(Look { pid: number(n) as i32, ..Look::default() }); });
        thread::each(&mut looks, 48, &look);
        self.processes.values_mut().for_each(|p| p.seen = false);
        self.groups.values_mut().for_each(|g| g.seen = false);
        let mut kernel = 0;
        let mut threads = 0;
        for l in looks {
            if !l.alive { continue; }
            if l.kernel { kernel += l.ticks; threads += 1; continue; }
            let unit = text(&l.unit);
            let old = self.processes.remove(&l.pid).filter(|p| p.start == l.start);
            let mut p = old.unwrap_or_else(|| Process { pid: l.pid, start: l.start, comm: String::new(), name: String::new(), args: vec![], values: [0.; 6], app: "".into(), plain: String::new(),
                parent: 0, unit: String::new(), ticks: if first { l.ticks } else { 0 }, bytes: if first { l.bytes } else { Some(0) }, seen: true });
            if p.comm.as_bytes() != l.comm {
                p.comm = text(&l.comm);
                p.args = read(&format!("/proc/{}/cmdline", l.pid)).unwrap_or_default();
                // Programs that rewrite their own title leave spaces and zeros behind.
                while p.args.last().is_some_and(|c| matches!(c, 0 | b' ')) { p.args.pop(); }
                p.plain = names::process(&p.comm, &p.args.split(|&c| c == 0).collect::<Vec<_>>());
            }
            p.name = sites.get(&l.pid).unwrap_or(&p.plain).clone();
            p.values = [rate(l.ticks, p.ticks) / self.cpus, l.memory as f32, 0., 0., l.bytes.map_or(f32::NAN, |b| rate(b, p.bytes.unwrap_or(b))), f32::NAN];
            (p.parent, p.ticks, p.bytes, p.seen) = (l.parent, l.ticks, l.bytes, true);
            self.groups.entry(unit.clone()).or_default().seen = true;
            p.unit = unit;
            self.processes.insert(l.pid, p);
        }
        self.processes.retain(|_, p| p.seen);
        self.groups.retain(|_, g| g.seen);
        for (path, g) in &mut self.groups {
            let dir = format!("/sys/fs/cgroup{path}");
            let new = g.id == 0;
            if new { g.id = sys::do_stat(dir.as_bytes(), true).map_or(0, |s| s.ino); }
            let usec = read(&format!("{dir}/cpu.stat")).map_or(0, |b| field(&b, "usage_usec"));
            g.cpu = if new { 0. } else { rate(usec, g.usec) / 1e4 / self.cpus };
            g.usec = usec;
            let memory = read(&format!("{dir}/memory.stat"));
            g.accounted = memory.is_some();
            g.memory = memory.map_or(0, |b| field(&b, "anon") + field(&b, "shmem") + total(&format!("{dir}/memory.swap.current")));
            g.moved.clear();
            if let Some(io) = read(&format!("{dir}/io.stat")) {
                for d in &self.drives {
                    let line = io.split(|&c| c == b'\n').find_map(|l| l.strip_prefix(d.id.as_bytes())?.strip_prefix(b" "));
                    let sum = line.map_or(0, |l| words(l).filter(|w| w.starts_with(b"rbytes=") || w.starts_with(b"wbytes=")).map(number).sum());
                    let old = g.bytes.insert(d.id.clone(), sum).unwrap_or(if new { sum } else { 0 });
                    g.moved.insert(d.id.clone(), rate(sum, old));
                }
            }
            g.net = 0.;
        }
        self.traffic_by_unit(rate);
        self.gpu();
        self.name_apps(windows);
        self.whole(rate, kernel, threads);
    }

    /// Asks Firefox, through firefox.cfg, what each of its processes shows.
    fn sites(&self) -> BTreeMap<i32, String> {
        let mut out = BTreeMap::new();
        let Some(run) = rt::getenv(b"XDG_RUNTIME_DIR") else { return out };
        let dir = text(run) + "/tasks";
        let _ = fs::mkdir(fs::CWD, dir.as_bytes(), 0o700);
        let fd = sys::open(format!("{dir}/ask").as_bytes(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o600);
        if fd >= 0 { let _ = sys::write_all(fd, b"?"); sys::close(fd); }
        let _ = sys::visit(dir.as_bytes(), |n, _| {
            let Some(pid) = n.strip_prefix(b"firefox-") else { return };
            let path = format!("{dir}/{}", text(n));
            if !self.processes.is_empty() && !self.processes.contains_key(&(number(pid) as i32)) { let _ = fs::unlink(fs::CWD, path.as_bytes(), false); return; }
            for l in text(&read(&path).unwrap_or_default()).lines() { if let Some((pid, site)) = l.split_once('\t') { out.insert(number(pid.as_bytes()) as i32, site.into()); } }
        });
        out
    }

    /// TCP only: the kernel keeps no such count for UDP.
    fn traffic_by_unit(&mut self, rate: impl Fn(u64, u64) -> f32) {
        let ids: BTreeMap<u64, String> = self.groups.iter().map(|(p, g)| (g.id, p.clone())).collect();
        let Ok(fd) = socket::open(16, 3, 4) else { return }; // AF_NETLINK, SOCK_DIAG
        let fd = fs::Fd(fd);
        let word = |b: &[u8], at: usize| b.get(at..at + 4).map_or(0, |b| u32::from_ne_bytes(b.try_into().unwrap()));
        let long = |b: &[u8], at: usize| word(b, at) as u64 | (word(b, at + 4) as u64) << 32;
        let mut sockets = BTreeMap::new();
        let mut buf = vec![0; 32768];
        for family in [2u32, 10] {
            let mut ask = [0u32; 18];
            // inet_diag_req_v2: TCP, with tcp_info, in every state that has carried data.
            ask[..6].copy_from_slice(&[72, 20 | 0x301 << 16, 1, 0, family | 6 << 8 | 2 << 16, 0xffe & !(1 << 10)]);
            if socket::request(fd.0, &ask).is_err() { return; }
            'dump: while let Ok(mut m) = socket::reply(fd.0, &mut buf, false) {
                while m.len() >= 16 {
                    let len = word(m, 0) as usize;
                    if word(m, 4) as u16 != 20 || len < 88 || len > m.len() { break 'dump; }
                    let s = &m[16..len];
                    let local = s[24] == 127 && family == 2 || s[8..24] == s[24..40];
                    let (mut at, mut sum, mut id) = (72, 0, 0);
                    while at + 4 <= s.len() {
                        let (n, kind) = (word(s, at) as u16 as usize, word(s, at) >> 16 & 0x3fff);
                        if n < 4 { break; }
                        match kind { 2 => sum = long(s, at + 4 + 120) + long(s, at + 4 + 128), 21 => id = long(s, at + 4), _ => {} }
                        at += (n + 3) & !3;
                    }
                    if !local {
                        let cookie = long(s, 44);
                        let old = self.sockets.get(&cookie).copied().unwrap_or(0);
                        if let Some(g) = ids.get(&id).and_then(|p| self.groups.get_mut(p)) { g.net += rate(sum, old); }
                        sockets.insert(cookie, sum);
                    }
                    m = &m[((len + 3) & !3).min(m.len())..];
                }
            }
        }
        self.sockets = sockets;
    }

    fn gpu(&mut self) {
        self.gpu = 0.;
        let Some(b) = &mut self.board else { return };
        if let Some([used, all]) = b.memory() { self.vram = [used as f32, all as f32]; }
        for (pid, n) in b.holders().unwrap_or_default() { if let Some(p) = self.processes.get_mut(&pid) { p.values[VRAM] = n as f32; } }
        for (pid, n) in b.busy().unwrap_or_default() {
            self.gpu += n;
            if let Some(p) = self.processes.get_mut(&pid) { p.values[GPU] += n; }
        }
    }

    fn name_apps(&mut self, windows: &[(i32, String)]) {
        for path in self.groups.keys() { if !self.units.contains_key(path) { self.units.insert(path.clone(), Rc::new(names::unit(path))); } }
        self.units.retain(|p, _| self.groups.contains_key(p));
        // A unit with processes started from one other app is part of that app.
        let mut within: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for p in self.processes.values() {
            let from = self.processes.get(&p.parent).map(|q| q.unit.as_str()).unwrap_or("");
            if from == p.unit { continue; }
            let u = |path: &str| self.units.get(path).is_some_and(|u| !u.shell && !u.system);
            if u(from) && u(&p.unit) { within.entry(&p.unit).and_modify(|f| if *f != Some(from) { *f = None; }).or_insert(Some(from)); }
        }
        let mut keys: Vec<(String, Rc<str>)> = vec![];
        for path in self.groups.keys() {
            let mut top = path.as_str();
            for _ in 0..8 { match within.get(top) { Some(Some(f)) => top = f, _ => break } }
            keys.push((path.clone(), self.units[top].key.as_str().into()));
        }
        for (path, key) in keys { if let Some(g) = self.groups.get_mut(&path) { g.key = key; } }

        self.apps.clear();
        for (path, g) in &self.groups {
            let unit = &self.units[path];
            let a = self.apps.entry(g.key.clone()).or_insert_with(|| App { name: g.key.to_string(), icon: String::new(), about: String::new(), system: unit.system, shell: unit.shell,
                launched: false, values: [0.; 6], shared: 0., units: vec![], pids: vec![], titles: vec![] });
            if let Some(e) = unit.entry.as_ref().filter(|_| a.icon.is_empty() || *unit.key == *g.key) {
                a.name = e.name.clone();
                a.icon = e.icon.clone();
                a.launched = !e.hidden && !path.contains("@autostart") && !unit.shell && !unit.system;
            }
            if a.about.is_empty() && *unit.key == *g.key { a.about = unit.about.clone(); }
            a.values[CPU] += g.cpu;
            a.values[MEMORY] += g.memory as f32;
            a.values[DISK] += if g.moved.is_empty() { 0. } else { g.moved.values().sum() };
            a.values[NET] += g.net;
            a.units.push(path.clone());
        }
        for p in self.processes.values_mut() {
            let g = &self.groups[&p.unit];
            p.app = g.key.clone();
            let a = self.apps.get_mut(&g.key).unwrap();
            a.pids.push(p.pid);
            a.values[GPU] += p.values[GPU];
            a.values[VRAM] += p.values[VRAM];
            if !g.accounted { a.values[MEMORY] += p.values[MEMORY]; }
            // Some units aren't asked to account for their disk use. Then only our own processes tell, and the rest is unknown.
            if g.moved.is_empty() { a.values[DISK] += p.values[DISK]; }
            a.shared += p.values[MEMORY];
        }
        for a in self.apps.values_mut() { a.shared = a.values[MEMORY] - a.shared; }
        for (pid, title) in windows {
            if let Some(a) = self.processes.get(pid).and_then(|p| self.apps.get_mut(&p.app)) { a.titles.push(title.clone()); }
        }
    }

    /// The header, and Linux itself as an app.
    fn whole(&mut self, rate: impl Fn(u64, u64) -> f32, kernel: u64, threads: usize) {
        let stat: Vec<u64> = read("/proc/stat").map(|b| words(b.split(|&c| c == b'\n').next().unwrap_or_default()).skip(1).take(8).map(number).collect()).unwrap_or_default();
        let sum: u64 = stat.iter().sum();
        let idle = stat.get(3).zip(stat.get(4)).map_or(0, |(a, b)| a + b);
        let spent = sum.saturating_sub(self.jiffies[0]).max(1);
        self.cpu = 100. - idle.saturating_sub(self.jiffies[1]) as f32 / spent as f32 * 100.;
        self.jiffies = [sum, idle];
        let info = read("/proc/meminfo").unwrap_or_default();
        let kb = |k: &str| (field(&info, k) << 10) as f32;
        self.memory = [kb("MemTotal") - kb("MemAvailable"), kb("MemTotal")];
        self.cached = kb("Cached") + kb("SReclaimable") - kb("Shmem");
        self.swap = [kb("SwapTotal") - kb("SwapFree"), kb("SwapTotal")];
        for d in &mut self.drives {
            let f: Vec<u64> = read(&format!("/sys/dev/block/{}/stat", d.id)).map(|b| words(&b).map(number).collect()).unwrap_or_default();
            if f.len() < 10 { continue; }
            let new = [(f[2] + f[6]) * 512, f[9]];
            d.rate = rate(new[0], d.last[0]);
            d.busy = (rate(new[1], d.last[1]) / 10.).min(100.);
            d.last = new;
        }
        let mut traffic = [0; 2];
        for l in read("/proc/net/dev").unwrap_or_default().split(|&c| c == b'\n') {
            let Some(at) = sys::find_byte(l, b':') else { continue };
            if !self.cards.iter().any(|c| c.as_bytes() == l[..at].trim_ascii()) { continue; }
            let f: Vec<u64> = words(&l[at + 1..]).map(number).collect();
            if f.len() > 8 { traffic[0] += f[0]; traffic[1] += f[8]; }
        }
        self.net = [rate(traffic[0], self.traffic[0]), rate(traffic[1], self.traffic[1])];
        self.traffic = traffic;
        self.waits = ["cpu", "memory", "io"].map(pressure);
        self.heat = self.sensor.as_ref().map_or(0., |s| total(s) as f32 / 1000.);
        let cpu = rate(kernel, self.kernel) / self.cpus;
        self.kernel = kernel;
        let memory = kb("SUnreclaim") + kb("KernelStack") + kb("PageTables") + kb("SecPageTables") + kb("Percpu");
        self.apps.insert("Linux".into(), App { name: "Linux".into(), icon: "tux".into(), about: format!("The kernel and its drivers, {threads} threads"), system: true, shell: false,
            launched: false, values: [cpu, memory, 0., 0., 0., 0.], shared: 0., units: vec![], pids: vec![], titles: vec![] });
    }
    /// What an app moves on one drive.
    pub fn on_drive(&self, a: &App, id: &str) -> f32 { a.units.iter().filter_map(|u| self.groups.get(u)?.moved.get(id)).sum() }

    /// Ends processes for good or politely, checking that each is still the one on screen. Returns the first refusal.
    pub fn end(&self, pids: &[i32], force: bool) -> Option<i32> {
        let mut refused = None;
        for p in pids.iter().filter_map(|p| self.processes.get(p)) {
            let Ok(fd) = proc::pidfd(p.pid) else { continue };
            let mut now = Look { pid: p.pid, ..Look::default() };
            look(&mut now);
            if now.start != p.start { continue; }
            if let Err(e) = proc::send_pidfd(&fd, if force { 9 } else { 15 }, None) { if e != 3 { refused.get_or_insert(e); } }
        }
        refused
    }
    /// Everything an app takes down with it that you would miss.
    pub fn vital(&self, a: &App, pids: &[i32]) -> bool { a.shell || a.system || pids.contains(&sys::getpid()) }
}

/// 1.2 GB. Memory counts by 1024, drives and networks by 1000.
pub fn bytes(n: f32, base: f32) -> String {
    let mut n = n;
    let mut i = 0;
    while n >= 999.5 && i < 4 { n /= base; i += 1; }
    let unit = ["B", "KB", "MB", "GB", "TB"][i];
    if n < 9.95 && i > 2 { format!("{n:.1} {unit}") } else { format!("{n:.0} {unit}") }
}
