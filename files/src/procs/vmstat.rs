use super::*;

mod devices;

const HELP: &[u8] = b"
Usage:
 vmstat [options] [delay [count]]

Options:
 -a, --active           active/inactive memory
 -f, --forks            number of forks since boot
 -m, --slabs            slabinfo
 -n, --one-header       do not redisplay header
 -s, --stats            event counter statistics
 -d, --disk             disk statistics
 -D, --disk-sum         summarize disk statistics
 -p, --partition <dev>  partition specific statistics
 -S, --unit <char>      define display unit
 -w, --wide             wide output
 -t, --timestamp        show timestamp
 -y, --no-first         skips first line of output

 -h, --help     display this help and exit
 -V, --version  output version information and exit

For more details see vmstat(8).
";
fn usage() -> ! { let _ = sys::write_all(2, HELP); cli::exit(1) }

pub(super) fn closed() -> bool { unsafe { sys::fcntl(1, sys::F_GETFD, 0) < 0 } }
pub(super) fn write(out: &[u8]) {
    if let Err(e) = sys::write_all(1, out) {
        if closed() { cli::write_error(e); }
        cli::die(1, &[b"write error"]);
    }
}

pub(super) fn window() -> (usize, usize) {
    let mut w = [0u16; 4];
    unsafe { rt::call(16, 1, 0x5413, w.as_mut_ptr() as usize, 0, 0, 0); } // TIOCGWINSZ
    (w[0] as usize, w[1] as usize)
}

pub(super) fn wait(t: sys::Timespec) {
    unsafe { rt::call(35, &t as *const _ as usize, 0, 0, 0, 0, 0); }
}

// /proc/uptime, in hundredths of a second.
pub(super) fn uptime() -> Option<u64> {
    let s = sys::read_file(b"/proc/uptime").ok()?;
    let mut it = words(&s).next()?.split(|&b| b == b'.');
    let secs = number(it.next()?)?;
    let frac = match it.next() {
        None => 0, Some([v]) => number(&[*v])? * 10, Some(a) => number(a.get(..2)?)?,
    };
    Some(secs * HZ + frac)
}

#[derive(Default)]
pub(super) struct Memory {
    pub total: u64, pub free: u64, pub available: u64, pub buffers: u64, pub cache: u64,
    pub swap: u64, pub unused: u64, active: u64, inactive: u64,
}
impl Memory {
    pub fn read() -> Option<Self> {
        let data = sys::read_file(b"/proc/meminfo").ok()?;
        let mut m = Self::default();
        for line in data.split(|&b| b == b'\n') {
            let Some(i) = rt::memchr(line, b':') else { continue };
            let v = || value(&line[i + 1..]);
            match &line[..i] {
                b"MemTotal" => m.total = v(), b"MemFree" => m.free = v(), b"MemAvailable" => m.available = v(),
                b"Buffers" => m.buffers = v(), b"Cached" | b"SReclaimable" => m.cache += v(),
                b"SwapTotal" => m.swap = v(), b"SwapFree" => m.unused = v(),
                b"Active" => m.active = v(), b"Inactive" => m.inactive = v(),
                _ => (),
            }
        }
        if m.available == 0 || m.available > m.total { m.available = m.free; }
        Some(m)
    }
    pub fn used(&self) -> u64 { self.total.wrapping_sub(self.available) }
    pub fn swapped(&self) -> u64 { self.swap.saturating_sub(self.unused) }
}

pub(super) type Cpu = [u64; 10];
pub(super) fn cpu(line: &[u8]) -> Cpu {
    let mut ticks = [0; 10];
    for (v, w) in ticks.iter_mut().zip(words(line).skip(1)) { *v = number(w).unwrap_or(0); }
    ticks
}
pub(super) fn delta(now: Cpu, before: Cpu) -> Cpu {
    // libproc resets the whole CPU sample if even one counter went backwards.
    if now.iter().zip(before).any(|(&n, b)| n < b) { return [0; 10]; }
    core::array::from_fn(|i| now[i] - before[i])
}

