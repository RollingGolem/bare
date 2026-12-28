use super::*;
use super::diag::{word, Socket};
use super::names::{Services, Users};

const HEADER: [Arg; 10] = [b"Netid", b"State", b"Recv-Q", b"Send-Q", b"Local Address:", b"Port",
    b"Peer Address:", b"Port", b"Process", b""];
const STATE: &[Arg] = &[b"UNKNOWN", b"ESTAB", b"SYN-SENT", b"SYN-RECV", b"FIN-WAIT-1", b"FIN-WAIT-2",
    b"TIME-WAIT", b"UNCONN", b"CLOSE-WAIT", b"LAST-ACK", b"LISTEN", b"CLOSING", b"UNDEF", b"UNDEF"];

fn screen() -> Option<usize> {
    let mut size = [0u16; 4];
    if unsafe { rt::call(16, 1, 0x5413, size.as_mut_ptr() as usize, 0, 0, 0) } == 0 && size[1] != 0 {
        return Some(size[1] as usize);
    }
    let n = rt::getenv(b"COLUMNS")?.trim_ascii_start();
    let n = n.strip_prefix(b"+").unwrap_or(n);
    let width = decimal(&n[..n.iter().take_while(|b| b.is_ascii_digit()).count()])?;
    (width > 0 && width <= i32::MAX as u32).then_some(width as usize)
}

fn gap(i: usize) -> bool { matches!(i, 1..=4 | 6) }

// All fields share one byte buffer. Keep lengths for replay after measuring the widths.
struct Row { pos: usize, len: [u16; 10] }
struct Table {
    enabled: [bool; 10], rows: Vec<Row>, text: Vec<u8>, start: usize,
}

impl Table {
    fn new(c: &Config) -> Table {
        let mut t = Table {
            enabled: [!c.tables.is_power_of_two(), !c.states.is_power_of_two(), !c.no_queues,
                !c.no_queues, true, true, true, true, c.processes, true],
            rows: Vec::new(), text: Vec::new(), start: 0,
        };
        if !c.no_header {
            t.begin();
            for (i, s) in HEADER.iter().enumerate() { t.text.extend(*s); t.field(i); }
        }
        t
    }

    fn begin(&mut self) {
        self.rows.push(Row { pos: self.start, len: [0;10] });
    }

    fn field(&mut self, i: usize) {
        let len = if self.enabled[i] { (self.text.len() - self.start).min(65535) } else { 0 };
        self.start += len;
        self.text.truncate(self.start);
        self.rows.last_mut().unwrap().len[i] = len as u16;
    }

    // iproute2 renders at the end of the first row reaching its fifth 1 MiB
    // chunk. Each chunk has a 16-byte header and two-byte aligned tokens.
    fn batch_len(&self, rows: &[Row]) -> usize {
        const SIZE: usize = 1 << 20;
        if self.text.len() + self.rows.len()*30 < 3*SIZE { return rows.len(); }
        let (mut chunk, mut used) = (1, 16);
        for (j, row) in rows.iter().enumerate() {
            for (i, len) in row.len.into_iter().enumerate() {
                if !self.enabled[i] { continue; }
                let n = len as usize;
                if used + 2 + n >= SIZE && (n > 0 || used + 2 > SIZE) {
                    used = 16;
                    chunk += 1;
                }
                used += 2 + n.next_multiple_of(2);
            }
            if chunk == 5 { return j+1; }
        }
        rows.len()
    }

    fn render(self) {
        let screen = screen();
        let mut widths = [0; 10];
        let mut rows = self.rows.as_slice();
        while !rows.is_empty() {
            let (batch, rest) = rows.split_at(self.batch_len(rows));
            // The last detail field is only measured once another row starts.
            for (j, row) in batch.iter().enumerate() {
                let count = if j+1 == batch.len() { 9 } else { 10 };
                for (w, &n) in widths.iter_mut().zip(&row.len[..count]) { *w = (*w).max(n as usize); }
            }
            self.print(batch, widths, screen);
            rows = rest;
        }
    }

    fn print(&self, rows: &[Row], mut widths: [usize;10], screen: Option<usize>) {
        let mut first = true;
        for (i, w) in widths.iter_mut().enumerate() {
            if *w == 0 { continue; }
            if !first && gap(i) { *w += 1; }
            if let Some(cols) = screen { *w = (*w).min(cols); }
            first = false;
        }
        if let Some(cols) = screen {
            // Distribute spare space on each terminal line from right to left.
            let (mut start, mut len, mut count) = (0, 0, 0);
            for i in 0..=10 {
                let width = widths.get(i).copied().unwrap_or(0);
                if i == 10 || len + width > cols {
                    let mut spare = cols - len;
                    for n in widths[start..i].iter_mut().rev().filter(|n| **n > 0) {
                        let add = spare.div_ceil(count);
                        *n += add;
                        spare -= add;
                        count -= 1;
                    }
                    start = i;
                    len = 0;
                }
                len += width;
                if width != 0 { count += 1; }
            }
        }
        let last = if self.enabled[8] { 8 } else { 7 };
        let mut out = Vec::with_capacity(4096);
        for row in rows {
            let mut first = true;
            let mut pos = row.pos;
            for (i, len) in row.len.into_iter().enumerate() {
                if !self.enabled[i] { continue; }
                let len = len as usize;
                let space = !first && gap(i);
                if space { out.push(b' '); }
                first = false;
                let pad = widths[i].saturating_sub(len + space as usize);
                let right = i == 4 || i == 6;
                if right { spaces(&mut out, pad); }
                out.extend_from_slice(&self.text[pos..pos+len]);
                pos += len;
                if !right && (screen.is_some() || i != last) { spaces(&mut out, pad); }
            }
            out.push(b'\n');
            if out.len() >= 65536 { let _ = sys::write_all(1, &out); out.clear(); }
        }
        let _ = sys::write_all(1, &out);
    }
}

