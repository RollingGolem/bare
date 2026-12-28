// Name lookups: /etc/passwd, /etc/hosts, /etc/services and DNS, and connecting sockets for /dev/tcp and /dev/udp.
use crate::prelude::*;
use crate::rt::{call, ret};
use crate::sys::{self, read_file, strerr, Passwd};

static mut USERS: Option<Vec<u8>> = None;
static mut POS: usize = 0;
static mut PW: Passwd = Passwd { name: core::ptr::null(), passwd: core::ptr::null(), uid: 0, gid: 0, gecos: core::ptr::null(), dir: core::ptr::null(), shell: core::ptr::null() };
/// The next passwd entry at or after POS, or null.
pub unsafe fn next_user() -> *const Passwd {
    let u = &mut *core::ptr::addr_of_mut!(USERS);
    if u.is_none() || POS == 0 {
        let mut b = read_file(b"/etc/passwd").unwrap_or_default();
        for c in b.iter_mut() { match *c { b':' => *c = 1, b'\n' => *c = 0, _ => {} } }
        b.push(0);
        *u = Some(b);
    }
    // Fields now end in 1 and lines in 0; make each field a C string as its line is reached.
    let b = u.as_mut().unwrap();
    while POS < b.len() {
        let st = POS;
        let e = st + b[st..].iter().position(|&c| c == 0).unwrap();
        let mut f = [0usize; 7];
        let (mut n, mut i) = (1, st);
        f[0] = st;
        while i < e { if b[i] == 1 { b[i] = 0; if n < 7 { f[n] = i + 1; } n += 1; } i += 1; }
        POS = e + 1;
        if n != 7 { continue; }
        let p = b.as_ptr();
        let num = |k: usize| sys::from_c(p.add(k)).iter().fold(0u32, |n, &c| n.wrapping_mul(10).wrapping_add((c - b'0') as u32));
        PW = Passwd { name: p.add(f[0]), passwd: p.add(f[1]), uid: num(f[2]), gid: num(f[3]), gecos: p.add(f[4]), dir: p.add(f[5]), shell: p.add(f[6]) };
        return core::ptr::addr_of!(PW);
    }
    POS = 0;
    core::ptr::null()
}
pub unsafe fn find_user(hit: impl Fn(&Passwd) -> bool) -> *const Passwd {
    POS = 0;
    loop { let p = next_user(); if p.is_null() || hit(&*p) { POS = 0; return p; } }
}

