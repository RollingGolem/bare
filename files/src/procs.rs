// Read-only process and system reports.
use bare::{cli::{self, Long, Options}, ids, locale, prelude::*, rt, sys, time};
use crate::{die, say, Buf};

mod host;
mod pgrep;
mod ps;

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];

pub fn main(args: &[&'static [u8]]) -> i32 {
    // Dates, decimal points, regex classes and diagnostics use different locale categories.
    let supported = |s: &[u8]| matches!(s, b"" | b"C" | b"POSIX" | b"en_US")
        || s.strip_prefix(b"C.").or_else(|| s.strip_prefix(b"en_US.")).is_some_and(|c| c.eq_ignore_ascii_case(b"utf-8") || c.eq_ignore_ascii_case(b"utf8"));
    let local = match rt::getenv(b"LC_ALL").filter(|s| !s.is_empty()) {
        Some(value) => supported(value),
        None => [&b"LANG"[..], b"LC_CTYPE", b"LC_COLLATE", b"LC_TIME", b"LC_NUMERIC", b"LC_MESSAGES"]
            .iter().all(|name| rt::getenv(name).is_none_or(supported)),
    };
    if !local || rt::getenv(b"LANGUAGE").is_some_and(|v| !v.is_empty() && !v.starts_with(b"en")) { cli::original(args); }
    match cli::base(args[0]) {
        b"nproc" => host::nproc(args),
        b"free" => host::free(args),
        b"uptime" => host::uptime(args),
        b"pgrep" => pgrep::run(args),
        b"ps" => ps::run(args),
        _ => 127,
    }
}

fn version() -> i32 {
    cli::write(&[cli::base(cli::name()), concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with procps-ng 4.0.6\n").as_bytes()].concat());
    0
}

fn number(s: &[u8]) -> Option<u64> {
    if s.is_empty() { return None; }
    s.iter().try_fold(0u64, |v, &b| b.is_ascii_digit().then(|| v.saturating_mul(10).saturating_add((b - b'0') as u64)))
}

fn decimal(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 { return &buf[i..]; }
    }
}
fn num(out: &mut Vec<u8>, n: u64) { out.extend_from_slice(decimal(n, &mut [0; 20])); }
fn two(out: &mut Vec<u8>, n: u64) { out.extend([b'0' + (n / 10) as u8, b'0' + (n % 10) as u8]); }
fn spaces(out: &mut Vec<u8>, n: usize) { out.resize(out.len() + n, b' '); }

fn words(s: &[u8]) -> impl Iterator<Item = &[u8]> { s.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty()) }
fn field<'a>(buf: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    buf.split(|&c| c == b'\n').find_map(|line| line.strip_prefix(name).map(<[u8]>::trim_ascii))
}
fn value(s: &[u8]) -> u64 { words(s).next().and_then(number).unwrap_or(0) }

fn directory(path: &[u8]) -> Option<Vec<u8>> {
    let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_CLOEXEC | 0o200000, 0) };
    if fd < 0 { return None; }
    let entries = sys::list(fd);
    unsafe { sys::close(fd); }
    entries.ok()
}

// Linux exports start and CPU times at USER_HZ (100 on x86-64).
const HZ: u64 = 100;
fn ticks() -> u64 { let t = sys::now(7); t.sec as u64 * HZ + t.nsec as u64 / 10_000_000 }
fn stat_parts(s: &[u8]) -> Option<(&[u8], &[u8])> {
    let l = rt::memchr(s, b'(')? + 1;
    let r = rt::memrchr(s, b')')?;
    Some((s.get(l..r)?, s.get(r + 2..)?))
}

const ARG_MAX: usize = 128 << 10;