fn spaces(out: &mut Vec<u8>, n: usize) {
    let mut left = n;
    while left > 65536 {
        out.resize(out.len() + 65536, b' ');
        let _ = sys::write_all(1, out);
        out.clear();
        left -= 65536;
    }
    out.resize(out.len() + left, b' ');
}

pub(super) fn ipv4(out: &mut Vec<u8>, addr: &[u8]) {
    for (i, &n) in addr[..4].iter().enumerate() {
        if i > 0 { out.push(b'.'); }
        num(out, n as u64);
    }
}

pub(super) fn hex(out: &mut Vec<u8>, n: u64, width: usize) {
    let digits = (64 - n.leading_zeros() as usize).div_ceil(4).max(width).max(1);
    for i in (0..digits).rev() { out.push(b"0123456789abcdef"[((n >> (i*4)) & 15) as usize]); }
}

pub(super) fn ipv6(out: &mut Vec<u8>, addr: &[u8]) {
    let (mut run, mut best, mut end) = (0, 1, 0);
    let words = addr.as_chunks::<2>().0;
    for (i, w) in words.iter().enumerate() {
        if *w == [0;2] { run += 1; } else { run = 0; }
        if run > best { best = run; end = i+1; }
    }
    let mut i = 0;
    while i < 8 {
        if i+best == end { out.extend(b"::"); i = end; continue; }
        if i != 0 && i != end { out.push(b':'); }
        if i == 6 && (end == 6 && best == 6 || end == 5 && best == 5 && words[5] == [255;2]) {
            ipv4(out, &addr[12..]);
            break;
        }
        hex(out, u16::from_be_bytes(words[i]) as u64, 0);
        i += 1;
    }
}

fn netid(s: &Socket) -> Arg {
    match s.db {
        TCP => b"tcp", UDP => b"udp", DCCP => b"dccp", SCTP => b"sctp", MPTCP => b"mptcp",
        U_STR => b"u_str", U_DGR => b"u_dgr", U_SEQ => b"u_seq", NETLINK => b"nl",
        P_DGR => b"p_dgr", P_RAW => b"p_raw", V_DGR => b"v_dgr", V_STR => b"v_str", XDP => b"xdp",
        _ => match s.attr[10].first().copied().unwrap_or(255) {
            0 => b"raw", 6 => b"tcp", 17 => b"udp", 33 => b"dccp", 58 => b"icmp6", 132 => b"sctp", _ => b"???",
        }
    }
}

pub(super) struct Output<'a> {
    c: &'a Config, table: Table, users: Option<Users>, services: Services,
    interfaces: Vec<(u32, Vec<u8>)>, groups: details::Groups, tcp6: Vec<Row>, sctp_ino: u32,
}

impl<'a> Output<'a> {
    pub fn new(c: &'a Config) -> Self {
        Self { c, table: Table::new(c), users: None, services: Services::default(),
            interfaces: Vec::new(), groups: details::Groups::default(), tcp6: Vec::new(), sctp_ino: 0 }
    }

    fn iface(&mut self, index: u32) {
        let k = self.interfaces.binary_search_by_key(&index, |e| e.0).unwrap_or_else(|i| {
            self.interfaces.insert(i, (index, names::device(index)));
            i
        });
        self.table.text.extend(&self.interfaces[k].1);
    }

    fn inet(&mut self, s: &Socket, end: usize) -> Option<()> {
        let addr = s.addr[end];
        let port = s.port[end] as u32;
        if s.af == V4 { ipv4(&mut self.table.text, addr); }
        else if addr == [0;16] && s.attr[11].first() != Some(&1) { self.table.text.push(b'*'); }
        else {
            self.table.text.push(b'[');
            ipv6(&mut self.table.text, addr);
            self.table.text.push(b']');
        }
        if end == 0 && s.iface != 0 { self.table.text.push(b'%'); self.iface(s.iface); }
        self.table.text.push(b':');
        self.table.field(4 + end*2);
        let out = &mut self.table.text;
        if port == 0 { out.push(b'*'); }
        else if self.c.numeric { num(out, port as u64); }
        else {
            let db = if matches!(s.db, TCP | UDP | RAW) { s.db }
                else { [TCP, UDP, RAW].into_iter().find(|db| self.c.tables & db != 0).unwrap_or(0) };
            if let Some(name) = self.services.name(port, db) { out.extend(name); }
            else {
                if db == RAW { out.extend(b"ipproto-"); }
                num(out, port as u64);
            }
        }
        self.table.field(5 + end*2);
        Some(())
    }