#[derive(Clone, Copy, PartialEq)]
enum Ip { V4([u8; 4]), V6([u8; 16], u32) }
fn v4(s: &[u8]) -> Option<[u8; 4]> {
    let mut o = [0; 4];
    let mut n = 0;
    for p in s.split(|&c| c == b'.') { if n == 4 || p.is_empty() || p.len() > 3 || !p.iter().all(u8::is_ascii_digit) { return None; } let v = p.iter().fold(0u32, |n, c| n * 10 + (c - b'0') as u32); if v > 255 { return None; } o[n] = v as u8; n += 1; }
    if n == 4 { Some(o) } else { None }
}
/// inet_aton's short and octal/hex forms: 127.1, 0x7f000001.
fn aton(s: &[u8]) -> Option<[u8; 4]> {
    let mut v = vec![];
    for p in s.split(|&c| c == b'.') {
        let (d, r) = if p.len() > 2 && p[0] == b'0' && p[1] | 32 == b'x' { (&p[2..], 16) } else if p.len() > 1 && p[0] == b'0' { (&p[1..], 8) } else { (p, 10) };
        v.push(u32::from_str_radix(core::str::from_utf8(d).ok().filter(|d| !d.starts_with('+'))?, r).ok()?);
    }
    let n = v.len();
    if n > 4 || v[..n - 1].iter().any(|&x| x > 255) || (v[n - 1] as u64) >> (8 * (5 - n)) != 0 { return None; }
    Some((v[..n - 1].iter().enumerate().fold(0, |a, (i, x)| a | x << (24 - 8 * i)) | v[n - 1]).to_be_bytes())
}
fn v6(s: &[u8]) -> Option<Ip> {
    let (s, scope) = match s.iter().position(|&c| c == b'%') {
        Some(k) => { let z = &s[k + 1..]; let id = if z.iter().all(u8::is_ascii_digit) { z.iter().fold(0, |n, c| n * 10 + (c - b'0') as u32) } else { let b = read_file(&[b"/sys/class/net/", z, b"/ifindex"].concat()).ok()?; b.iter().take_while(|c| c.is_ascii_digit()).fold(0, |n, c| n * 10 + (c - b'0') as u32) }; (&s[..k], id) }
        None => (s, 0),
    };
    let half = |p: &[u8], end: bool| -> Option<Vec<u8>> {
        let mut o = vec![];
        if p.is_empty() { return Some(o); }
        let n = p.split(|&c| c == b':').count();
        for (i, g) in p.split(|&c| c == b':').enumerate() {
            if end && i + 1 == n && g.contains(&b'.') { o.extend(v4(g)?); continue; }
            if g.is_empty() || g.len() > 4 { return None; }
            let mut v = 0u16;
            for &c in g { v = v << 4 | (c as char).to_digit(16)? as u16; }
            o.extend(v.to_be_bytes());
        }
        Some(o)
    };
    let mut r = [0u8; 16];
    match crate::rt::memmem(s, b"::") {
        Some(k) => { let (a, b) = (half(&s[..k], false)?, half(&s[k + 2..], true)?); if a.len() + b.len() > 14 { return None; } r[..a.len()].copy_from_slice(&a); r[16 - b.len()..].copy_from_slice(&b); }
        None => { let a = half(s, true)?; if a.len() != 16 { return None; } r.copy_from_slice(&a); }
    }
    Some(Ip::V6(r, scope))
}
fn numeric(s: &[u8]) -> Option<Ip> { aton(s).map(Ip::V4).or_else(|| if s.contains(&b':') { v6(s) } else { None }) }
fn lines(path: &[u8]) -> Vec<Vec<Vec<u8>>> {
    read_file(path).unwrap_or_default().split(|&c| c == b'\n').map(|l| l[..l.iter().position(|&c| c == b'#').unwrap_or(l.len())].split(|c| c.is_ascii_whitespace()).filter(|w| !w.is_empty()).map(|w| w.to_vec()).collect::<Vec<_>>()).filter(|l| !l.is_empty()).collect()
}
fn sockaddr(ip: Ip, port: u16) -> Vec<u8> {
    let p = port.to_be_bytes();
    match ip {
        Ip::V4(a) => [&[2, 0, p[0], p[1]], &a[..], &[0; 8]].concat(),
        Ip::V6(a, s) => [&[10, 0, p[0], p[1], 0, 0, 0, 0], &a[..], &s.to_ne_bytes()].concat(),
    }
}
/// A numeric address for connect(2), with no name or interface lookups.
pub fn socket_address(host: &[u8], port: u16) -> Option<Vec<u8>> {
    let ip = if host.contains(&b':') {
        if host.contains(&b'%') { return None; }
        v6(host)?
    } else {
        if host.split(|&b| b == b'.').any(|part| part.len() > 1 && part[0] == b'0') { return None; }
        Ip::V4(v4(host)?)
    };
    Some(sockaddr(ip, port))
}
unsafe fn dial(ip: Ip, port: u16, kind: usize) -> Result<i32, i32> {
    let a = sockaddr(ip, port);
    let fd = ret(call(41, a[0] as usize, kind | 0o2000000, 0, 0, 0, 0));
    if fd < 0 { return Err(sys::errno()); }
    let mut r = ret(call(42, fd as usize, a.as_ptr() as usize, a.len(), 0, 0, 0));
    if r < 0 && sys::errno() == sys::EINTR {
        // The connection carries on by itself: wait for it, then ask how it went.
        let mut p = sys::Pollfd { fd: fd as i32, events: 4, revents: 0 };
        while sys::poll(&mut p, 1, -1) < 0 {}
        let (mut e, mut l) = (0i32, 4u32);
        call(55, fd as usize, 1, 4, &mut e as *mut _ as usize, &mut l as *mut _ as usize, 0);
        if e == 0 { r = 0; } else { crate::sys::set_errno(e); }
    }
    if r < 0 { let e = sys::errno(); sys::close(fd as i32); return Err(e); }
    Ok(fd as i32)
}
/// Asks one server for A (1) or AAAA (28) records. None: no usable answer; an empty list: no such name or records.
unsafe fn ask(server: Ip, name: &[u8], kind: u8, ms: i32) -> Option<Vec<Ip>> {
    let mut id = [0u8; 2];
    sys::getrandom(id.as_mut_ptr(), 2, 0);
    let mut q = vec![id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for l in name.split(|&c| c == b'.') { if l.is_empty() || l.len() > 63 { return Some(vec![]); } q.push(l.len() as u8); q.extend_from_slice(l); }
    q.extend([0, 0, kind, 0, 1]);
    let fd = dial(server, 53, 2).ok()?;
    let mut b = [0u8; 4096];
    let mut got = None;
    if sys::write(fd, q.as_ptr(), q.len()) == q.len() as isize {
        let end = { let t = sys::now(1); t.sec * 1000 + t.nsec / 1_000_000 + ms as i64 };
        loop {
            let t = sys::now(1);
            let left = end - (t.sec * 1000 + t.nsec / 1_000_000);
            if left <= 0 { break; }
            let mut p = sys::Pollfd { fd, events: 1, revents: 0 };
            let r = sys::poll(&mut p, 1, left as i32);
            if r < 0 && sys::errno() == sys::EINTR { continue; }
            if r <= 0 { break; }
            let n = sys::read(fd, b.as_mut_ptr(), b.len());
            if n < 12 { if n < 0 { break; } continue; }
            let b = &b[..n as usize];
            // It must answer this very question.
            if b[..2] != id || b[2] & 0x80 == 0 || b.len() < q.len() || !b[12..q.len()].eq_ignore_ascii_case(&q[12..]) { continue; }
            match b[3] & 15 { 0 => got = records(b, q.len(), kind), 3 => got = Some(vec![]), _ => {} }
            break;
        }
    }
    sys::close(fd);
    got
}
fn records(b: &[u8], mut i: usize, kind: u8) -> Option<Vec<Ip>> {
    let mut v = vec![];
    for _ in 0..u16::from_be_bytes([b[6], b[7]]) {
        loop { match *b.get(i)? { 0 => { i += 1; break; } n if n >= 0xC0 => { i += 2; break; } n => i += n as usize + 1 } }
        let h = b.get(i..i + 10)?;
        let n = u16::from_be_bytes([h[8], h[9]]) as usize;
        let d = b.get(i + 10..i + 10 + n)?;
        if h[..2] == [0, kind] { if kind == 1 && n == 4 { v.push(Ip::V4(d.try_into().unwrap())); } else if kind == 28 && n == 16 { v.push(Ip::V6(d.try_into().unwrap(), 0)); } }
        i += 10 + n;
    }
    Some(v)
}
fn resolve(host: &[u8]) -> Result<Vec<Ip>, &'static [u8]> {
    if let Some(ip) = numeric(host) { return Ok(vec![ip]); }
    let mut v: Vec<Ip> = lines(b"/etc/hosts").iter().filter(|l| l[1..].iter().any(|n| n.eq_ignore_ascii_case(host))).filter_map(|l| numeric(&l[0])).collect();
    let name = host.strip_suffix(b".").unwrap_or(host);
    if v.is_empty() && (name.eq_ignore_ascii_case(b"localhost") || name.len() > 10 && name[name.len() - 10..].eq_ignore_ascii_case(b".localhost")) { let mut a = [0; 16]; a[15] = 1; v = vec![Ip::V6(a, 0), Ip::V4([127, 0, 0, 1])]; }
    if !v.is_empty() { return Ok(v); }
    if name.is_empty() || name.len() > 253 || name.iter().any(|&c| c <= b' ') { return Err(b"Name or service not known"); }
    let (mut servers, mut search, mut ndots, mut wait, mut tries) = (vec![], vec![], 1, 5, 2);
    for l in lines(b"/etc/resolv.conf") {
        match &l[0][..] {
            b"nameserver" if servers.len() < 3 => if let Some(ip) = l.get(1).and_then(|s| numeric(s)) { servers.push(ip); },
            b"search" | b"domain" => search = l[1..].to_vec(),
            b"options" => for o in &l[1..] { let n = |p: &[u8]| o.strip_prefix(p).and_then(|x| core::str::from_utf8(x).ok()?.parse::<i32>().ok()); if let Some(x) = n(b"ndots:") { ndots = x.min(15); } if let Some(x) = n(b"timeout:") { wait = x.clamp(1, 30); } if let Some(x) = n(b"attempts:") { tries = x.clamp(1, 5); } },
            _ => {}
        }
    }
    if servers.is_empty() { servers.push(Ip::V4([127, 0, 0, 1])); }
    let dots = name.iter().filter(|&&c| c == b'.').count() as i32;
    let mut names: Vec<Vec<u8>> = if host.ends_with(b".") { vec![] } else { search.iter().filter(|s| *s != b".").map(|s| [name, b".", s].concat()).collect() };
    names.insert(if dots >= ndots { 0 } else { names.len() }, name.to_vec());
    let mut answered = false;
    for n in &names {
        for kind in [28, 1] {
            'q: for _ in 0..tries { for &s in &servers { if let Some(mut r) = unsafe { ask(s, n, kind, wait * 1000) } { answered = true; v.append(&mut r); break 'q; } } }
            if !answered { return Err(b"Temporary failure in name resolution"); }
        }
        if !v.is_empty() { return Ok(v); }
    }
    Err(b"Name or service not known")
}
/// Opens a connected TCP or UDP socket. Host and port are NUL-terminated.
pub fn connect_to(host: &[u8], port: &[u8], tcp: bool) -> Result<i32, Vec<u8>> {
    let (host, port) = (&host[..host.len() - 1], &port[..port.len() - 1]);
    let port = if !port.is_empty() && port.iter().all(u8::is_ascii_digit) { port.iter().fold(0u32, |n, c| n.wrapping_mul(10).wrapping_add((c - b'0') as u32)) as u16 } else {
        let proto: &[u8] = if tcp { b"/tcp" } else { b"/udp" };
        let l = lines(b"/etc/services");
        let hit = l.iter().find(|l| l.len() > 1 && l[1].ends_with(proto) && l.iter().enumerate().any(|(i, w)| i != 1 && w == port));
        match hit.and_then(|l| core::str::from_utf8(&l[1][..l[1].len() - 4]).ok()?.parse().ok()) { Some(p) => p, None => return Err(b"Servname not supported for ai_socktype".to_vec()) }
    };
    let list = resolve(host).map_err(|e| e.to_vec())?;
    let mut err = vec![];
    for ip in list { match unsafe { dial(ip, port, if tcp { 1 } else { 2 }) } { Ok(fd) => return Ok(fd), Err(e) => err = strerr(e) } }
    Err(err)
}
pub fn show(s: &[u8]) -> Vec<u8> { match numeric(s) { Some(Ip::V4(a)) => format!("{:?}", a).into_bytes(), Some(Ip::V6(a, _)) => format!("{:?}", a).into_bytes(), None => b"none".to_vec() } }

