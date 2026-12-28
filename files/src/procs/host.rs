use super::*;

fn omp(name: &[u8]) -> Option<u64> {
    let first = rt::getenv(name)?.split(|&c| c == b',').next()?;
    number(first.trim_ascii()).filter(|&n| n != 0)
}

fn affinity() -> u64 {
    let mut bits = [0u64; 128];
    let n = unsafe { rt::call(204, 0, core::mem::size_of_val(&bits), bits.as_mut_ptr() as usize, 0, 0, 0) }; // sched_getaffinity
    bits[..n.max(0) as usize / 8].iter().map(|v| v.count_ones() as u64).sum()
}

fn system_cpus(all: bool) -> u64 {
    let file: &[u8] = if all { b"/sys/devices/system/cpu/possible" } else { b"/sys/devices/system/cpu/online" };
    let mut count = 0;
    if let Ok(cpus) = sys::read_file(file) {
        for range in cpus.trim_ascii().split(|&c| c == b',') {
            let mut it = range.split(|&c| c == b'-').filter_map(number);
            if let Some(a) = it.next() {
                if let Some(n) = it.next().unwrap_or(a).checked_sub(a) { count += n + 1; }
            }
        }
    }
    if count == 0 {
        if let Ok(stat) = sys::read_file(b"/proc/stat") {
            count = stat.split(|&b| b == b'\n').filter(|s| s.starts_with(b"cpu") && s.get(3).is_some_and(u8::is_ascii_digit)).count() as u64;
        }
    }
    if count == 0 || all && count <= 2 { count = count.max(affinity()); }
    if count == 0 { 2 } else { count }
}

fn quota(mut limit: u64) -> u64 {
    // Real-time and deadline tasks aren't subject to the fair scheduler's quota.
    let policy = unsafe { rt::call(145, 0, 0, 0, 0, 0, 0) };
    if policy < 0 || matches!(policy, 1 | 2 | 6) { return limit; }
    let Ok(groups) = sys::read_file(b"/proc/self/cgroup") else { return limit; };
    let Some(group) = field(&groups, b"0::/") else { return limit; };
    let mut mount = b"/sys/fs/cgroup".to_vec();
    if unsafe { sys::access(c"/sys/fs/cgroup/cgroup.controllers".as_ptr().cast(), 0) } != 0 {
        let Ok(mounts) = sys::read_file(b"/proc/mounts") else { return limit; };
        let Some(dir) = mounts.split(|&c| c == b'\n').find_map(|l| {
            let mut fields = words(l).skip(1);
            let path = fields.next()?;
            (fields.next()? == b"cgroup2").then_some(path)
        }) else { return limit; };
        mount = dir.to_vec();
    }
    if group.split(|&c| c == b'/').any(|c| c == b"..") { return limit; }
    let root = mount.len();
    if !group.is_empty() { mount.push(b'/'); mount.extend(group); }
    let mut buf = Buf::new(64);
    loop {
        let len = mount.len();
        mount.extend(b"/cpu.max\0");
        let fd = unsafe { sys::open(mount.as_ptr(), sys::O_CLOEXEC, 0) };
        if fd >= 0 {
            if let Ok(s) = buf.fill(fd, 64) {
                let mut it = words(s);
                if let (Some(q), Some(period)) = (it.next().and_then(number), it.next().and_then(number)) {
                    if let Some(n) = (q + period / 2).checked_div(period) { limit = limit.min(n.max(1)); }
                }
            }
            unsafe { sys::close(fd); }
        }
        if limit == 1 || len == root { break; }
        mount.truncate(rt::memrchr(&mount[..len], b'/').unwrap_or(root));
    }
    limit
}

fn quoted(s: &[u8]) -> Vec<u8> { let mut out = Vec::new(); bare::quote::quote(s, bare::quote::Style::Locale, &mut out); out }

