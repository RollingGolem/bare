use super::*;

pub(super) struct Output<'a> {
    pub(super) ps: &'a Ps, pub(super) now: u64, real: i64, boot: i64, today: Option<sys::Tm>, total: u64,
    names: ids::Names, nodes: Vec<i32>, root: OnceCell<Option<Vec<u8>>>, active: usize, wide: bool, rows: usize, out: cli::Out, cell: Vec<u8>,
}

impl<'a> Output<'a> {
    pub(super) fn new(ps: &'a Ps) -> Self {
        let (mut width, mut masks, mut gap) = (0, 0, 0);
        let mut dates = false;
        let mut memory = false;
        for (i, c) in ps.cols.iter().enumerate() {
            let normal = c.key != Literal;
            width += if (c.key.text() || ps.signames && matches!(c.key, Signal(_))) && i+1 == ps.cols.len() { 3 } else { c.width };
            if normal { width += gap; }
            gap = normal as usize;
            masks += matches!(c.key, Signal(_)) as usize;
            dates |= matches!(c.key, Start | ShortStart | BsdStart | LongStart);
            memory |= c.key == Pmem;
        }
        let active = width.clamp(1, ARG_MAX/2).div_ceil(ps.screen) * ps.screen;
        let real = sys::now(0).sec;
        let now = ticks();
        let read = |file: &[u8], key: &[u8]| sys::read_file(file).ok().and_then(|s| field(&s,key).map(value));
        Self {
            ps, now, real, active, wide: width + 7*masks <= active, rows: 0,
            boot: if dates { read(b"/proc/stat", b"btime ").map_or(real-(now/HZ) as i64, |s| s as i64) } else { 0 },
            today: dates.then(|| time::local(real)),
            total: if memory { read(b"/proc/meminfo", b"MemTotal:").unwrap_or(1).max(1) } else { 1 },
            names: ids::Names::default(), nodes: Vec::new(), root: OnceCell::new(), cell: Vec::new(), out: cli::Out::new(),
        }
    }
    pub(super) fn name(&mut self, i: usize, id: u32) -> &[u8] {
        if i < 4 { self.names.user(id) } else { self.names.group(id) }
    }
    pub(super) fn groups(&mut self, out: &mut Vec<u8>, ids: &[u32], named: bool) {
        for &gid in ids {
            if !out.is_empty() { out.push(b','); }
            if named { out.extend(self.name(4, gid)); } else { num(out, gid as u64); }
        }
        if out.is_empty() { out.push(b'-'); }
    }
    pub(super) fn node(&mut self, cpu: u32) -> i32 {
        let i = cpu as usize;
        if i >= 8192 { return -1; }
        if self.nodes.len() <= i { self.nodes.resize(i+1, -2); }
        if self.nodes[i] == -2 {
            let mut path = b"/sys/devices/system/cpu/cpu".to_vec();
            num(&mut path, cpu as u64);
            self.nodes[i] = directory(&path).and_then(|dir| {
                sys::entries(&dir).find_map(|(_, _, s)| number(s[..s.len()-1].strip_prefix(b"node")?))
            }).map_or(-1, |n| n as i32);
        }
        self.nodes[i]
    }
    pub(super) fn show(&mut self, row: &Row, p: &mut Proc, buf: &mut Buf, prefix: &[u8], scope: u8) {
        if self.ps.headers != 1 && (self.rows == 0 || self.ps.headers == 2 && self.rows.is_multiple_of(self.ps.rows-1)) {
            self.line(None, p, buf, &[], 0);
        }
        self.line(Some(row), p, buf, prefix, scope);
        self.rows += 1;
    }
    pub(super) fn finish(mut self) -> i32 {
        if self.rows == 0 && self.ps.headers != 1 { self.line(None, &mut Proc::new(), &mut Buf::new(0), &[], 0); }
        self.out.flush();
        (self.rows == 0) as i32
    }

