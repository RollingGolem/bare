use super::*;
use crate::login::{self, Login, Session, SESSIONS, UTMP};
use core::net::{Ipv4Addr, Ipv6Addr};

const HELP: &[u8] = b"
Usage:
 w [options] [user]

Options:
 -c, --container     show container uptime
 -h, --no-header     do not print header
 -u, --no-current    ignore current process username
 -s, --short         short format
 -t, --terminal      show terminals
 -f, --from          toggle remote hostname field (default: off)
 -o, --old-style     old style output
 -i, --ip-addr       display IP address instead of hostname (if possible)
 -p, --pids          show the PID(s) of processes in WHAT

     --help     display this help and exit
 -V, --version  output version information and exit

For more details see w(1).
";
fn usage() -> ! { let _ = sys::write_all(2, HELP); cli::exit(1) }

#[derive(Default)]
struct View {
    short: bool, old: bool, from: bool, ip: bool, pids: bool, any: bool, term: bool,
    userlen: usize, fromlen: usize, width: usize, now: i64,
}

fn padded(out: &mut Vec<u8>, s: &[u8], n: usize) {
    out.extend(&s[..s.len().min(n)]);
    spaces(out, n.saturating_sub(s.len()));
}

fn remote(out: &mut Vec<u8>, r: &Login, ip: bool, width: usize) {
    let mut host = r.host.as_slice();
    let at = out.len();
    if ip && r.addr != [0; 16] {
        let a = Ipv6Addr::from(r.addr);
        let v4 = if r.addr[4..] == [0; 12] { Some(Ipv4Addr::from(<[u8; 4]>::try_from(&r.addr[..4]).unwrap())) }
            else { a.to_ipv4_mapped() };
        let text = v4.map_or_else(|| a.to_string(), |v| v.to_string());
        out.extend(text.bytes().take(width));
        host = rt::memchr(host, b':').map_or(&[][..], |i| {
            if host[i+1..].contains(&b':') { rt::memchr(host, b'%').map_or(&[][..], |j| &host[j..]) } else { &host[i..] }
        });
    }
    for &c in host.iter().take(at + width - out.len()) {
        if !c.is_ascii_graphic() { out.push(b'-'); break; }
        out.push(c);
    }
    if out.len() == at { out.push(b'-'); }
    out.resize(at + width, b' ');
}

fn device(line: &[u8]) -> u32 {
    if line.starts_with(b"/") { if let Some(st) = sys::do_stat(line, true) { return st.rdev as u32; } }
    for dir in [&b"/dev/"[..], b"/dev/tty", b"/dev/pts/"] {
        let mut path = [dir, line].concat();
        path.truncate(31);
        if let Some(st) = sys::do_stat(&path, true) {
            if st.mode & sys::S_IFMT == 0o020000 { return st.rdev as u32; }
        }
    }
    u32::MAX
}

fn terminal(tasks: &[Task], r: &Login) -> Vec<u8> {
    if r.uid.is_some() && !r.line.is_empty() {
        return r.line.iter().copied().take(32).take_while(|&b| b.is_ascii_alphanumeric() || b == b'/').collect();
    }
    let mut name = vec![];
    for (i, t) in tasks.iter().enumerate().filter(|(_, t)| t.ppid == r.pid as u32) {
        if t.tty != 0 { tty(t.tty, &mut name); break; }
        if let Some(u) = tasks[i..].iter().find(|u| u.ppid == t.pid && u.tty != 0) {
            tty(u.tty, &mut name);
            break;
        }
    }
    name
}