    fn netlink(&mut self, s: &Socket) {
        let t = &mut self.table;
        let protocol = s.raw[2] as usize;
        let name = names::PROTOCOLS.get(protocol).copied().unwrap_or_default();
        if self.c.numeric || name.is_empty() { num(&mut t.text, protocol as u64); } else { t.text.extend(name); }
        t.text.push(b':');
        t.field(4);
        let pid = s.port[0];
        if pid == -1 { t.text.push(b'*'); }
        else if !self.c.numeric && pid == 0 { t.text.extend(b"kernel"); }
        else {
            if !self.c.numeric && pid > 0 {
                if let Some(name) = names::task(pid as u32) { t.text.extend(&name); t.text.push(b'/'); }
            }
            signed(&mut t.text, pid);
        }
        t.field(5);
        if s.raw[3] == 1 {
            signed(&mut t.text, word(s.raw, 12) as i32);
            t.text.push(b':');
            t.field(6);
            signed(&mut t.text, word(s.raw, 8) as i32);
        } else { t.text.push(b'*'); t.field(6); }
        t.field(7);
    }

    fn link(&mut self, s: &Socket) -> Option<()> {
        if s.af == LINK {
            let p = word(s.addr[0], 0);
            if p == 3 { self.table.text.push(b'*'); }
            else if let Some(i) = names::ETHER.binary_search_by_key(&p, |e| e.0).ok().filter(|_| !self.c.numeric) {
                self.table.text.extend(names::ETHER[i].1);
            } else {
                self.table.text.push(b'[');
                num(&mut self.table.text, p as u64);
                self.table.text.push(b']');
            }
            self.table.text.push(b':');
            self.table.field(4);
            if s.iface == 0 { self.table.text.push(b'*'); } else { self.iface(s.iface); }
        } else if s.iface != 0 {
            self.iface(s.iface);
            self.table.text.push(b':');
            self.table.field(4);
            self.table.text.push(b'q');
            signed(&mut self.table.text, s.port[0]);
        } else { self.table.text.push(b'*'); self.table.field(4); }
        self.table.field(5);
        self.table.text.push(b'*');
        self.table.field(6);
        self.table.field(7);
        Some(())
    }

    pub fn row(&mut self, s: &Socket) -> Option<()> {
        let t = &mut self.table;
        t.begin();
        if s.db == SCTP && s.ino != 0 && s.ino == self.sctp_ino {
            t.text.extend(b"`- ");
            t.text.extend(*details::SCTP_STATE.get(s.state as usize)?);
        } else {
            t.text.extend(netid(s));
            t.field(0);
            t.text.extend(*STATE.get(s.state as usize)?);
        }
        if s.db == SCTP { self.sctp_ino = s.ino; }
        t.field(1);
        for (i, &n) in s.queue.iter().enumerate() {
            signed(&mut t.text, n as i32);
            t.text.resize(t.text.len().max(t.start + 6), b' ');
            t.field(2+i);
        }
        match s.af {
            V4 | V6 => { self.inet(s, 0)?; self.inet(s, 1)?; }
            NL => self.netlink(s),
            LOCAL | VM => for i in 0..2 {
                if s.af == LOCAL {
                    if s.addr[i].is_empty() { t.text.push(b'*'); } else { t.text.extend(s.addr[i]); }
                    t.text.push(b' ');
                } else {
                    let id = word(s.addr[i], 0);
                    if id == u32::MAX { t.text.push(b'*'); } else { num(&mut t.text, id as u64); }
                    t.text.push(b':');
                }
                t.field(4 + i*2);
                if s.af == VM && s.port[i] == -1 { t.text.push(b'*'); }
                else { num(&mut t.text, s.port[i] as u32 as u64); }
                t.field(5 + i*2);
            }
            _ => self.link(s)?,
        }
        let t = &mut self.table;
        if self.c.processes && s.ino != 0 {
            self.users.get_or_insert_with(|| Users::read(self.c.threads)).show(s.ino, self.c.threads, &mut t.text);
        }
        if s.af != NL { t.field(8); }
        details::extra(self.c, s, &mut t.text, &mut self.groups)?;
        if s.af == NL { t.field(8); }
        t.field(9);
        if s.db == TCP && s.af == V6 && self.c.dual_tcp() { self.tcp6.push(t.rows.pop()?); }
        Some(())
    }

    // The original walks IPv4 first, then IPv6.
    pub fn end_tcp(&mut self) { self.table.rows.append(&mut self.tcp6); }

    pub fn finish(self) {
        self.groups.errors();
        self.table.render();
    }
}