    fn line(&mut self, row: Option<&Row>, p: &mut Proc, buf: &mut Buf, prefix: &[u8], scope: u8) {
        let mut cell = core::mem::take(&mut self.cell);
        let ps = self.ps;
        // Overflow borrows the following columns' padding, but leaves a gap.
        let (mut correct, mut actual, mut gap) = (0usize, 0usize, 0usize);
        for (i, c) in ps.cols.iter().enumerate() {
            let next = ps.cols.get(i+1);
            let k = c.key;
            let wide = matches!(k, Signal(_)) && self.wide && !ps.signames;
            let at = correct.max(actual + gap);
            let right = if next.is_some() { c.width } else { self.active.wrapping_sub(at) }.min(ARG_MAX-1);
            cell.clear();
            let cells = match row {
                None => { cell.extend(c.title); cell.len() }
                Some(_) if scope != 0 && k.scope() != 0 && k.scope() != scope => { cell.push(b'-'); 1 }
                Some(_) if k == Literal => { cell.extend(c.title); cell.len() }
                Some(row) => {
                    let prefix = if prefix.len() <= right { prefix } else { &prefix[..right - right % ps.forest as usize] };
                    if matches!(k, Comm | Cmd | Fname) { cell.extend(prefix); }
                    self.value(&mut cell, k, row, p, buf, right);
                    if k.text() || k == Wchan { fit(&mut cell, right) }
                    else if k == Fname { fit(&mut cell, right.min(8+prefix.len())) + right.saturating_sub(8+prefix.len()) }
                    else { cell.len() }
                }
            };
            if (k.text() || k == Wchan && !ps.numeric) && (if next.is_none() { at } else { actual }) == self.active {
                cell.truncate(1);
            }
            let pad = if k.left(ps.numeric) || ps.signames && matches!(k, Signal(_)) { 0 } else if matches!(k, Signal(_)) {
                (if wide {16usize} else {9}).saturating_sub(cells)
            } else { c.width.saturating_sub(cells) };
            let n = if ps.delim != 0 { gap } else { (correct+pad).saturating_sub(actual).clamp(gap,144) };
            let out = &mut self.out.buf;
            out.resize(out.len()+n, if ps.delim != 0 { ps.delim } else { b' ' });
            out.extend_from_slice(&cell);
            actual += n + cells;
            gap = (k != Literal && next.is_some_and(|n| n.key != Literal)) as usize;
            correct += c.width + gap + 7 * wide as usize;
        }
        self.cell = cell;
        self.out.put(b"\n");
    }

