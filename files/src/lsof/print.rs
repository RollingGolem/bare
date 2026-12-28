use super::*;

const HEX: &[u8] = b"0123456789abcdef";

fn hex(out: &mut Vec<u8>, n: u64) {
    out.extend(b"0x");
    for k in (0..=(63 - n.max(1).leading_zeros()) / 4).rev() { out.push(HEX[(n >> (4 * k) & 15) as usize]); }
}

fn escaped(out: &mut Vec<u8>, c: u8, command: bool) {
    match c {
        b'\\' => out.extend(b"\\\\"),
        b'\n' => out.extend(b"\\n"),
        b'\t' => out.extend(b"\\t"),
        b'\r' => out.extend(b"\\r"),
        8 => out.extend(b"\\b"),
        12 => out.extend(b"\\f"),
        0..32 => out.extend([b'^', c + 64]),
        33..=126 => out.push(c),
        b' ' if !command => out.push(c),
        _ => out.extend([b'\\', b'x', HEX[c as usize >> 4], HEX[c as usize & 15]]),
    }
}
pub(super) fn escape(out: &mut Vec<u8>, mut s: &[u8]) {
    let utf8 = locale::cur(0).utf8;
    while let Some(&c) = s.first() {
        if c >= 128 && utf8 {
            let (ch, n) = locale::decode(s, 0, true);
            if n > 1 && locale::is(8, ch) { out.extend_from_slice(&s[..n]); s = &s[n..]; continue; }
        }
        escaped(out, c, false);
        s = &s[1..];
    }
}

// Column sizing precedes escaping. lsof counts a high byte as two columns but prints four.
fn command_width(name: &[u8]) -> usize {
    name.iter().map(|&c| match c { b' ' | 127 => 4, 0..32 | b'\\' | 128.. => 2, _ => 1 }).sum()
}

fn command(out: &mut Vec<u8>, name: &[u8], limit: usize) {
    let start = out.len();
    for &c in name {
        let n = out.len();
        escaped(out, c, true);
        if out.len() - start > limit { out.truncate(n); break; }
    }
}

fn size(out: &mut Vec<u8>, n: u64, human: bool) {
    if !human { num(out, n); return; }
    if n < 1024 { num(out, n); out.push(b'B'); return; }
    let unit = (63 - n.leading_zeros()) / 10;
    let shift = 10 * unit;
    let scaled = n as u128 * 10;
    let mut value = (scaled >> shift) as u64;
    let rest = scaled as u64 & ((1 << shift) - 1);
    let half = 1 << (shift - 1);
    value += (rest > half || rest == half && value & 1 != 0) as u64;
    num(out, value / 10);
    out.extend([b'.', b'0' + (value % 10) as u8, b" KMGTPE"[unit as usize]]);
}

fn offset(out: &mut Vec<u8>, n: u64, limit: usize) {
    let mut buf = [0; 20];
    let decimal = digits(n, &mut buf);
    if limit != 0 && decimal.len() > limit { hex(out, n); }
    else { out.extend(b"0t"); out.extend_from_slice(decimal); }
}

fn flags(out: &mut Vec<u8>, n: u32, mode: u8) {
    if mode == b'G' { hex(out, n as u64); out.extend(b";0x0"); return; }
    const NAMES: &[(u32, &[u8])] = &[
        (1, b"W"), (2, b"RW"), (1 << 6, b"CR"), (1 << 7, b"EXCL"), (1 << 8, b"NTTY"), (1 << 9, b"TR"),
        (1 << 10, b"AP"), (1 << 11, b"ND"), (0x101000, b"SYN"), (1 << 13, b"ASYN"), (1 << 14, b"DIR"),
        (1 << 16, b"DTY"), (1 << 17, b"NFLK"), (1 << 18, b"NATM"), (1 << 15, b"LG"), (1 << 19, b"CX"),
        (1 << 21, b"PATH"), (1 << 22, b"TMPF"),
    ];
    let start = out.len();
    for &(mask, name) in NAMES {
        if n & mask == 0 { continue; }
        if out.len() != start { out.push(b','); }
        out.extend_from_slice(name);
    }
}

fn fd(out: &mut Vec<u8>, fd: Fd) {
    match fd {
        Fd::Named(s) => out.extend_from_slice(s),
        Fd::Number(n) if n > 9999 => { out.push(b'*'); out.extend_from_slice(&digits(n as u64 % 1000 + 1000, &mut [0; 20])[1..]); }
        Fd::Number(n) => num(out, n as u64),
    }
}

