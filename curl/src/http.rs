use super::*;
use bare::net::socket_address;

mod reply;
mod socket;

pub struct Request {
    name: Vec<u8>, port: u16, addresses: Vec<(Vec<u8>, Vec<u8>)>,
    bytes: Vec<u8>, uploaded: usize,
}

fn token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_~|".contains(&b))
}
fn value(s: &[u8]) -> bool { s.iter().all(|&b| b == b'\t' || b >= 32 && b != 127) }
fn header(h: &[u8]) -> Option<(&[u8], &[u8])> {
    let k = h.iter().position(|&c| c == b':')?;
    let name = &h[..k];
    if !token(name) || !value(&h[k+1..]) { return None; }
    Some((name, h[k+1..].trim_ascii()))
}
fn headers(b: &mut Vec<u8>, opt: &Options, host: &[u8], data: Option<&[u8]>) -> Option<()> {
    let (mut range, mut agent, mut accept, mut content) = (true, true, true, true);
    for &h in &opt.headers {
        let (name, _) = header(h)?;
        if [b"Host".as_slice(), b"Transfer-Encoding", b"Content-Length", b"Expect", b"Connection",
            b"Upgrade", b"Authorization", b"Proxy-Authorization", b"Cookie"].iter().any(|n| name.eq_ignore_ascii_case(n)) { return None; }
        if name.eq_ignore_ascii_case(b"Range") { range = false; }
        if name.eq_ignore_ascii_case(b"User-Agent") { agent = false; }
        if name.eq_ignore_ascii_case(b"Accept") { accept = false; }
        if name.eq_ignore_ascii_case(b"Content-Type") { content = false; }
    }
    b.extend(b"Host: ");
    b.extend(host);
    b.extend(b"\r\n");
    if let Some(r) = opt.range.filter(|_| range) {
        if data.is_some() || !r.iter().all(|&c| c.is_ascii_digit() || c == b'-' || c == b',') { return None; }
        b.extend(b"Range: bytes=");
        b.extend(r);
        if !r.contains(&b'-') { b.push(b'-'); }
        b.extend(b"\r\n");
    }
    if agent {
        let ua = opt.agent.unwrap_or(b"curl/8.21.0");
        if !value(ua) { return None; }
        b.extend(b"User-Agent: ");
        b.extend(ua);
        b.extend(b"\r\n");
    }
    if accept { b.extend(b"Accept: */*\r\n"); }
    for &h in &opt.headers {
        if !header(h)?.1.is_empty() { b.extend(h); b.extend(b"\r\n"); }
    }
    if let Some(data) = data {
        b.extend(format!("Content-Length: {}\r\n", data.len()).as_bytes());
        if content { b.extend(b"Content-Type: application/x-www-form-urlencoded\r\n"); }
    }
    b.extend(b"\r\n");
    Some(())
}

impl Request {
    pub fn prepare(opt: &Options, host: &[u8], path: &[u8]) -> Option<Self> {
        // A redirect could need TLS, credentials or a proxy. Decide before sending.
        if opt.follow || opt.proxy() || !token(opt.command()) || !destinations(opt, None) { return None; }
        let (name, p) = if host.starts_with(b"[") {
            let end = host.iter().position(|&c| c == b']')?;
            let name = &host[1..end];
            if !name.contains(&b':') || name.contains(&b'.') { return None; }
            (name, &host[end+1..])
        } else {
            host.split_at(host.iter().position(|&c| c == b':').unwrap_or(host.len()))
        };
        let port = if p.is_empty() { 80 } else {
            let digits = p.strip_prefix(b":")?;
            if digits.starts_with(b"0") { return None; }
            u16::try_from(number(digits)?).ok()?
        };
        let mut addresses = vec![];
        let mut add = |ip: &[u8]| -> Option<()> {
            let address = socket_address(ip, port)?;
            if address[0] == 10 {
                let v6 = core::net::Ipv6Addr::from(<[u8;16]>::try_from(&address[8..24]).ok()?);
                if ip != v6.to_string().as_bytes() { return None; }
            }
            addresses.push((ip.to_vec(), address));
            Some(())
        };
        if name.eq_ignore_ascii_case(b"localhost") {
            if opt.family != b'4' { add(b"::1")?; }
            if opt.family != b'6' { add(b"127.0.0.1")?; }
        } else { add(name)?; }
        let mut bytes = opt.command().to_vec();
        bytes.push(b' ');
        let split = path.iter().position(|&b| b == b'?').unwrap_or(path.len());
        let mut chars = path[..split].iter().copied();
        while let Some(c) = chars.next() {
            bytes.push(c);
            if c == b'%' {
                for _ in 0..2 { bytes.push(chars.next().filter(u8::is_ascii_hexdigit)?.to_ascii_uppercase()); }
            }
        }
        bytes.extend(&path[split..]);
        bytes.extend(if opt.http10 { b" HTTP/1.0\r\n" } else { b" HTTP/1.1\r\n" });
        let data = opt.data.filter(|_| !opt.get);
        let authority = if port == 80 { &host[..host.len()-p.len()] } else { host };
        headers(&mut bytes, opt, authority, data)?;
        let uploaded = data.map_or(0, <[u8]>::len);
        if bytes.len() + uploaded > 64 << 10 { return None; }
        if let Some(data) = data { bytes.extend(data); }
        Some(Self { name: name.to_vec(), port, addresses, bytes, uploaded })
    }
    pub fn run(self, tx: &mut Transfer) -> Result {
        let until = |ms| tx.info.start + ms * 1_000_000;
        let deadline = if tx.opt.timeout == 0 { i64::MAX } else { until(tx.opt.timeout) };
        let limit = deadline.min(until(if tx.opt.connect == 0 { 300000 } else { tx.opt.connect }));
        for (ip, addr) in self.addresses {
            if monotonic_ns() >= limit { break; }
            let Some(conn) = socket::connect(&addr, limit) else { continue; };
            tx.info.remote_ip = ip;
            tx.info.remote_port = self.port;
            tx.info.connected = monotonic_ns();
            let mut sock = socket::Socket::new(conn, deadline);
            sock.send(&self.bytes, &tx.info)?;
            tx.info.request = self.bytes.len();
            tx.info.uploaded = self.uploaded;
            return reply::receive(&mut sock, tx);
        }
        let elapsed = tx.info.elapsed();
        if monotonic_ns() >= limit { return Err((28, format!("Connection timed out after {elapsed} milliseconds").into_bytes())); }
        let host = core::str::from_utf8(&self.name).unwrap();
        Err((7, format!("Failed to connect to {host}:{} after {elapsed} ms: Could not connect to server", self.port).into_bytes()))
    }
}