    fn value(&mut self, out: &mut Vec<u8>, k: Key, row: &Row, p: &mut Proc, buf: &mut Buf, right: usize) {
        let t = &row.task;
        let ps = self.ps;
        let elapsed = self.now.saturating_sub(t.start) / HZ;
        match k {
            Pid => num(out, t.pid as u64), Tid => num(out, t.tid as u64), Ppid => num(out, t.ppid as u64),
            Pgid => num(out, t.pgid as u64), Sid => num(out, t.sid as u64), Tpgid => signed(out, t.tpgid),
            Threads => num(out, t.threads as u64), Flags => num(out, t.flags >> 6 & 7),
            Tty | ShortTty => {
                tty(t.tty, out);
                if k == ShortTty {
                    if out.starts_with(b"pts/") { out.drain(..4); }
                    else if out.starts_with(b"tty") { out.drain(..3); }
                }
            }
            State => out.push(t.state),
            Stat => {
                out.push(t.state);
                if t.nice < 0 { out.push(b'<'); } else if t.nice > 0 { out.push(b'N'); }
                if row.locked { out.push(b'L'); }
                if t.sid == t.pid { out.push(b's'); }
                if t.threads > 1 { out.push(b'l'); }
                if t.tpgid == t.pgid as i32 { out.push(b'+'); }
            }
            Id(i, named) => {
                let id = row.ids[i];
                if named && !ps.numeric {
                    let name = self.name(i, id);
                    if name.len() <= right { out.extend(name); }
                    else if right > 0 && name[right-1] < 127 { out.extend(&name[..right-1]); out.push(b'+'); }
                    else { num(out, id as u64); }
                } else { num(out, id as u64); }
            }
            Groups(named) => self.groups(out, &row.groups, named),
            Comm | Cmd | Fname => {
                if k == Cmd && !ps.short || k == Comm && ps.full {
                    if !t.no_args() && p.cmdline(buf).is_some() { out.extend_from_slice(&buf.0); } else { t.brackets(out); }
                } else {
                    out.extend(&t.comm);
                    if t.state == b'Z' && k != Fname { out.extend(b" <defunct>"); }
                }
                if ps.environment && k != Fname && fit(out, right)+1 < right { environment(out, p, buf); }
            }
            Environ => environment(out, p, buf),
            Time => duration(out, t.cpu / HZ, true),
            Times => num(out, t.cpu / HZ),
            BsdTime => {
                let used = (t.cpu + if ps.cumulative { t.children } else { 0 }) / HZ;
                padded(out, used / 60, 3);
                out.push(b':');
                two(out, used%60);
            }
            Elapsed => duration(out, elapsed, false),
            Seconds => num(out, elapsed),
            Percent | Cpu | Permille => {
                let cpu = row.utilization(self.now, ps.cumulative);
                let n = (cpu*10.) as u64;
                if k == Cpu { padded(out, (cpu as u64).min(99), 2); }
                else if k == Permille { padded(out, n.min(999), 3); }
                else if n > 999 { num(out, n/10); }
                else { tenths(out, n); }
            }
            Util(children) => {
                let cpu = row.utilization(self.now, children);
                let n = if cpu > 99. { 99999 } else { (cpu * 1000. + 0.5) as u64 };
                num(out, n/1000);
                out.extend([b'.', b'0'+(n/100%10) as u8]);
                two(out, n%100);
            }
            Start | ShortStart | BsdStart | LongStart => {
                let start = self.boot + (t.start/HZ) as i64;
                let date = time::local(start);
                let now = self.today.as_ref().unwrap();
                let fmt: &[u8] = match k {
                    ShortStart if now.year != date.year => b"%Y",
                    ShortStart if now.yday != date.yday => b"%b%d",
                    ShortStart => b"%H:%M",
                    Start if self.real - start >= 86400 => b"  %b %d",
                    Start => b"%T",
                    BsdStart if self.real - start > 86400 => b"%b %e",
                    BsdStart => b" %H:%M",
                    _ => ps.date,
                };
                time::strftime(fmt, &date, locale::cur(2).iso, out);
                if out.len() >= 240 { out.clear(); }
            }
            Rss | SgiRss => num(out, t.rss),
            Pmem => {
                let n = (t.rss * 1000 / self.total).min(999);
                if n < 100 { out.push(b' '); }
                tenths(out, n);
            }
            Vsz | Vsize => num(out, t.vsz), Bytes => num(out, t.vsz << 10), Size => num(out, row.size), Sz => num(out, t.vsz / 4),
            Text => num(out, t.code >> 10), Data => num(out, (t.vsz << 10).saturating_sub(t.code) >> 10),
            Limit if t.limit == u64::MAX => out.extend(b"xx"), Limit => padded(out, t.limit >> 10, 5),
            Minor => num(out, t.minor + if ps.cumulative { t.cminor } else { 0 }),
            Major => num(out, t.major + if ps.cumulative { t.cmajor } else { 0 }),
            Pri(base, rev) => signed(out, if rev { base-t.priority } else { base+t.priority }),
            Nice if matches!(t.policy, 0 | 3 | u32::MAX) => signed(out, t.nice),
            Rt if !matches!(t.policy, 0 | u32::MAX) => num(out, t.rtprio as u64),
            Policy if t.policy != u32::MAX => num(out, t.policy as u64),
            Class(_) => out.extend(class(t.policy)),
            Running if t.state != b'R' => out.push(b'*'),
            Processor | Running => num(out, t.psr as u64),
            Numa => signed(out, self.node(t.psr)),
            Signal(i) if ps.signames && right > 0 => signames(out, row.masks[i], right),
            Signal(i) => mask(out, row.masks[i], self.wide),
            Mask => mask(out, row.masks[5], true),
            Caps => capabilities(out, row.masks[5]),
            Pointer(i) => mask(out, [t.stack, t.ip, t.sp][i as usize], true),
            Sample(i) => {
                let values: &[Arg] = match i {
                    0 => &[b"tty7", b"pts/9999", b"iseries/vtty42", b"ttySMX0", b"3270/tty4"],
                    1 => &[b"tty7", b"pts/9999", b"ttySMX0", b"3270/tty4"],
                    2 => &[b"999-23:59:59", b"99-23:59:59", b"9-23:59:59", b"59:59"],
                    3 => &[b"999-23:59:59", b"99-23:59:59", b"9-23:59:59"],
                    4 => &[b"[123456789-12345] <defunct>", b"ps", b"123456789-123456"],
                    _ => &[b"unlimited", b"[123456789-12345] <defunct>", b"ps", b"123456789-123456"],
                };
                let until_header = if ps.headers == 2 { ps.rows - 1 - self.rows % (ps.rows - 1) }
                    else { (u32::MAX - ps.headers as u32).wrapping_sub(self.rows as u32) as usize };
                out.extend(values[until_header % values.len()]);
            }
            Io(_) | Smap(_) => num(out, row.counter(k, p, buf)),
            Nice | Rt | Policy | Noop | Placeholder | Literal => out.push(b'-'),
            _ => self.extra(out, k, row, p, buf),
        }
    }

