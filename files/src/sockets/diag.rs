use super::*;
use super::{filter::Filter, print::Output};

pub(super) fn word(s: &[u8], pos: usize) -> u32 {
    s.get(pos..pos+4).map_or(0, |v| u32::from_ne_bytes(v.try_into().unwrap()))
}

pub(super) fn wide(s: &[u8], pos: usize) -> u64 {
    s.get(pos..pos+8).map_or(0, |v| u64::from_ne_bytes(v.try_into().unwrap()))
}

#[derive(Default)]
pub(super) struct Socket<'a> {
    pub db: u32, pub af: u8, pub state: u8,
    pub addr: [&'a [u8]; 2], pub port: [i32; 2],
    pub queue: [u32; 2], pub iface: u32, pub ino: u32,
    pub raw: &'a [u8], pub attr: [&'a [u8]; 23], present: u32,
}

impl Socket<'_> {
    pub fn has(&self, n: usize) -> bool { self.present & (1 << n) != 0 }
    pub fn value(&self, n: usize) -> u32 { word(self.attr[n], 0) }
}

pub(super) fn attributes<'a>(mut attrs: &'a [u8], dest: &mut [&'a [u8]]) -> Option<u32> {
    let mut present = 0;
    while attrs.len() >= 4 {
        let tag = word(attrs, 0);
        let (n, len) = ((tag >> 16 & 0x3fff) as usize, (tag & 65535) as usize);
        if len < 4 || len > attrs.len() { return None; }
        if n < dest.len() {
            dest[n] = &attrs[4..len];
            present |= 1 << n;
        }
        attrs = &attrs[((len + 3) & !3).min(attrs.len())..];
    }
    Some(present)
}

fn record(c: &Config, filter: &Filter, out: &mut Output, db: u32, r: &[u8]) -> Option<()> {
    let af = *r.first()?;
    let fixed = match af {
        V4 | V6 => 72, LOCAL | LINK | AF_XDP => 16, NL => 28, VM => 32, _ => return None,
    };
    let mut s = Socket { db, af, raw: r, ..Socket::default() };
    s.present = attributes(r.get(fixed..)?, &mut s.attr)?;
    let mut name = [0; 108];
    let protocol;
    match af {
        V4 | V6 => {
            s.state = r[1];
            s.port = [u16::from_be_bytes([r[4], r[5]]) as i32, u16::from_be_bytes([r[6], r[7]]) as i32];
            s.addr = [&r[8..24], &r[24..40]];
            s.iface = word(r, 40);
            s.queue = [word(r, 56), word(r, 60)];
            s.ino = word(r, 68);
        }
        LOCAL => {
            s.db = match r[1] { 1 => U_STR, 2 => U_DGR, 5 => U_SEQ, _ => return None };
            s.state = r[2];
            s.ino = word(r, 4);
            s.port = [s.ino as i32, s.value(2) as i32];
            s.queue = [s.value(4), word(s.attr[4], 4)];
            let path = s.attr[0];
            s.addr[0] = if path.starts_with(&[0]) {
                let dest = name.get_mut(..path.len())?;
                for (a, &b) in dest.iter_mut().zip(path) { *a = if b == 0 { b'@' } else { b }; }
                dest
            } else { path.strip_suffix(&[0]).unwrap_or(path) };
        }
        NL => {
            s.state = 7;
            s.port = [word(r, 4) as i32, -1];
            protocol = (r[2] as u32).to_ne_bytes();
            s.addr[0] = &protocol;
            s.queue = [s.value(0), word(s.attr[0], 8)];
        }
        LINK | AF_XDP => {
            s.state = 7;
            s.ino = word(r, 4);
            if af == LINK {
                s.db = if r[1] == 3 { P_RAW } else { P_DGR };
                s.iface = s.value(0);
                s.port[0] = s.iface as i32;
                protocol = (u16::from_ne_bytes([r[2], r[3]]) as u32).to_ne_bytes();
                s.addr[0] = &protocol;
                s.queue[0] = s.value(6);
            } else {
                s.iface = s.value(1);
                s.port[0] = word(s.attr[1], 4) as i32;
                s.queue[0] = s.value(8);
            }
        }
        VM => {
            s.db = if r[1] == 1 { V_STR } else { V_DGR };
            s.state = r[2];
            s.ino = word(r, 20);
            s.addr = [&r[4..8], &r[12..16]];
            s.port = [word(r, 8) as i32, word(r, 16) as i32];
        }
        _ => return None,
    }
    if (af == LINK || c.tables & s.db != 0) && filter.matches(&s) { out.row(&s)?; }
    Some(())
}

// One NETLINK_SOCK_DIAG descriptor for all the read-only family dumps.
struct Diag { fd: usize, buf: Vec<u8>, request: Vec<u32> }
impl Drop for Diag { fn drop(&mut self) { unsafe { sys::close(self.fd as i32); } } }