// A reusable pathname and a read buffer shared by the files of all tasks.
struct Proc { pid: u32, tid: u32, path: Vec<u8>, base: usize }
impl Proc {
    fn new() -> Self { Self { pid: 0, tid: 0, path: Vec::with_capacity(64), base: 0 } }
    fn at(&mut self, pid: u32, tid: u32) {
        self.path.clear();
        self.path.extend(b"/proc/");
        num(&mut self.path, pid as u64);
        if tid != 0 {
            self.path.extend(b"/task/");
            num(&mut self.path, tid as u64);
        }
        self.path.push(b'/');
        self.base = self.path.len();
        self.pid = pid;
        self.tid = if tid == 0 { pid } else { tid };
    }
    fn path(&mut self, name: &[u8]) -> &[u8] {
        self.path.truncate(self.base);
        self.path.extend(name);
        self.path.push(0);
        &self.path
    }
    fn read<'a>(&mut self, name: &[u8], buf: &'a mut Buf) -> Option<&'a mut Vec<u8>> {
        let fd = unsafe { sys::open(self.path(name).as_ptr(), sys::O_CLOEXEC, 0) };
        if fd < 0 { return None; }
        let limit = buf.0.capacity().min(ARG_MAX);
        let mut ok = buf.fill(fd, limit).is_ok();
        // A long supplementary group list can span more than one read.
        if ok && buf.0.len() == limit && name == b"status" { ok = sys::read_all(fd, &mut buf.0).is_ok(); }
        unsafe { sys::close(fd); }
        ok.then_some(&mut buf.0)
    }
    fn inode(&mut self, file: &[u8]) -> u64 { sys::stat_at(-100, self.path(file), true).map_or(0, |s| s.ino) }
    fn fds(&mut self) -> u64 { sys::stat_at(-100, self.path(b"fd"), true).map_or(0, |s| s.size as u64) }
    fn owner(&mut self) -> Option<sys::Stat> { sys::stat_at(-100, self.path(b""), true).ok() }
    fn comm<'a>(&mut self, buf: &'a mut Buf) -> Option<&'a [u8]> {
        let b = self.read(b"comm", buf)?;
        if b.last() == Some(&b'\n') { b.pop(); }
        escape(b);
        Some(b)
    }
    fn cmdline<'a>(&mut self, buf: &'a mut Buf) -> Option<&'a [u8]> {
        let b = self.read(b"cmdline", buf)?;
        if b.is_empty() { return None; }
        join_args(b);
        Some(b)
    }
    fn stat(&mut self, buf: &mut Buf) -> Option<Task> {
        let s = self.read(b"stat", buf)?;
        let (name, rest) = stat_parts(s)?;
        let mut comm = name.to_vec();
        escape(&mut comm);
        // Indices are field numbers in proc_pid_stat(5). Fields 4 and up are all decimal.
        let mut n = [0u64; 42];
        let mut pos = 2;
        for v in &mut n[4..] {
            let neg = *rest.get(pos)? == b'-';
            pos += neg as usize;
            let mut x = 0u64;
            while let Some(c @ b'0'..=b'9') = rest.get(pos) {
                x = x.wrapping_mul(10).wrapping_add((c - b'0') as u64);
                pos += 1;
            }
            *v = if neg { x.wrapping_neg() } else { x };
            pos += 1;
        }
        Some(Task {
            pid: self.pid, tid: self.tid, comm, state: rest[0], ppid: n[4] as u32, pgid: n[5] as u32, sid: n[6] as u32,
            tty: n[7] as u32, tpgid: n[8] as i32, flags: n[9], minor: n[10], cminor: n[11], major: n[12], cmajor: n[13],
            cpu: n[14] + n[15], children: n[16] + n[17], priority: n[18] as i32, nice: n[19] as i32, threads: n[20] as u32,
            start: n[22], vsz: n[23] >> 10, rss: n[24] * 4, limit: n[25], code: n[27].saturating_sub(n[26]), stack: n[28],
            sp: n[29], ip: n[30], psr: n[39] as u32, rtprio: n[40] as u32, policy: n[41] as u32,
        })
    }
}

struct Task {
    pid: u32, tid: u32, comm: Vec<u8>, state: u8, ppid: u32, pgid: u32, sid: u32, tty: u32, tpgid: i32,
    flags: u64, minor: u64, cminor: u64, major: u64, cmajor: u64, cpu: u64, children: u64,
    priority: i32, nice: i32, threads: u32, start: u64, vsz: u64, rss: u64, limit: u64,
    code: u64, stack: u64, sp: u64, ip: u64, psr: u32, rtprio: u32, policy: u32,
}
impl Task {
    fn kernel(&self) -> bool { self.pid == 2 || self.ppid == 2 }
    fn no_args(&self) -> bool { self.state == b'Z' || self.flags & 0x00200000 != 0 && self.vsz == 0 }
    fn brackets(&self, out: &mut Vec<u8>) {
        out.push(b'[');
        out.extend(&self.comm);
        out.push(b']');
        if self.state == b'Z' { out.extend(b" <defunct>"); }
    }
}