/// Local host as seen by 'files myhostname'. Leave other resolvers to NSS.
pub fn host_ipv4(host: &[u8]) -> Option<[u8; 4]> {
    if let Some(Ip::V4(a)) = numeric(host) { return Some(a); }
    let conf = lines(b"/etc/nsswitch.conf");
    let order = conf.iter().find(|l| l[0] == b"hosts:")?;
    if order.get(1)? != b"files" { return None; }
    for row in lines(b"/etc/hosts") {
        if row[1..].iter().any(|s| s.eq_ignore_ascii_case(host)) {
            if let Some(a) = v4(&row[0]) { return Some(a); }
        }
    }
    if order.get(2)? != b"myhostname" { return None; }
    if matches!(host, b"localhost" | b"localhost.localdomain") { return Some([127,0,0,1]); }
    if host.is_empty() || host.starts_with(b"_") || host.ends_with(b".localhost") || host.ends_with(b".localhost.localdomain") { return None; }
    // Netlink RTM_GETADDR. Sort global addresses first, then by link number.
    unsafe {
        let fd = call(41, 16, 3 | sys::O_CLOEXEC as usize, 0, 0, 0, 0);
        if fd < 0 { return None; }
        let result = local_address(fd as usize);
        sys::close(fd as i32);
        result
    }
}
unsafe fn local_address(fd: usize) -> Option<[u8; 4]> {
    let query = [24u32, 22 | 0x301 << 16, 1, 0, 2, 0];
    if call(44, fd, query.as_ptr() as usize, 24, 0, 0, 0) != 24 { return None; }
    let mut buf = [0u32; 8192];
    let mut best = (255u8, u32::MAX, [127,0,0,2]);
    loop {
        let n = call(45, fd, buf.as_mut_ptr() as usize, core::mem::size_of_val(&buf), 0x40, 0, 0);
        if n <= 0 { return None; }
        let mut msg = &buf[..n as usize / 4];
        while msg.len() >= 4 {
            let size = (msg[0] as usize).div_ceil(4);
            if size < 4 || size > msg.len() || msg[1] >> 16 & 16 != 0 { return None; }
            let (record, rest) = msg.split_at(size);
            msg = rest;
            match record[1] & 65535 {
                3 => return Some(best.2),
                20 if size >= 6 => (),
                _ => return None,
            }
            let [family, _, flags, scope] = record[4].to_ne_bytes();
            if family != 2 || scope >= 254 || flags & 0x68 != 0 { continue; }
            let mut attrs = &record[6..];
            while let Some(&tag) = attrs.first() {
                let len = (tag as usize & 65535).div_ceil(4);
                if len == 0 || len > attrs.len() { return None; }
                if tag == 2 << 16 | 8 { best = best.min((scope, record[5], attrs[1].to_ne_bytes())); }
                attrs = &attrs[len..];
            }
        }
    }
}