    pub(super) fn extra(&self, out: &mut Vec<u8>, k: Key, row: &Row, p: &mut Proc, buf: &mut Buf) {
        match k {
            Exe => readlink(out, p.path(b"exe")),
            Label => if let Some(s) = p.read(b"attr/current", buf) {
                out.extend(s.iter().copied().take_while(|&b| (32..127).contains(&b)));
            }
            Wchan => if let Some(s) = p.read(b"wchan", buf).filter(|s| !s.is_empty()) {
                let s = s.strip_prefix(b".").unwrap_or(s);
                if s != b"0" { out.extend(s.iter().skip_while(|&&c| c == b'_')); }
            } else { out.push(b'?'); }
            Systemd(name) => {
                if let Some(root) = self.root.get_or_init(systemd::root) {
                    systemd::show(out, name, snapshot(&row.cgroup, b"cgroup", p, buf), root);
                }
            }
            Cgroup | Cgname => {
                let s = snapshot(&row.cgroup, b"cgroup", p, buf);
                for item in s.split(|&b| b == b'\n') {
                    if item.is_empty() || item.ends_with(b"/") { continue; }
                    if !out.is_empty() { out.push(b','); }
                    out.extend(item);
                }
                if k == Cgname {
                    if let Some(i) = sys::find(out, b":name=") { out.drain(..i+6); }
                }
                escape(out);
            }
            Docker | Lxc => {
                let s = snapshot(&row.cgroup, b"cgroup", p, buf);
                let prefixes: &[Arg] = if k == Docker { &[b"/docker-", b"/docker/"] } else { &[b"lxc.payload.", b"lxc.payload/", b"lxc/"] };
                for &prefix in prefixes {
                    let Some(i) = sys::find(s, prefix) else { continue; };
                    let mut name = s[i+prefix.len()..].split(|&b| b == b'\n').next().unwrap();
                    if k == Docker {
                        if name.iter().take_while(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()).count() == 64 {
                            out.extend(&name[..12]);
                        }
                    } else {
                        while let Some(i) = sys::find(name, prefix) { name = &name[i+prefix.len()..]; }
                        out.extend(name.split(|&b| b == b'/').next().unwrap());
                    }
                    break;
                }
            }
            Auto(nice) => {
                let d: &[u8] = if nice { b"0" } else { b"-1" };
                out.extend(p.read(b"autogroup", buf).and_then(|s| {
                    let mut items = words(s.strip_prefix(b"/autogroup-")?);
                    items.nth(if nice { 2 } else { 0 })
                }).unwrap_or(d));
            }
            Ns(file) => { let ino = p.inode(file); if ino != 0 { num(out, ino); } }
            Fds => num(out, p.fds()),
            File(name) => {
                if let Some(s) = p.read(name, buf) {
                    let s = s.trim_ascii();
                    if name != b"loginuid" || s != b"4294967295" { out.extend(s); }
                } else if name != b"loginuid" { out.push(b'0'); }
            }
            _ => (),
        }
        if out.is_empty() { out.push(b'-'); }
    }
}

pub(super) fn readlink(out: &mut Vec<u8>, path: &[u8]) {
    out.reserve(4096);
    let n = unsafe { rt::call(89, path.as_ptr() as usize, out.as_mut_ptr() as usize, 4096, 0, 0, 0) };
    if n > 0 { unsafe { out.set_len(n as usize); } escape(out); }
}