pub(super) fn nproc(args: Args) -> i32 {
    const LONG: &[Long] = &[Long("all", 256, 0), Long("ignore", 257, 1), Long("help", 258, 0), Long("version", 259, 0)];
    let (mut all, mut ignore) = (false, 0);
    let mut opts = Options::new(args, b"", b"", LONG, crate::usage1);
    while let Some((c, arg)) = opts.next() {
        match c {
            256 => all = true,
            257 => {
                let a = arg.unwrap();
                let s = a.trim_ascii_start();
                ignore = number(s.strip_prefix(b"+").unwrap_or(s)).unwrap_or_else(|| die(1, &[b"invalid number: ", &quoted(a)]));
            }
            258 => { cli::write(b"Usage: nproc [--all] [--ignore=N]\nPrint available processors, subject to OpenMP settings and CPU quotas.\n  --all       count installed processors instead\n  --ignore=N  subtract N, keeping at least one\n"); return 0; }
            259 => return crate::about(),
            _ => opts.invalid(c),
        }
    }
    if let Some(a) = opts.free.first() { say(&[b"extra operand ", &quoted(a)]); crate::usage1(); }
    let count = if all { system_cpus(true) } else {
        let limit = omp(b"OMP_THREAD_LIMIT").unwrap_or(u64::MAX);
        if limit == 1 { 1 }
        else if let Some(n) = omp(b"OMP_NUM_THREADS") { n.min(limit) }
        else {
            let available = affinity();
            let n = if available == 0 { system_cpus(false) } else { available }.min(limit);
            if n <= 1 { n } else { quota(n) }
        }
    };
    let mut out = Vec::with_capacity(21);
    num(&mut out, count.saturating_sub(ignore).max(1));
    out.push(b'\n');
    cli::write(&out);
    0
}

fn users() -> usize {
    let dir = b"/run/systemd/sessions";
    if let Some(list) = directory(dir) {
        let (mut seen, mut n) = (false, 0);
        for (_, kind, name) in sys::entries(&list) {
            if kind != 8 || name[0] == b'.' { continue; }
            seen = true;
            if let Ok(session) = sys::read_file(&[&dir[..], b"/", name].concat()) {
                if field(&session, b"CLASS=").is_some_and(|v| v.starts_with(b"user")) { n += 1; }
            }
        }
        if seen { return n; }
    }
    // Linux utmp, USER_PROCESS with a name.
    sys::read_file(b"/var/run/utmp").map_or(0, |t| t.as_chunks::<384>().0.iter().filter(|r| r[..2] == [7, 0] && r[44] != 0).count())
}

// /proc/uptime, in hundredths of a second.
pub(super) fn upticks() -> Option<u64> {
    let s = sys::read_file(b"/proc/uptime").ok()?;
    let mut it = words(&s).next()?.split(|&b| b == b'.');
    let secs = number(it.next()?)?;
    let frac = match it.next() {
        None => 0, Some([v]) => number(&[*v])? * 10, Some(a) => number(a.get(..2)?)?,
    };
    Some(secs * HZ + frac)
}

pub(super) const SECOND: u64 = 1_000_000_000;
pub(super) fn uptime_ns(container: bool) -> u64 {
    if container {
        let boot = sys::now(7);
        let start = sys::read_file(b"/proc/1/stat").ok().and_then(|s| number(words(stat_parts(&s)?.1).nth(19)?))
            .unwrap_or_else(|| die(1, &[b"Cannot get container uptime: ", &sys::strerr(sys::errno())]));
        (boot.sec as u64 * SECOND + boot.nsec as u64).saturating_sub(start * (SECOND/HZ))
    } else {
        upticks().unwrap_or_else(|| die(1, &[b"Cannot get system uptime: ", &sys::strerr(sys::errno())])) * (SECOND/HZ)
    }
}

pub(super) fn summary(out: &mut Vec<u8>, now: i64, ns: u64, mode: u8) -> Result<(), i32> {
    if mode == b'r' {
        num(out, now as u64);
        out.push(b' ');
        num(out, ns / SECOND);
        out.push(b'.');
        two(out, ns % SECOND / (SECOND/HZ));
        out.extend(b"0000 ");
    } else {
        if mode != b'p' { time::strftime(b" %T ", &time::local(now), false, out); }
        out.extend(b"up ");
        duration(out, ns, mode == b'p');
    }
    if mode != b'p' {
        let n = users();
        if mode != b'r' { out.extend(b", "); if n < 10 { out.push(b' '); } }
        num(out, n as u64);
        if mode != b'r' {
            out.extend(b" user");
            if n != 1 { out.push(b's'); }
            out.extend(b",  load average:");
        }
        let loads = sys::read_file(b"/proc/loadavg")?;
        for (i, avg) in words(&loads).take(3).enumerate() {
            if mode != b'r' && i != 0 { out.push(b','); }
            out.push(b' ');
            out.extend(avg);
        }
    }
    Ok(())
}