fn pids(entries: &[u8]) -> impl Iterator<Item = u32> + '_ {
    sys::entries(entries).filter_map(|(_, _, s)| {
        if !s[0].is_ascii_digit() { return None; }
        number(&s[..s.len() - 1]).map(|n| n as u32)
    })
}
fn processes() -> Vec<u32> {
    let list = directory(b"/proc").unwrap_or_else(|| die(1, &[b"cannot read /proc: ", &sys::strerr(sys::errno())]));
    pids(&list).collect()
}
fn visit(list: &[u32], threads: bool, mut f: impl FnMut(&mut Proc) -> bool) {
    let mut p = Proc::new();
    for &pid in list {
        p.at(pid, 0);
        if !threads {
            if !f(&mut p) { break; }
        } else if let Some(tasks) = directory(p.path(b"task")) {
            for tid in pids(&tasks) {
                p.at(pid, tid);
                if !f(&mut p) { return; }
            }
        }
    }
}

fn escape(s: &mut [u8]) {
    let utf8 = locale::cur(0).utf8;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c < 128 {
            if c.is_ascii_control() { s[i] = b'?'; }
            i += 1;
        } else {
            let (ch, n) = locale::decode(s, i, utf8);
            if n == 1 || matches!(ch, 0x80..=0x9f | 0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd) { s[i..i + n].fill(b'?'); }
            i += n;
        }
    }
}

fn join_args(buf: &mut Vec<u8>) {
    buf.truncate(ARG_MAX - 1);
    let len = buf.len();
    while buf.last() == Some(&0) { buf.pop(); }
    if buf.is_empty() { buf.push(b'-'); return; }
    for c in &mut *buf { if matches!(*c, 0 | b'\n') { *c = b' '; } }
    if len == buf.len() && buf.last() == Some(&b' ') { buf.pop(); }
    escape(buf);
}

fn tty(dev: u32, out: &mut Vec<u8>) {
    let (major, minor) = (dev >> 8 & 4095, (dev & 255) | (dev >> 12 & !255));
    let (prefix, n): (&[u8], _) = match major {
        136..=143 => (b"pts/", minor + 256 * (major - 136)),
        4 if minor < 64 => (b"tty", minor),
        4 => (b"ttyS", minor - 64),
        5 if minor == 1 => { out.extend(b"console"); return; }
        166 => (b"ttyACM", minor),
        188 => (b"ttyUSB", minor),
        _ => { out.push(b'?'); return; }
    };
    out.extend(prefix);
    num(out, n as u64);
}

fn id(s: &[u8], group: bool) -> Option<u32> {
    number(s).and_then(|n| n.try_into().ok()).or_else(|| if group { ids::group(s) } else { ids::user(s) })
}
fn hex(s: &[u8]) -> u64 { core::str::from_utf8(s).ok().and_then(|s| u64::from_str_radix(s, 16).ok()).unwrap_or(0) }

const fn flag(name: &'static str, c: u8) -> Long { Long(name, c as u32, 0) }
const fn arg(name: &'static str, c: u8) -> Long { Long(name, c as u32, 1) }

const NAMESPACES: &[Arg] = &[b"ns/cgroup", b"ns/ipc", b"ns/mnt", b"ns/net", b"ns/pid", b"ns/time", b"ns/user", b"ns/uts"];

const SIGNALS: &[&[u8]] = &[
    b"HUP", b"INT", b"QUIT", b"ILL", b"TRAP", b"ABRT", b"BUS", b"FPE", b"KILL", b"USR1", b"SEGV", b"USR2", b"PIPE",
    b"ALRM", b"TERM", b"STKFLT", b"CHLD", b"CONT", b"STOP", b"TSTP", b"TTIN", b"TTOU", b"URG", b"XCPU", b"XFSZ",
    b"VTALRM", b"PROF", b"WINCH", b"IO", b"PWR", b"SYS",
];