#[derive(Default)]
struct Stats {
    ticks: Cpu, running: u64, blocked: u64, intr: u64, ctxt: u64, boot: u64, forks: u64,
    pages: [u64; 10],
}
impl Stats {
    fn read(mode: u8) -> Self {
        let data = sys::read_file(b"/proc/stat").unwrap_or_else(|_| die(1, &[b"Unable to create system stat structure"]));
        let mut s = Self::default();
        for line in data.split(|&b| b == b'\n') {
            let Some(i) = rt::memchr(line, b' ') else { continue };
            let v = || value(&line[i + 1..]);
            match &line[..i] {
                b"cpu" => s.ticks = cpu(line), b"intr" => s.intr = v(), b"ctxt" => s.ctxt = v(),
                b"procs_running" => s.running = v().saturating_sub(1), b"procs_blocked" => s.blocked = v(),
                b"btime" => s.boot = v(), b"processes" => s.forks = v(), _ => (),
            }
        }
        if mode == b'f' { return s; }
        let data = sys::read_file(b"/proc/vmstat").unwrap_or_else(|_| die(1, &[b"Unable to create vmstat structure"]));
        for line in data.split(|&b| b == b'\n') {
            if !line.starts_with(b"p") { continue; }
            let Some(i) = rt::memchr(line, b' ') else { continue };
            let k = match &line[..i] {
                b"pgpgin" => 0, b"pgpgout" => 1, b"pswpin" => 2, b"pswpout" => 3,
                b"pgalloc_dma" => 4, b"pgalloc_dma32" => 5, b"pgalloc_high" => 6, b"pgalloc_movable" => 7,
                b"pgalloc_normal" => 8, b"pgfree" => 9, _ => continue,
            };
            s.pages[k] = value(&line[i + 1..]);
        }
        s
    }
}

#[derive(Default)]
struct Report {
    mode: u8, unit: u8, divisor: u64, active: bool, wide: bool, stamp: bool, skip: bool,
    partition: Arg, height: usize, delay: u64, count: u64,
}

pub(super) fn right(out: &mut Vec<u8>, width: usize, s: &[u8]) {
    spaces(out, width.saturating_sub(s.len()));
    out.extend(s);
}

fn counter(out: &mut Vec<u8>, v: u64, unit: u8, label: &[u8]) {
    right(out, 13, decimal(v, &mut [0; 20]));
    if unit != 0 { out.extend([b' ', unit]); }
    out.push(b' ');
    out.extend(label);
    out.push(b'\n');
}

impl Report {
    fn scale(&self, kib: u64) -> u64 {
        let n = kib as f64 / self.divisor as f64 * 1024.;
        if n >= u64::MAX as f64 { 0 } else { n as u64 }
    }

    fn summary(&self, out: &mut Vec<u8>, m: &Memory, s: &Stats) {
        let memory = [m.total, m.used(), m.active, m.inactive, m.free, m.buffers, m.cache, m.swap, m.swapped(), m.unused];
        const LABELS: &[Arg] = &[
            b"total memory", b"used memory", b"active memory", b"inactive memory", b"free memory",
            b"buffer memory", b"swap cache", b"total swap", b"used swap", b"free swap",
            b"non-nice user cpu ticks", b"nice user cpu ticks", b"system cpu ticks", b"idle cpu ticks",
            b"IO-wait cpu ticks", b"IRQ cpu ticks", b"softirq cpu ticks", b"stolen cpu ticks",
            b"non-nice guest cpu ticks", b"nice guest cpu ticks", b"K paged in", b"K paged out",
            b"pages swapped in", b"pages swapped out", b"pages alloc in dma", b"pages alloc in dma32",
            b"pages alloc in high", b"pages alloc in movable", b"pages alloc in normal", b"pages free",
            b"interrupts", b"CPU context switches", b"boot time", b"forks",
        ];
        for (i, &v) in memory.iter().enumerate() { counter(out, self.scale(v), self.unit, LABELS[i]); }
        for (v, label) in s.ticks.into_iter().chain(s.pages).chain([s.intr, s.ctxt, s.boot, s.forks]).zip(&LABELS[memory.len()..]) {
            counter(out, v, 0, label);
        }
    }

