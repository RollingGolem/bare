use super::*;
use core::{cell::Cell, net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr}};

const TCP: Arg = b"TCP";
const UDP: Arg = b"UDP";
const UNIX: Arg = b"UNIX";
const NETLINK: Arg = b"NETLINK";
const STATES: &[Arg] = &[b"CLOSED", b"ESTABLISHED", b"SYN_SENT", b"SYN_RECV", b"FIN_WAIT1", b"FIN_WAIT2",
    b"TIME_WAIT", b"CLOSE", b"CLOSE_WAIT", b"LAST_ACK", b"LISTEN", b"CLOSING"];

#[derive(Default)]
pub(super) struct Selection {
    pub unix: bool, filters: Vec<Filter>, count: usize, remaining: Cell<usize>,
    include: u32, exclude: u32, seen: Cell<u32>,
}

struct Filter {
    arg: Arg, v6: Option<bool>, protocol: Option<Arg>, host: Option<IpAddr>, ports: Vec<(u32, u32)>, found: Cell<bool>,
}

fn text(s: &[u8]) -> Option<&str> { core::str::from_utf8(s).ok() }
fn hex(s: &[u8]) -> Option<u32> { u32::from_str_radix(text(s)?, 16).ok() }

impl Filter {
    fn parse(arg: Arg) -> Option<Self> {
        let mut s = arg;
        let v6 = if matches!(s.first(), Some(b'4' | b'6')) {
            s = &s[1..];
            Some(arg[0] == b'6')
        } else { None };
        let protocol = [TCP, UDP].into_iter().find(|p| s.get(..3).is_some_and(|t| t.eq_ignore_ascii_case(p)));
        if protocol.is_some() { s = &s[3..]; }
        let host = if let Some(rest) = s.strip_prefix(b"@") {
            let host = if let Some(ip) = rest.strip_prefix(b"[") {
                let end = rt::memchr(ip, b']')?;
                s = &ip[end + 1..];
                IpAddr::V6(text(&ip[..end])?.parse().ok()?)
            } else {
                let end = rt::memchr(rest, b':').unwrap_or(rest.len());
                s = &rest[end..];
                IpAddr::V4(text(&rest[..end])?.parse().ok()?)
            };
            if host.is_unspecified() || v6.is_some_and(|v| v != host.is_ipv6()) { return None; }
            Some(host.to_canonical())
        } else { None };
        let mut ports = vec![];
        if !s.is_empty() {
            for range in s.strip_prefix(b":")?.split(|&c| c == b',') {
                let mut parts = range.splitn(2, |&c| c == b'-');
                let a = number(parts.next()?)?;
                let b = if let Some(end) = parts.next() { number(end)? } else { a };
                if b < a || b > 65535 || ports.len() == 100 { return None; }
                ports.push((a, b));
            }
        }
        Some(Self { arg, v6, protocol, host, ports, found: Cell::new(false) })
    }

    fn generic(&self) -> bool { matches!(self.arg, b"" | b"4" | b"6") }
    fn accepts(&self, protocol: Arg, v6: bool) -> bool {
        self.protocol.is_none_or(|p| p == protocol) && (!self.generic() || self.v6.is_none_or(|v| v == v6))
    }
    fn matches(&self, protocol: Arg, v6: bool, endpoints: &[SocketAddr; 2]) -> bool {
        if !self.accepts(protocol, v6) { return false; }
        // Mapped addresses have IPv6 socket type but match IPv4 address filters.
        if !self.generic() && self.v6.is_some_and(|v| v != endpoints[0].is_ipv6()) { return false; }
        endpoints.iter().any(|ep| ep.port() != 0 && self.host.is_none_or(|ip| ip == ep.ip()) &&
            (self.ports.is_empty() || in_ranges(&self.ports, ep.port() as u32)))
    }
}

impl Selection {
    pub fn internet(&mut self, arg: Arg) -> Option<()> {
        let mut filter = Filter::parse(arg)?;
        if let Some(prev) = self.filters.first() {
            if prev.generic() != filter.generic() { return None; }
            if filter.generic() {
                if matches!((prev.v6, filter.v6), (Some(a), Some(b)) if a != b) { filter = Filter::parse(b"")?; }
                self.filters.clear();
            }
        }
        self.count += filter.ports.len().max(1);
        if self.count > 100 { return None; }
        merge_ranges(&mut filter.ports);
        self.filters.retain(|f| f.arg != filter.arg);
        self.filters.push(filter);
        self.remaining.set(self.filters.len());
        Some(())
    }

    pub fn states(&mut self, arg: &[u8]) -> Option<()> {
        if !arg.get(..4)?.eq_ignore_ascii_case(b"TCP:") { return None; }
        for word in arg[4..].split(|&c| c == b',') {
            let name = word.strip_prefix(b"^").unwrap_or(word);
            let bit = 1 << STATES.iter().position(|s| name.eq_ignore_ascii_case(s))?;
            if (self.include | self.exclude) & bit != 0 { return None; }
            if name == word { self.include |= bit; } else { self.exclude |= bit; }
        }
        Some(())
    }