fn duration(out: &mut Vec<u8>, mut ns: u64, pretty: bool) {
    let mut comma = false;
    let mut take = |seconds| {
        let unit = seconds * SECOND;
        if ns <= unit { return 0; }
        let n = ns / unit;
        ns %= unit;
        n
    };
    for (unit, text) in [(315360000, &b"decade"[..]), (31536000, b"year"), (604800, b"week"), (86400, b"day"), (3600, b"hour"), (60, b"minute")] {
        if !pretty && unit > 86400 { continue; }
        let n = take(unit);
        if n == 0 && unit != 60 { continue; }
        if comma { out.extend(b", "); }
        comma = true;
        if !pretty && unit == 3600 {
            if n < 10 { out.push(b' '); }
            num(out, n);
            out.push(b':');
            two(out, take(60));
            break;
        }
        num(out, n);
        out.push(b' ');
        out.extend(if !pretty && unit == 60 { b"min" } else { text });
        if n > 1 && (pretty || unit != 60) { out.push(b's'); }
    }
}

const UP_HELP: &[u8] = b"
Usage:
 uptime [options]

Options:
 -c, --container show container uptime
 -p, --pretty   show uptime in pretty format
 -r, --raw      show uptime values in raw format
 -s, --since    system up since

 -h, --help     display this help and exit
 -V, --version  output version information and exit

For more details see uptime(1).
";
fn up_usage() -> ! { let _ = sys::write_all(2, UP_HELP); cli::exit(1) }
pub(super) fn uptime(args: Args) -> i32 {
    const LONG: &[Long] = &[flag("container", b'c'), flag("pretty", b'p'), flag("help", b'h'), flag("raw", b'r'), flag("since", b's'), flag("version", b'V')];
    let mut opts = Options::new(args, b"", b"", LONG, up_usage);
    let mut container = rt::getenv(b"PROCPS_CONTAINER").is_some();
    let mut mode = 0;
    while let Some((c, _)) = opts.next() {
        match c as u8 {
            b'c' => container = true,
            b'p' => mode = b'p',
            b'h' => { cli::write(UP_HELP); return 0; }
            b'V' => return version(),
            v @ (b'r' | b's') => { mode = v; break; }
            _ => opts.invalid(c),
        }
    }
    if !matches!(mode, b'r' | b's') && !opts.free.is_empty() { up_usage(); }
    let now = sys::now(0);
    let mut out = Vec::with_capacity(100);
    let ns = uptime_ns(container && mode != b'r');
    if mode == b's' {
        let boot = now.sec - (ns / SECOND) as i64 - i64::from(now.nsec < (ns % SECOND) as i64);
        time::strftime(b"%F %T", &time::local(boot), false, &mut out);
    } else {
        summary(&mut out, now.sec, ns, mode).unwrap_or_else(|e| die(1, &[b"procps_loadavg: ", &sys::strerr(e)]));
    }
    out.push(b'\n');
    cli::write(&out);
    0
}

const FREE_HELP: &[u8] = b"
Usage:
 free [options]

Options:
 -b, --bytes         show output in bytes
     --kilo          show output in kilobytes
     --mega          show output in megabytes
     --giga          show output in gigabytes
     --tera          show output in terabytes
     --peta          show output in petabytes
 -k, --kibi          show output in kibibytes
 -m, --mebi          show output in mebibytes
 -g, --gibi          show output in gibibytes
     --tebi          show output in tebibytes
     --pebi          show output in pebibytes
 -h, --human         show human-readable output
     --si            use powers of 1000 not 1024
 -l, --lohi          show detailed low and high memory statistics
 -L, --line          show output on a single line
 -t, --total         show total for RAM + swap
 -v, --committed     show committed memory and commit limit
 -s N, --seconds N   repeat printing every N seconds
 -c N, --count N     repeat printing N times, then exit
 -w, --wide          wide output

     --help     display this help and exit
 -V, --version  output version information and exit

For more details see free(1).
";
fn free_usage() -> ! { let _ = sys::write_all(2, FREE_HELP); cli::exit(1) }