impl View {
    fn interval(&self, out: &mut Vec<u8>, sec: i64, part: u64) {
        if sec < 0 { out.extend(b"   ?   "); return; }
        if sec >= 172800 { out.extend(format!(" {:2}days", sec / 86400).bytes()); }
        else if sec > 60 {
            let (a, b) = if sec >= 3600 { (sec / 3600, sec / 60) } else { (sec / 60, sec) };
            out.extend(format!(" {:2}:{:02}", a, b % 60).bytes());
            out.push(if (sec >= 3600) != self.old { b'm' } else { b' ' });
        } else if self.old { spaces(out, 7); }
        else { out.extend(format!(" {:2}.{:02}s", sec, part).bytes()); }
    }
    fn row(&self, out: &mut Vec<u8>, r: &Login, line: &[u8], best: &Task, jcpu: u64, pcpu: u64, buf: &mut Buf) {
        padded(out, &r.name, self.userlen);
        out.push(b' ');
        padded(out, line, 8);
        out.push(b' ');
        if self.from { remote(out, r, self.ip, self.fromlen); }
        if !self.short {
            let t = time::local(r.at);
            let age = self.now - r.at;
            let fmt: &[u8] = if age <= 43200 || t.yday == time::local(self.now).yday { b" %H:%M  " }
                else if age > 6 * 86400 { b" %d%b%y" } else { b" %a%H  " };
            time::strftime(fmt, &t, false, out);
        }
        if !self.term && r.uid.is_none() && r.line.starts_with(b":") { out.extend(b" ?xdm? "); }
        else if line.is_empty() { spaces(out, 7); }
        else {
            let idle = sys::do_stat(&[b"/dev/", line].concat(), true).map_or(0, |s| self.now - s.atime);
            self.interval(out, idle, 0);
        }
        if !self.short {
            self.interval(out, (jcpu / HZ) as i64, jcpu % HZ);
            if pcpu == 0 { out.extend(b"   ?   "); }
            else { self.interval(out, (pcpu / HZ) as i64, pcpu % HZ); }
        }
        let at = out.len();
        if self.pids {
            let pids = if self.term { format!(" {:6}/{:6}", r.pid, best.pid) } else { format!(" {}/{}", r.pid, best.pid) };
            out.extend(pids.bytes());
        }
        let limit = out.len() + 1 + self.width.saturating_sub(out.len() - at);
        out.push(b' ');
        let mut p = Proc::new();
        p.at(best.pid, 0);
        if let Some(s) = p.cmdline(buf) { out.extend(&s[..s.len().min(limit - out.len())]); }
        else { best.brackets(out); out.truncate(limit); }
        out.push(b'\n');
    }
    fn terminals(&self, out: &mut Vec<u8>, tasks: &[Task], buf: &mut Buf) -> Option<()> {
        if tasks.is_empty() { return Some(()); }
        let mut names = ids::Names::default();
        let mut p = Proc::new();
        let boot = sys::read_file(b"/proc/stat").ok().and_then(|s| field(&s, b"btime ").map(value))?;
        let root = ps::systemd::root().unwrap_or_default();
        let records = login::utmp(UTMP)?;
        for group in tasks.chunk_by(|a, b| a.tty == b.tty) {
            let first = &group[0];
            let best = group.iter().rev().max_by_key(|t| t.start)?;
            let mut line = vec![];
            tty(first.tty, &mut line);
            if line == b"?" { return None; }
            let mut id = vec![];
            p.at(best.pid, 0);
            if let Some(cg) = p.read(b"cgroup", buf) { ps::systemd::show(&mut id, b"lsession", cg, &root); }
            let mut row = if !id.is_empty() { Session::read(&id)?.login(&id)? } else {
                let mut r = records.iter().find(|l| matches!(l.kind, 6 | 7) && l.line == line).cloned()
                    .unwrap_or_else(|| Login { pid: -1, ..Login::default() });
                r.name.clear();
                r.at = (boot + first.start / HZ) as i64;
                r
            };
            if row.name.is_empty() {
                let st = sys::do_stat(&[b"/dev/", &line[..]].concat(), true)?;
                if !ids::local(false) || !names.named(false, st.uid) { return None; }
                row.name.extend(names.user(st.uid));
            }
            self.row(out, &row, &line, best, group.iter().map(|t| t.cpu).sum(), first.cpu, buf);
        }
        Some(())
    }
    fn login(&self, out: &mut Vec<u8>, r: &Login, tasks: &[Task], buf: &mut Buf) -> Option<()> {
        let Some(leader) = tasks.iter().find(|t| t.pid == r.pid as u32) else { return Some(()); };
        let line = terminal(tasks, r);
        let dev = if line.is_empty() { u32::MAX } else { device(&line) };
        let mut total = 0;
        let mut best = leader;
        let mut p = Proc::new();
        let uid = if self.any { None } else if r.uid.is_some() { r.uid } else {
            if !ids::local(false) { return None; }
            Some(ids::user(&r.name)?)
        };
        for t in tasks.iter().filter(|t| t.tty == dev) {
            total += t.cpu;
            if t.pgid as i32 != t.tpgid || t.start <= best.start { continue; }
            if let Some(uid) = uid {
                p.at(t.pid, 0);
                let Some(status) = p.read(b"status", buf) else { continue };
                if !words(field(status, b"Uid:")?).take(2).any(|v| number(v) == Some(uid as u64)) { continue; }
            }
            best = t;
        }
        self.row(out, r, &line, best, total, best.cpu, buf);
        Some(())
    }
    fn report(&self, out: &mut Vec<u8>, header: bool, container: bool, user: Option<Arg>) -> Option<()> {
        let mut rows = vec![];
        if !self.term {
            let list = directory(SESSIONS).unwrap_or_default();
            let mut ids = login::sessions(&list).peekable();
            if ids.peek().is_some() {
                for id in ids {
                    let s = Session::read(id)?;
                    if s.get(b"CLASS=").is_empty() { return None; }
                    if !s.user() { continue; }
                    let r = s.login(id)?;
                    if r.name.is_empty() || r.uid.is_none() || r.name.contains(&b'\\') || r.host.contains(&b'\\') { return None; }
                    rows.push(r);
                }
            } else { rows.extend(login::utmp(UTMP)?.into_iter().filter(Login::user)); }
        }
        if header {
            host::summary(out, self.now, host::uptime_ns(container), 0, (!self.term).then_some(rows.len())).ok()?;
            out.push(b'\n');
            padded(out, b"USER", self.userlen);
            out.extend(b" TTY      ");
            if self.from { padded(out, b"FROM", self.fromlen); }
            if self.short { out.extend(b"   IDLE WHAT\n"); } else { out.extend(b" LOGIN@   IDLE   JCPU   PCPU  WHAT\n"); }
        }
        if let Some(u) = user { rows.retain(|r| r.name == u); }
        if !self.term && rows.is_empty() { return Some(()); }
        let mut buf = Buf::new(4096);
        let mut tasks = vec![];
        visit(&processes(), false, |p| {
            if let Some(t) = p.stat(&mut buf) {
                if !self.term || t.tty != 0 && t.ppid > 1 { tasks.push(t); }
            }
            true
        });
        tasks.sort_unstable_by_key(|t| (if self.term { t.tty } else { 0 }, t.start, t.pid));
        if self.term { self.terminals(out, &tasks, &mut buf)?; }
        else { for r in &rows { self.login(out, r, &tasks, &mut buf)?; } }
        Some(())
    }
}