    pub fn active(&self) -> bool { self.unix || self.inet() }
    pub fn inet(&self) -> bool { !self.filters.is_empty() }
    pub fn state_filter(&self) -> bool { self.include | self.exclude != 0 }
    pub fn missing(&self) -> bool { self.remaining.get() != 0 || self.include & !self.seen.get() != 0 }

    pub fn diagnostics(&self, out: &mut cli::Out) {
        for f in self.filters.iter().rev().filter(|f| !f.found.get()) {
            if f.generic() { out.put(b"lsof: no Internet files located\n"); }
            else { out.put(b"lsof: Internet address not located: "); out.put(f.arg); out.put(b"\n"); }
        }
        for (i, state) in STATES.iter().enumerate() {
            if self.include & !self.seen.get() & (1 << i) != 0 {
                out.put(b"lsof: TCP state not located: "); out.put(state); out.put(b"\n");
            }
        }
    }

    fn wants(&self, protocol: Arg, v6: bool) -> bool {
        self.include & !self.seen.get() != 0 || self.filters.iter().any(|f| f.accepts(protocol, v6))
    }

    pub fn select(&self, socket: &Socket) -> bool {
        let Socket::Inet { protocol, v6, endpoints, state, .. } = socket else {
            return self.unix && matches!(socket, Socket::Unix { .. });
        };
        let bit = 1 << state;
        if self.exclude & bit != 0 || self.include != 0 && self.include & bit == 0 { return false; }
        self.seen.set(self.seen.get() | bit);
        let Some(f) = self.filters.iter().rev().find(|f| f.matches(protocol, *v6, endpoints)) else { return false };
        if !f.found.replace(true) { self.remaining.set(self.remaining.get() - 1); }
        true
    }
}

pub(super) enum Socket {
    Unix { device: [u8; 18], path: Vec<u8>, kind: Arg, state: Arg },
    Inet { protocol: Arg, v6: bool, endpoints: [SocketAddr; 2], state: usize, queues: [u32; 2] },
    Netlink(Arg),
}

// Linux prints addresses in native-endian 32-bit words.
fn endpoint(s: &[u8], v6: bool) -> Option<SocketAddr> {
    let (addr, tail) = s.split_at_checked(if v6 { 32 } else { 8 })?;
    let port = u16::try_from(hex(tail.strip_prefix(b":")?)?).ok()?;
    let ip = if v6 {
        let mut bytes = [0; 16];
        for (word, b) in addr.chunks_exact(8).zip(bytes.chunks_exact_mut(4)) {
            b.copy_from_slice(&hex(word)?.to_ne_bytes());
        }
        IpAddr::V6(Ipv6Addr::from(bytes)).to_canonical()
    } else { IpAddr::V4(Ipv4Addr::from(hex(addr)?.to_ne_bytes())) };
    Some(SocketAddr::new(ip, port))
}

impl Socket {
    fn netlink(line: &[u8]) -> Option<(u64, Self)> {
        const NAMES: &[Arg] = &[b"ROUTE", b"UNUSED", b"USERSOCK", b"FIREWALL", b"INET_DIAG", b"NFLOG", b"XFRM",
            b"SELINUX", b"ISCSI", b"AUDIT", b"FIB_LOOKUP", b"CONNECTOR", b"NETFILTER", b"IP6_FW", b"DNRTMSG",
            b"KOBJECT_UEVENT", b"GENERIC", b"", b"SCSITRANSPORT", b"ECRYPTFS", b"RDMA", b"CRYPTO", b"SMC"];
        let mut w = words(line);
        let name = NAMES.get(number(w.nth(1)?)? as usize).filter(|n| !n.is_empty())?;
        Some((decimal(w.nth(7)?)?, Self::Netlink(name)))
    }

    fn unix(line: &[u8]) -> Option<(u64, Self)> {
        let mut w = words(line);
        let mut device = *b"0x0000000000000000";
        let id = w.next()?.strip_suffix(b":")?;
        if id.len() != 16 || !id.iter().all(u8::is_ascii_hexdigit) { return None; }
        device[2..].copy_from_slice(id);
        let flags = hex(w.nth(2)?)?;
        let kind: Arg = match w.next()? { b"0001" => b"STREAM", b"0002" => b"DGRAM", b"0005" => b"SEQPACKET", _ => return None };
        let state: Arg = match w.next()? {
            b"01" if flags & 0x10000 != 0 => b"LISTEN", b"01" => b"UNCONNECTED",
            b"02" => b"CONNECTING", b"03" => b"CONNECTED", b"04" => b"DISCONNECTING",
            _ => return None,
        };
        let ino = decimal(w.next()?)?;
        let path = w.next().unwrap_or_default().to_vec();
        Some((ino, Self::Unix { device, path, kind, state }))
    }