#[derive(Default)]
struct Free { unit: Option<u32>, si: bool, human: bool, line: bool, wide: bool, lohi: bool, total: bool, commit: bool }
impl Free {
    fn scale(&self, kib: u64, out: &mut Vec<u8>) {
        let bytes = kib.wrapping_mul(1024);
        let base = if self.si { 1000u64 } else { 1024 };
        if !self.human {
            return num(out, match self.unit { None => bytes / base, Some(0) => bytes, Some(p) => (bytes as f64 / base.pow(p) as f64) as u64 });
        }
        if bytes == 0 { out.extend(b"0B"); return; }
        let mut divisor = 1;
        for &suffix in b"KMGTP" {
            divisor *= base;
            let n = bytes / divisor;
            if n >= 1000 && suffix != b'P' { continue; }
            // procps fits either one decimal place or three digits, rounding a float to nearest even.
            let scaled = (bytes as f64 / divisor as f64) as f32 as f64 * 10.;
            let whole = scaled as u64;
            let rem = scaled - whole as f64;
            let tenths = whole + u64::from(rem > 0.5 || rem == 0.5 && whole & 1 != 0);
            if tenths <= 99 {
                out.extend([b'0' + (tenths / 10) as u8, b'.', b'0' + (tenths % 10) as u8]);
            } else { num(out, n); }
            out.push(suffix);
            if !self.si { out.push(b'i'); }
            break;
        }
    }

    fn report(&self, out: &mut Vec<u8>) {
        let mem = sys::read_file(b"/proc/meminfo").unwrap_or_else(|e| {
            if e == sys::ENOENT { die(1, &[b"Memory information file /proc/meminfo does not exist"]); }
            die(1, &[b"Unable to create meminfo structure"])
        });
        let (mut total, mut free, mut avail, mut cache, mut shared, mut buffers) = (0, 0, 0, 0, 0, 0);
        let (mut swap, mut unused, mut limit, mut committed) = (0, 0, 0, 0);
        let (mut low, mut lo_free, mut high, mut hi_free) = (0, 0, 0, 0);
        for l in mem.split(|&c| c == b'\n') {
            let Some(i) = rt::memchr(l, b':') else { continue; };
            let v = || value(&l[i + 1..]);
            match &l[..i] {
                b"MemTotal" => total = v(), b"MemFree" => free = v(), b"MemAvailable" => avail = v(),
                b"Cached" | b"SReclaimable" => cache += v(), b"Shmem" => shared = v(), b"Buffers" => buffers = v(),
                b"SwapTotal" => swap = v(), b"SwapFree" => unused = v(), b"CommitLimit" => limit = v(), b"Committed_AS" => committed = v(),
                b"LowTotal" => low = v(), b"LowFree" => lo_free = v(), b"HighTotal" => high = v(), b"HighFree" => hi_free = v(),
                _ => (),
            }
        }
        if avail == 0 || avail > total { avail = free; }
        if low == 0 { low = total; lo_free = free; }
        let used = total.saturating_sub(avail);
        let swapped = swap.saturating_sub(unused);
        if !self.line {
            out.extend(b"               total        used        free      shared");
            out.extend(if self.wide { &b"     buffers       cache"[..] } else { b"  buff/cache" });
            out.extend(b"   available\n");
        }
        let mut cell = Vec::with_capacity(24);
        let mut row = |name: &[u8], data: &[u64]| {
            out.extend(name);
            let padding = if self.line { 1 } else { 9 - name.len() };
            spaces(out, padding);
            for (i, &v) in data.iter().enumerate() {
                cell.clear();
                self.scale(v, &mut cell);
                spaces(out, (11usize.saturating_sub(cell.len())) + usize::from(i > 0));
                out.extend(&cell);
            }
            out.push(if self.line { b' ' } else { b'\n' });
        };
        if self.line {
            row(b"SwapUse", &[swapped]); row(b"CachUse", &[buffers + cache]); row(b" MemUse", &[used]); row(b"MemFree", &[free]);
            out.push(b'\n');
            return;
        }
        if self.wide { row(b"Mem:", &[total, used, free, shared, buffers, cache, avail]); }
        else { row(b"Mem:", &[total, used, free, shared, buffers + cache, avail]); }
        if self.lohi {
            row(b"Low:", &[low, low.saturating_sub(lo_free), lo_free]);
            row(b"High:", &[high, high.saturating_sub(hi_free), hi_free]);
        }
        row(b"Swap:", &[swap, swapped, unused]);
        if self.total { row(b"Total:", &[total + swap, used + swapped, free + unused]); }
        if self.commit { row(b"Comm:", &[limit, committed, limit.wrapping_sub(committed)]); }
    }
}