fn socket_name(out: &mut Vec<u8>, s: &sockets::Socket, fmt: &Format) {
    let end = if fmt.field(b'0') { 0 } else { b'\n' };
    if fmt.table() { s.name(out); }
    else if fmt.field(b'n') { out.push(b'n'); s.name(out); out.push(end); }
    if !s.transport() || !(fmt.states || fmt.queues) || !fmt.table() && !fmt.field(b'T') { return; }
    let state = if fmt.states { s.state() } else { b"" };
    let queues = match s { sockets::Socket::Inet { queues, .. } if fmt.queues => Some(*queues), _ => None };
    if fmt.table() {
        out.push(b' ');
        if state.is_empty() && queues.is_none() { return; }
        out.push(b'(');
        out.extend(state);
        if let Some([rx, tx]) = queues {
            if !state.is_empty() { out.push(b' '); }
            out.extend(b"QR="); num(out, rx as u64);
            out.extend(b" QS="); num(out, tx as u64);
        }
        out.push(b')');
    } else {
        if !state.is_empty() { out.extend(b"TST="); out.extend(state); out.push(end); }
        if let Some([rx, tx]) = queues {
            out.extend(b"TQR="); num(out, rx as u64); out.push(end);
            out.extend(b"TQS="); num(out, tx as u64); out.push(end);
        }
    }
}

pub(super) struct Report {
    pub fmt: Format, users: ids::Names,
    data: Vec<u8>, prefix: Vec<u8>, last: (u32, u32), tasks: bool,
    warnings: Vec<u8>, unknown: bool, numeric_width: bool,
}
impl Report {
    pub fn new(mut fmt: Format, users: ids::Names) -> Self {
        if fmt.field(b'Z') && !sys::selinux() { fmt.fields &= !(1 << b'Z'); }
        Self { fmt, users, data: vec![], prefix: vec![], last: (0, 0), tasks: false, warnings: vec![], unknown: false, numeric_width: false }
    }
    fn end(&mut self) { self.data.push(if self.fmt.field(b'0') { 0 } else { b'\n' }); }
    fn numeric(&mut self, key: u8, n: u64) {
        if self.fmt.field(key) { self.data.push(key); num(&mut self.data, n); self.end(); }
    }
    fn text(&mut self, key: u8, s: &[u8]) {
        if self.fmt.field(key) { self.data.push(key); escape(&mut self.data, s); self.end(); }
    }

    fn warn_user(&mut self, uid: u32) {
        if self.fmt.silent { return; }
        self.warnings.extend(b"lsof: no pwd entry for UID ");
        num(&mut self.warnings, uid as u64);
        self.warnings.push(b'\n');
    }
    pub fn seen(&self, p: &Process) -> bool { self.last == (p.pid, p.tid) }
    pub fn process(&mut self, p: &Process) -> Option<()> {
        if self.seen(p) { return Some(()); }
        self.tasks |= p.tid != 0;
        let prev = self.last.0;
        self.last = (p.pid, p.tid);
        if self.fmt.terse {
            if p.pid != prev { num(&mut self.data, p.pid as u64); self.data.push(b'\n'); }
        } else if self.fmt.table() {
            let b = &mut self.prefix;
            b.clear();
            b.extend(p.command); b.push(0);
            num(b, p.pid as u64); b.push(0);
            if p.tid != 0 { num(b, p.tid as u64); }
            b.push(0); b.extend(p.task); b.push(0);
            if self.fmt.parent { num(b, p.ppid as u64); }
            b.push(0);
            if self.fmt.group { num(b, p.pgid as u64); }
            b.push(0);
            let name = if self.fmt.numeric { None } else { self.users.name(false, p.uid) };
            self.unknown = !self.fmt.numeric && name.is_none();
            if let Some(s) = name { b.extend_from_slice(s); }
            else { self.numeric_width = true; num(b, p.uid as u64); }
            b.push(0);
        } else {
            self.numeric(b'p', p.pid as u64);
            if p.tid != 0 { self.numeric(b'K', p.tid as u64); self.text(b'M', p.task); }
            if self.fmt.field(b'Z') {
                let path = format!("/proc/{}/attr/current", p.pid);
                let label = sys::read_file(path.as_bytes()).ok()?;
                self.text(b'Z', label.strip_suffix(&[0]).unwrap_or(&label));
            }
            self.numeric(b'g', p.pgid as u64);
            self.numeric(b'R', p.ppid as u64);
            self.text(b'c', p.command);
            self.numeric(b'u', p.uid as u64);
            if self.fmt.field(b'L') && !self.fmt.numeric {
                if let Some(s) = self.users.name(false, p.uid) {
                    self.data.push(b'L'); self.data.extend_from_slice(s); self.end();
                } else { self.warn_user(p.uid); }
            }
            if self.fmt.field(b'0') { self.data.push(b'\n'); }
        }
        Some(())
    }