    fn timestamp(&self, out: &mut Vec<u8>, header: bool) {
        if self.stamp {
            out.push(b' ');
            let now = time::local(sys::now(0).sec);
            if header {
                let mut zone = vec![];
                time::strftime(b"%Z", &now, false, &mut zone);
                zone.truncate(19);
                right(out, 19, &zone);
            } else { time::strftime(b"%F %T", &now, false, out); }
        }
        out.push(b'\n');
    }

    fn header(&self, out: &mut Vec<u8>, title: &[u8], fields: &[Arg], widths: &[u8]) {
        out.extend(title);
        if self.stamp { out.extend(b" -----timestamp-----"); }
        out.push(b'\n');
        for (i, (&label, &w)) in fields.iter().zip(widths).enumerate() {
            if i != 0 { out.push(b' '); }
            right(out, w as usize, label);
        }
        self.timestamp(out, true);
    }

    fn values(&self, m: &Memory, s: &Stats, prev: &Stats, uptime: u64) -> [u64; 18] {
        let [user, nice, sys, mut idle, io, irq, soft, steal, guest, gn] = delta(s.ticks, prev.ticks);
        let mut total = user + nice + sys + idle + io + irq + soft + steal;
        if total == 0 { total = 1; idle = 1; }
        let pct = |n| (100 * n + total / 2) / total;
        let rate = |n: u64| if uptime != 0 {
            (n as f64 / (uptime as f64 / HZ as f64)) as u64 as u32 as u64
        } else { (n.wrapping_add(self.delay / 2) / self.delay) as u32 as u64 };
        let pages = |i: usize| s.pages[i].wrapping_sub(prev.pages[i]);
        let swap = |i| rate(self.scale(pages(i).wrapping_mul(4)));
        // The first cs value uses total processor ticks as divisor, unlike in.
        let switches = if uptime != 0 { (s.ctxt / total) as u32 as u64 } else { rate(s.ctxt.wrapping_sub(prev.ctxt)) };
        [s.running, s.blocked, self.scale(m.swapped()), self.scale(m.free),
         self.scale(if self.active { m.inactive } else { m.buffers }), self.scale(if self.active { m.active } else { m.cache }),
         swap(2), swap(3), rate(pages(0)), rate(pages(1)), rate(s.intr.wrapping_sub(prev.intr)), switches,
         pct((user + nice).saturating_sub(guest + gn)), pct(sys + irq + soft), pct(idle), pct(io), pct(steal), pct(guest + gn)]
    }

    fn sample(&self, out: &mut Vec<u8>) {
        let widths = if self.wide { [4,4,12,12,12,12,4,4,5,5,4,4,3,3,3,3,3,3] }
                     else { [2,2,6,6,6,6,4,4,5,5,4,4,2,2,2,2,2,2] };
        let title: &[u8] = if self.wide { b"--procs-- -----------------------memory---------------------- ---swap-- -----io---- -system-- ----------cpu----------" }
            else { b"procs -----------memory---------- ---swap-- -----io---- -system-- -------cpu-------" };
        let mut labels: [&[u8]; 18] = [b"r", b"b", b"swpd", b"free", b"buff", b"cache", b"si", b"so", b"bi", b"bo", b"in", b"cs", b"us", b"sy", b"id", b"wa", b"st", b"gu"];
        if self.active { labels[4] = b"inact"; labels[5] = b"active"; }
        let mut prev = Stats::default();
        for i in 0..self.count.saturating_add(self.skip as u64).max(1) {
            if i > 0 { self.sleep(); }
            let s = Stats::read(self.mode);
            let m = Memory::read().unwrap_or_else(|| die(1, &[b"Unable to create meminfo structure"]));
            if self.mode == b's' { self.summary(out, &m, &s); write(out); return; }
            let up = if i == 0 {
                match uptime().unwrap_or_else(|| die(1, &[b"Unable to get uptime: ", &sys::strerr(sys::errno())])) { 0 => HZ, n => n }
            } else { 0 };
            if i == 0 || self.repeat(i as usize) { self.header(out, title, &labels, &widths); }
            if i != 0 || !self.skip {
                // An oversized field uses up padding in the columns to its right.
                let mut edge = out.len();
                for (j, (v, w)) in self.values(&m, &s, &prev, up).into_iter().zip(widths).enumerate() {
                    if j != 0 { out.push(b' '); edge += 1; }
                    edge += w as usize;
                    right(out, edge.saturating_sub(out.len()), decimal(v, &mut [0; 20]));
                }
                self.timestamp(out, false);
            }
            write(out);
            out.clear();
            prev = s;
        }
    }