pub(super) fn class(policy: u32) -> Arg {
    match policy {
        0 => b"TS", 1 => b"FF", 2 => b"RR", 3 => b"B", 4 => b"ISO", 5 => b"IDL", 6 => b"DLN",
        7 => b"#7", 8 => b"#8", 9 => b"#9", u32::MAX => b"-", _ => b"?",
    }
}
pub(super) fn signed(out: &mut Vec<u8>, n: i32) {
    if n < 0 { out.push(b'-'); }
    num(out, n.unsigned_abs() as u64);
}
fn padded(out: &mut Vec<u8>, n: u64, width: usize) {
    let mut b = [0; 20];
    let digits = decimal(n, &mut b);
    spaces(out, width.saturating_sub(digits.len()));
    out.extend(digits);
}
fn tenths(out: &mut Vec<u8>, n: u64) {
    num(out, n/10);
    out.extend([b'.', b'0' + (n%10) as u8]);
}
fn duration(out: &mut Vec<u8>, s: u64, hours: bool) {
    if s >= 86400 { num(out, s/86400); out.push(b'-'); }
    if hours || s >= 3600 { two(out, s/3600%24); out.push(b':'); }
    two(out, s/60%60);
    out.push(b':');
    two(out, s%60);
}
fn mask(out: &mut Vec<u8>, n: u64, wide: bool) {
    if !wide && n > u32::MAX as u64 { out.push(b'<'); }
    for i in (0..if wide { 16 } else { 8 }).rev() { out.push(b"0123456789abcdef"[(n >> (i*4) & 15) as usize]); }
}

// Text columns count terminal cells, never split a UTF-8 character.
fn fit(s: &mut Vec<u8>, limit: usize) -> usize {
    if s.is_ascii() || !locale::cur(0).utf8 { s.truncate(limit); return s.len(); }
    let (mut i, mut w) = (0, 0);
    while i < s.len() {
        let (c, n) = locale::decode(s, i, true);
        let width = match c {
            0x300..=0x36f | 0x591..=0x5bd | 0x64b..=0x65f | 0x200b..=0x200f | 0x20d0..=0x20ff | 0xfe00..=0xfe0f => 0,
            0x1100..=0x115f | 0x2e80..=0x303e | 0x3041..=0x4dbf | 0x4e00..=0xa4cf | 0xa960..=0xa97c | 0xac00..=0xd7a3 |
            0xf900..=0xfaff | 0xfe30..=0xfe6f | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1f64f | 0x1f680..=0x1f6ff |
            0x1f900..=0x1f9ff | 0x1fa70..=0x1faff | 0x20000..=0x3fffd => 2,
            _ => 1,
        };
        if w + width > limit { break; }
        w += width;
        i += n;
    }
    s.truncate(i);
    w
}

fn signames(out: &mut Vec<u8>, bits: u64, width: usize) {
    // Procps also tests signal zero against the top bit on x86.
    for sig in 0u32..=64 {
        if bits & 1u64.wrapping_shl(sig.wrapping_sub(1)) == 0 { continue; }
        let start = out.len();
        if start != 0 { out.push(b','); }
        let first = out.len();
        match sig {
            0 => out.extend(b"BOGUS_-65"),
            29 => out.extend(b"POLL"),
            1..=31 => out.extend(SIGNALS[sig as usize - 1]),
            32 | 33 => { out.extend(b"LIBC+"); two(out, sig as u64 - 32); }
            34 => out.extend(b"RTMIN"),
            64 => out.extend(b"RTMAX"),
            _ => { out.extend(b"RTMIN+"); two(out, sig as u64 - 34); }
        }
        if out.len() - first + 1 >= width - start { out.truncate(start); out.push(b'+'); break; }
    }
    if out.is_empty() && width > 1 { out.push(b'-'); }
}

fn environment(out: &mut Vec<u8>, p: &mut Proc, buf: &mut Buf) {
    let Some(s) = p.read(b"environ", buf) else { return; };
    join_args(s);
    if s != b"-" {
        if !out.is_empty() { out.push(b' '); }
        out.extend_from_slice(s);
    }
}

fn capabilities(out: &mut Vec<u8>, bits: u64) {
    const NAMES: &[u8] = b"chown dac_override dac_read_search fowner fsetid kill setgid setuid setpcap linux_immutable \
        net_bind_service net_broadcast net_admin net_raw ipc_lock ipc_owner sys_module sys_rawio sys_chroot sys_ptrace \
        sys_pacct sys_admin sys_boot sys_nice sys_resource sys_time sys_tty_config mknod lease audit_write audit_control \
        setfcap mac_override mac_admin syslog wake_alarm block_suspend audit_read perfmon bpf checkpoint_restore";
    if bits == 0 { out.push(b'-'); }
    else if bits == (1u64 << 41)-1 { out.extend(b"full"); }
    else {
        for (i, name) in words(NAMES).enumerate() {
            if bits & (1 << i) == 0 { continue; }
            if name.len()+1 + out.len() >= 240 { out.push(b'+'); break; }
            if !out.is_empty() { out.push(b','); }
            out.extend(name);
        }
    }
}