    pub fn file(&mut self, p: &Process, f: &File) -> Option<()> {
        self.process(p)?;
        if self.fmt.terse { return Some(()); }
        let known = !matches!(f.kind, b"" | b"unknown");
        let protocol = f.socket.and_then(sockets::Socket::protocol);
        if self.fmt.table() {
            if self.unknown { self.warn_user(p.uid); }
            let b = &mut self.data;
            b.extend_from_slice(&self.prefix);
            fd(b, f.fd); b.extend([f.access, f.lock, 0]);
            b.extend(if f.kind.is_empty() { b"0000" } else { f.kind }); b.push(0);
            if let Some(n) = f.flags.filter(|_| self.fmt.flags != 0) { flags(b, n, self.fmt.flags); }
            b.push(0);
            if let Some(s) = f.socket { s.device(b, f.key.1); }
            else if known { device(b, f.raw.unwrap_or(f.key.0)); }
            b.push(0);
            if let Some(n) = f.size.filter(|_| !self.fmt.offset) { size(b, n, self.fmt.human); }
            else if let Some(n) = f.offset.filter(|_| !self.fmt.size) { offset(b, n, self.fmt.digits); }
            b.push(0);
            if let Some(n) = f.links.filter(|_| self.fmt.links) { num(b, n as u64); }
            b.push(0);
            if let Some(proto) = protocol { b.extend(proto); }
            else if known { num(b, f.key.1); }
            b.push(0);
            if let Some(s) = f.socket { socket_name(b, s, &self.fmt); }
            else { escape(b, f.name); }
            b.push(0);
        } else {
            let start = self.data.len();
            if self.fmt.field(b'f') { self.data.push(b'f'); fd(&mut self.data, f.fd); self.end(); }
            self.text(b'a', &[f.access]);
            self.text(b'l', &[f.lock]);
            if !f.kind.is_empty() { self.text(b't', f.kind); }
            if let Some(n) = f.flags.filter(|&n| self.fmt.field(b'G') && self.fmt.flags != 0 && (n != 0 || self.fmt.flags != b'g')) {
                self.data.push(b'G'); flags(&mut self.data, n, self.fmt.flags); self.end();
            }
            if let Some(s) = f.socket.filter(|s| s.transport() && self.fmt.field(b'd')) {
                self.data.push(b'd'); s.device(&mut self.data, f.key.1); self.end();
            }
            for (key, dev) in [(b'D', (known && f.socket.is_none()).then_some(f.key.0)), (b'r', f.raw)] {
                if let Some(d) = dev.filter(|_| self.fmt.field(key)) { self.data.push(key); hex(&mut self.data, fs::device(d)); self.end(); }
            }
            if let Some(n) = f.size { self.numeric(b's', n); }
            if let Some(n) = f.offset.filter(|_| self.fmt.field(b'o')) {
                self.data.push(b'o'); offset(&mut self.data, n, self.fmt.digits); self.end();
            }
            if let Some(proto) = protocol { self.text(b'P', proto); }
            else if known { self.numeric(b'i', f.key.1); }
            if let Some(n) = f.links { self.numeric(b'k', n as u64); }
            if let Some(s) = f.socket { socket_name(&mut self.data, s, &self.fmt); }
            else { self.text(b'n', f.name); }
            if self.fmt.field(b'0') && (self.data.len() > start || self.fmt.field(b'T') && f.socket.is_some_and(sockets::Socket::transport)) { self.data.push(b'\n'); }
        }
        Some(())
    }

    pub fn print(&self) {
        // In column mode lsof looks up the user once for sizing and once for printing each row.
        if !self.warnings.is_empty() {
            let _ = sys::write_all(2, &self.warnings);
            if self.fmt.table() { let _ = sys::write_all(2, &self.warnings); }
        }
        if !self.fmt.table() || self.data.is_empty() { cli::write(&self.data); return; }
        let f = &self.fmt;
        let header: [&[u8]; 15] = [
            b"COMMAND", b"PID", if self.tasks { b"TID" } else { b"" }, if self.tasks { b"TASKCMD" } else { b"" },
            if f.parent { b"PPID" } else { b"" }, if f.group { b"PGID" } else { b"" }, b"USER", b"FD  ", b"TYPE",
            if f.flags != 0 { b"FILE-FLAG" } else { b"" }, b"DEVICE",
            if f.size { b"SIZE" } else if f.offset { b"OFFSET" } else { b"SIZE/OFF" },
            if f.links { b"NLINK" } else { b"" }, b"NODE", b"NAME",
        ];
        let mut width = header.map(<[u8]>::len);
        if self.numeric_width { width[6] = 8; }
        width[7] = 0;
        let cells = || self.data[..self.data.len() - 1].split(|&c| c == 0);
        for (k, s) in cells().enumerate() {
            let i = k % header.len();
            let w = match i {
                0 | 3 => command_width(s).min(f.width),
                14 => continue,
                _ => s.len(),
            };
            width[i] = width[i].max(w);
        }
        let mut out = cli::Out::new();
        for (k, s) in header.into_iter().chain(cells()).enumerate() {
            let i = k % header.len();
            if header[i].is_empty() { continue; }
            let b = &mut out.buf;
            if i != 0 { b.push(b' '); }
            if i == 14 {
                b.extend_from_slice(s);
                b.push(b'\n');
                if b.len() >= 128 << 10 { out.flush(); }
            } else if i == 0 || i == 3 {
                let end = b.len() + width[i];
                command(b, s, width[i]);
                b.resize(end, b' ');
            } else {
                b.resize(b.len() + width[i].saturating_sub(s.len()), b' ');
                b.extend_from_slice(s);
            }
        }
        out.flush();
    }
}