impl Diag {
    fn dump(&mut self, c: &Config, f: &Filter, out: &mut Output, db: u32, af: u8, proto: u32) -> Option<()> {
        if c.tables & db == 0 || c.families & (1 << af) == 0 { return Some(()); }
        if matches!(af, LINK | NL | AF_XDP) && c.states & UNCONN == 0 { return Some(()); }
        if matches!((af, c.preferred), (V4, V6) | (V6, V4)) { return Some(()); }
        // TCPDIAG_GETSOCK walks the shared IPv4/IPv6 hash table in one pass.
        let dual = db == TCP && c.dual_tcp();
        if dual && af == V6 { return Some(()); }
        let cmd = if dual { 18 } else { 20 }; // otherwise SOCK_DIAG_BY_FAMILY
        let req = &mut self.request;
        req.clear();
        req.extend([0, cmd | 0x301 << 16, 1, 0, af as u32 | ((proto & 255) << 8)]);
        match af {
            V4 | V6 => {
                let ext = (c.memory as u32 * 0x41) | (c.info as u32 * 14) | (c.tos as u32 * 48);
                // TCP reports bound, inactive sockets under a separate bit. Asking
                // just for LISTEN skips the much larger established table.
                let states = if db == TCP && c.states == LISTEN | UNCONN { LISTEN } else { c.states };
                if dual {
                    req[4] = V4 as u32 | ext << 24;
                    req.resize(17, 0);
                    req.extend([states, 0]);
                } else {
                    req[4] |= ext << 16;
                    req.push(states);
                    req.resize(18, 0);
                }
                if !f.code.is_empty() {
                    req.push((1 << 16) | ((f.code.len() as u32 + 1) * 4));
                    req.extend(&f.code);
                }
                if proto > 255 { req.extend([3 << 16 | 8, proto]); }
            }
            LOCAL => req.extend([c.states, 0, 0x15 | (c.memory as u32) << 5 | (c.details as u32 * 10), 0, 0]),
            VM => req.extend([c.states, 0, 0, 0, 0]),
            NL => req.extend([0, 3, 0, 0]),
            LINK => req.extend([0, 0x1d, 0, 0]),
            AF_XDP => req.extend([0, 0x1f, 0, 0]),
            _ => return None,
        }
        let len = req.len() * 4;
        req[0] = len as u32;
        if unsafe { rt::call(44, self.fd, req.as_ptr() as usize, len, 0, 0, 0) } != len as isize { return None; }
        loop {
            let mut sender = [0u32; 3];
            let mut size = 12u32;
            let n = unsafe { rt::call(45, self.fd, self.buf.as_mut_ptr() as usize, self.buf.capacity(), 0x20,
                sender.as_mut_ptr() as usize, &mut size as *mut _ as usize) }; // recvfrom, MSG_TRUNC
            if n == -4 { continue; }
            if n < 16 || n as usize > self.buf.capacity() || size != 12 || sender[1] != 0 { return None; }
            unsafe { self.buf.set_len(n as usize); }
            let mut bytes = &self.buf[..];
            while !bytes.is_empty() {
                let len = word(bytes, 0) as usize;
                let kind = word(bytes, 4);
                if kind & (16 << 16) != 0 || word(bytes, 8) != 1 { return None; }
                let data = bytes.get(16..len)?;
                match kind & 65535 {
                    2 | 3 => return match word(data, 0) as i32 {
                        0 if kind & 65535 == 3 => Some(()),
                        -2 | -22 | -93 | -95 | -97 if db & (DCCP | SCTP | MPTCP | VSOCK | XDP) != 0 => Some(()),
                        _ => None,
                    },
                    t if t == cmd && (data.first() == Some(&af) || dual && data.first() == Some(&V6)) =>
                        record(c, f, out, db, data)?,
                    _ => return None,
                }
                bytes = bytes.get((len + 3) & !3..)?;
            }
        }
    }
}

pub(super) fn collect(c: &Config, f: &Filter, out: &mut Output) -> Option<()> {
    let fd = unsafe { rt::call(41, NL as usize, 3 | sys::O_CLOEXEC as usize, 4, 0, 0, 0) };
    if fd < 0 { return None; }
    let mut diag = Diag { fd: fd as usize, buf: Vec::with_capacity(32768), request: Vec::with_capacity(20 + f.code.len()) };
    // With -pm the netlink table includes the buffers on this socket itself.
    if c.memory && c.processes && c.tables & NETLINK != 0 && c.states & UNCONN != 0 {
        for (key, bytes) in [(7, 32768i32), (8, 1048576)] {
            if unsafe { rt::call(54, diag.fd, 1, key, &bytes as *const _ as usize, 4, 0) } != 0 { return None; }
        }
    }
    for (db, af, proto) in [(NETLINK, NL, 255), (PACKET, LINK, 0), (UNIX, LOCAL, 0),
        (RAW, V4, 255), (UDP, V4, 17), (TCP, V4, 6), (DCCP, V4, 33), (SCTP, V4, 132),
        (VSOCK, VM, 0), (XDP, AF_XDP, 0), (MPTCP, V4, 262)] {
        diag.dump(c, f, out, db, af, proto)?;
        if af == V4 { diag.dump(c, f, out, db, V6, proto)?; }
        if db == TCP { out.end_tcp(); }
    }
    Some(())
}