    fn repeat(&self, i: usize) -> bool { self.height != 0 && i % self.height == 0 }
    fn sleep(&self) { wait(sys::Timespec { sec: self.delay as i64, nsec: 0 }); }
}

fn integer(s: Arg) -> i64 {
    let n = core::str::from_utf8(s.trim_ascii_start()).ok().map(str::parse::<i64>);
    match n {
        Some(Ok(n)) => n,
        Some(Err(e)) if matches!(e.kind(), core::num::IntErrorKind::PosOverflow | core::num::IntErrorKind::NegOverflow) =>
            die(1, &[b"failed to parse argument: '", s, b"': Numerical result out of range"]),
        _ => die(1, &[b"failed to parse argument: '", s, b"'"]),
    }
}

pub(super) fn run(args: Args) -> i32 {
    const LONG: &[Long] = &[
        flag("active", b'a'), flag("forks", b'f'), flag("slabs", b'm'), flag("one-header", b'n'), flag("stats", b's'),
        flag("disk", b'd'), flag("disk-sum", b'D'), arg("partition", b'p'), arg("unit", b'S'), flag("wide", b'w'),
        flag("timestamp", b't'), flag("help", b'h'), flag("version", b'V'), flag("no-first", b'y'),
    ];
    cli::set_name(cli::base(cli::name()));
    let mut opts = Options::new(args, b"pS", b"", LONG, usage);
    let mut r = Report { unit: b'K', divisor: 1024, delay: 1, count: 1, ..Report::default() };
    let (mut once, mut conflict) = (false, false);
    let mut out = Vec::with_capacity(1024);
    while let Some((c, a)) = opts.next() {
        match c as u8 {
            b'h' => { cli::write(HELP); return 0; }
            b'V' => return version(),
            b'f' => { counter(&mut out, Stats::read(b'f').forks, 0, b"forks"); cli::write(&out); return 0; }
            b'a' => r.active = true, b'w' => r.wide = true, b't' => r.stamp = true,
            b'n' => once = true, b'y' => r.skip = true,
            b'S' => {
                r.unit = a.unwrap().first().copied().unwrap_or(0);
                r.divisor = match r.unit {
                    b'b' | b'B' => 1, b'k' => 1000, b'K' => 1024, b'm' => 1_000_000, b'M' => 1 << 20,
                    _ => die(1, &[b"-S requires k, K, m or M (default is KiB)"]),
                };
            }
            v @ (b's' | b'd' | b'D' | b'p' | b'm') => {
                conflict |= r.mode != 0 && r.mode != v;
                r.mode = v;
                if let Some(a) = a { r.partition = a.strip_prefix(b"/dev/").unwrap_or(a); }
            }
            _ => opts.invalid(c),
        }
    }
    if let Some(delay) = opts.free.first() {
        let n = integer(delay);
        if n < 1 { die(1, &[b"delay must be positive integer"]); }
        if n > u32::MAX as i64 { die(1, &[b"too large delay value"]); }
        r.delay = n as u64;
        r.count = opts.free.get(1).map_or(u64::MAX, |s| integer(s) as u64);
    }
    if conflict || opts.free.len() > 2 { usage(); }
    if !once {
        r.height = match window().0 { 0 => 21, 1..=3 => 22, h => h - 3 };
    }
    match r.mode {
        0 | b's' => r.sample(&mut out),
        _ => r.devices(&mut out),
    }
    0
}