pub(super) fn run(args: Args) -> i32 {
    const LONG: &[Long] = &[
        flag("container", b'c'), flag("no-header", b'h'), flag("no-current", b'u'), flag("short", b's'),
        flag("terminal", b't'), flag("from", b'f'), flag("old-style", b'o'), flag("ip-addr", b'i'),
        flag("pids", b'p'), Long("help", 256, 0), flag("version", b'V'),
    ];
    let mut opt = Options::new(args, b"", b"", LONG, usage);
    let (mut header, mut container) = (true, rt::getenv(b"PROCPS_CONTAINER").is_some());
    let mut v = View::default();
    while let Some((c, _)) = opt.next() {
        if c == 256 { cli::write(HELP); return 0; }
        match c as u8 {
            b'c' => container = true, b'h' => header = false, b'u' => v.any = true, b's' => v.short = true,
            b't' => v.term = true, b'f' => v.from = !v.from, b'o' => v.old = true,
            b'i' => { v.ip = true; v.from = true; }, b'p' => v.pids = true,
            b'V' => cli::original(args),
            _ => opt.invalid(c),
        }
    }
    let mut warn = vec![];
    let mut env = |key, default, max, msg: &[u8]| match rt::getenv(key).map(atoi) {
        Some(n) if (8..=max).contains(&n) => n as usize,
        Some(_) => { warn.push(msg.to_vec()); default }
        None => default,
    };
    v.userlen = env(b"PROCPS_USERLEN", 8, 32, b"User length environment PROCPS_USERLEN must be between 8 and 32, ignoring.\n");
    v.fromlen = env(b"PROCPS_FROMLEN", 16, 256, b"from length environment PROCPS_FROMLEN must be between 8 and 256, ignoring\n");
    let cols = match vmstat::window().1 { 0 => rt::getenv(b"COLUMNS").map_or(512, atoi).clamp(7, 512) as usize, n => n.min(512) };
    let used = 21 + v.userlen + if v.from { v.fromlen } else { 0 } + if v.short { 0 } else { 20 };
    v.width = cols.saturating_sub(used).max(7);
    v.now = sys::now(0).sec;
    let mut out = vec![];
    v.report(&mut out, header, container, opt.free.first().copied()).unwrap_or_else(|| cli::original(args));
    for m in warn { say(&[&m]); }
    cli::write(&out);
    0
}