fn delay(a: &[u8]) -> u64 {
    let s = a.trim_ascii_start();
    let (neg, s) = match s { [b'-', r @ ..] => (true, r), [b'+', r @ ..] => (false, r), _ => (false, s) };
    let mut us = 0.;
    let mut step = 0.;
    for &c in s {
        match c {
            b'0'..=b'9' if step == 0. => us = us * 10. + (c - b'0') as f64 * 1e6,
            b'0'..=b'9' => { us += (c - b'0') as f64 * step; step *= 0.1; }
            b',' | b'.' if step == 0. => step = 1e5,
            _ => die(1, &[b"seconds argument failed: '", a, if step == 0. { b"': Invalid argument" } else { b"'" }]),
        }
    }
    if a.is_empty() { die(1, &[b"seconds argument failed: ''"]); }
    if neg || (us as f32) < 1. { die(1, &[b"seconds argument \x60", a, b"' is not positive number"]); }
    us as f32 as u64
}

pub(super) fn free(args: Args) -> i32 {
    const LONG: &[Long] = &[
        flag("bytes", b'b'), Long("kilo", 257, 0), Long("mega", 258, 0), Long("giga", 259, 0), Long("tera", 260, 0), Long("peta", 261, 0),
        flag("kibi", b'k'), flag("mebi", b'm'), flag("gibi", b'g'), Long("tebi", 262, 0), Long("pebi", 263, 0), flag("human", b'h'),
        Long("si", 264, 0), flag("lohi", b'l'), flag("line", b'L'), flag("total", b't'), flag("committed", b'v'),
        arg("seconds", b's'), arg("count", b'c'), flag("wide", b'w'), Long("help", 265, 0), flag("version", b'V'),
    ];
    let mut opts = Options::new(args, b"cs", b"", LONG, free_usage);
    let mut report = Free::default();
    let (mut interval, mut count) = (None, None);
    while let Some((c, a)) = opts.next() {
        let unit = match c {
            257..=261 => { report.si = true; Some(c - 256) }
            262 | 263 => Some(c - 258),
            _ => b"bkmg".iter().position(|&k| k as u32 == c).map(|i| i as u32),
        };
        if let Some(unit) = unit {
            if report.unit.replace(unit).is_some() { die(1, &[b"Multiple unit options don't make sense."]); }
            continue;
        }
        match c {
            264 => report.si = true,
            265 => { cli::write(FREE_HELP); return 0; }
            _ => match c as u8 {
                b'h' => report.human = true, b'l' => report.lohi = true, b'L' => report.line = true,
                b't' => report.total = true, b'v' => report.commit = true, b'w' => report.wide = true,
                b'V' => return version(),
                b's' => {
                    let us = delay(a.unwrap());
                    if us > u32::MAX as u64 { cli::original(args); }
                    interval = Some(us);
                }
                b'c' => {
                    let a = a.unwrap();
                    let parse = core::str::from_utf8(a.trim_ascii_start()).ok().and_then(|s| s.parse::<i64>().ok());
                    let Some(n) = parse else {
                        if a.is_empty() || a.len() >= 19 { cli::original(args); }
                        die(1, &[b"failed to parse count argument: '", a, b"'"]);
                    };
                    if (n as i32) < 1 { die(1, &[b"failed to parse count argument: '", a, b"': Numerical result out of range"]); }
                    count = Some(n as i32);
                }
                _ => opts.invalid(c),
            }
        }
    }
    if !opts.free.is_empty() { free_usage(); }
    let mut count = count.unwrap_or(if interval.is_some() { -1 } else { 1 });
    let us = interval.unwrap_or(1_000_000) as i64;
    let wait = sys::Timespec { sec: us / 1_000_000, nsec: us % 1_000_000 * 1000 };
    let mut out = Vec::with_capacity(512);
    let mut last = -1;
    loop {
        let sec = sys::now(0).sec;
        if sec != last {
            out.clear();
            report.report(&mut out);
            last = sec;
        }
        cli::write(&out);
        if count == 1 { return 0; }
        if count > 0 { count -= 1; }
        if !report.line { cli::write(b"\n"); }
        unsafe { rt::call(35, &wait as *const _ as usize, 0, 0, 0, 0, 0); } // nanosleep
    }
}