    fn inet(line: &[u8], protocol: Arg, v6: bool) -> Option<(u64, Self)> {
        let mut w = words(line);
        let endpoints = [endpoint(w.nth(1)?, v6)?, endpoint(w.next()?, v6)?];
        let state = hex(w.next()?)? as usize;
        STATES.get(state)?;
        let mut q = w.next()?.split(|&c| c == b':');
        let (tx, rx) = (hex(q.next()?)?, hex(q.next()?)?);
        let ino = decimal(w.nth(4)?)?;
        Some((ino, Self::Inet { protocol, v6, endpoints, state, queues: [rx, tx] }))
    }

    pub fn kind(&self) -> Arg {
        match self { Self::Netlink(_) => b"netlink", Self::Unix { .. } => b"unix", Self::Inet { v6: true, .. } => b"IPv6", _ => b"IPv4" }
    }
    pub fn transport(&self) -> bool { !matches!(self, Self::Netlink(_)) }
    pub fn protocol(&self) -> Option<Arg> {
        if let Self::Inet { protocol, .. } = self { Some(protocol) } else { None }
    }
    pub fn device(&self, out: &mut Vec<u8>, ino: u64) {
        match self { Self::Unix { device, .. } => out.extend(device), Self::Inet { .. } => num(out, ino), _ => () }
    }
    pub fn name(&self, out: &mut Vec<u8>) {
        match self {
            Self::Netlink(name) => out.extend(*name),
            Self::Unix { path, kind, .. } => {
                if !path.is_empty() { print::escape(out, path); out.push(b' '); }
                out.extend(b"type="); out.extend(*kind);
            }
            Self::Inet { endpoints, .. } => {
                for (i, ep) in endpoints.iter().enumerate() {
                    if i == 1 {
                        if ep.ip().is_unspecified() && ep.port() == 0 { break; }
                        out.extend(b"->");
                    }
                    if ep.ip().is_unspecified() { out.extend(b"*:"); num(out, ep.port() as u64); }
                    else { out.extend(ep.to_string().as_bytes()); }
                }
            }
        }
    }
    pub fn state(&self) -> Arg {
        match self { Self::Unix { state, .. } => state, Self::Inet { state, protocol: TCP, .. } => STATES[*state], _ => b"" }
    }
}

pub(super) struct Tables {
    loaded: u8, data: BTreeMap<u64, Socket>, unix: bool, inet: bool,
}

impl Tables {
    pub fn new(query: &Selection, paths: &Paths, fmt: &Format) -> Self {
        Self { loaded: 0, data: BTreeMap::new(), unix: query.unix || paths.sockets(), inet: fmt.inet() }
    }

    pub fn lookup(&mut self, link: &[u8], ino: u64, query: &Selection, report: bool) -> Option<Option<&Socket>> {
        if !report && !self.unix && !query.inet() { return Some(None); }
        if !self.data.contains_key(&ino) {
            // The socket inode exposes the protocol without a network request or a TCP table walk.
            let mut buf = [0u8; 32];
            let n = unsafe { rt::call(191, sys::cstr(link).as_ptr() as usize, c"system.sockprotoname".as_ptr() as usize,
                buf.as_mut_ptr() as usize, buf.len(), 0, 0) };
            let (bit, path, protocol, v6): (u8, Arg, Arg, _) = match buf.get(..n as usize)?.strip_suffix(&[0])? {
                UNIX | b"UNIX-STREAM" => (1, b"/proc/net/unix", UNIX, false),
                TCP => (2, b"/proc/net/tcp", TCP, false), b"TCPv6" => (4, b"/proc/net/tcp6", TCP, true),
                UDP => (8, b"/proc/net/udp", UDP, false), b"UDPv6" => (16, b"/proc/net/udp6", UDP, true),
                NETLINK if report => (32, b"/proc/net/netlink", NETLINK, false),
                NETLINK | b"PACKET" if !report => return Some(None),
                _ => return None,
            };
            if protocol == UNIX {
                if !report && !self.unix { return Some(None); }
            } else if protocol != NETLINK {
                if !report && !query.wants(protocol, v6) { return Some(None); }
                if !self.inet { return None; }
            }
            if self.loaded & bit == 0 {
                let data = sys::read_file(path).ok()?;
                let mut lines = data.strip_suffix(b"\n")?.split(|&c| c == b'\n');
                let mut header = words(lines.next()?);
                let first: Arg = match protocol { UNIX => b"Num", NETLINK => b"sk", _ => b"sl" };
                if header.next()? != first || !header.any(|s| s.eq_ignore_ascii_case(b"inode")) { return None; }
                for line in lines {
                    let (id, s) = match protocol {
                        UNIX => Socket::unix(line)?, NETLINK => Socket::netlink(line)?,
                        _ => Socket::inet(line, protocol, v6)?,
                    };
                    if id != 0 && self.data.insert(id, s).is_some() { return None; }
                }
                self.loaded |= bit;
            }
        }
        Some(self.data.get(&ino))
    }
}
