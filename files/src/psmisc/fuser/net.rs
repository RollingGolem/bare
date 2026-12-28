use super::*;
use core::net::IpAddr;

pub(super) struct Socket { target: usize, proto: Arg, port: u16, peer: Option<IpAddr>, remote: u16 }

fn service(args: Args, name: &[u8], proto: &[u8], data: &mut Option<Vec<u8>>) -> Option<u16> {
    if name.is_empty() { return Some(0); }
    if let Some(port) = number(name.trim_ascii_start()) { return (port as i32 >= 0).then_some(port as u16); }
    let data = data.get_or_insert_with(|| {
        let conf = sys::read_file(b"/etc/nsswitch.conf").unwrap_or_else(|_| cli::original(args));
        for line in conf.split(|&c| c == b'\n') {
            let mut fields = line.split(|&c| c == b'#').next().unwrap().splitn(2, |&c| c == b':');
            if fields.next().unwrap().trim_ascii() == b"services" && fields.next().unwrap_or_default().trim_ascii() != b"files" {
                cli::original(args);
            }
        }
        if sys::do_stat(b"/var/run/nscd/socket", false).is_some() || sys::errno() != sys::ENOENT { cli::original(args); }
        sys::read_file(b"/etc/services").unwrap_or_default()
    });
    for line in data.split(|&c| c == b'\n') {
        let mut fields = words(line.split(|&c| c == b'#').next().unwrap());
        let (Some(label), Some(pair)) = (fields.next(), fields.next()) else { continue; };
        if label != name && !fields.any(|s| s == name) { continue; }
        if let Some(port) = pair.strip_suffix(proto).and_then(|p| p.strip_suffix(b"/")).and_then(number) { return Some(port as u16); }
    }
    None
}

pub(super) fn parse(args: Args, r: &Request, target: usize, data: &mut Option<Vec<u8>>, diag: &mut Vec<u8>) -> Option<Socket> {
    let mut fields = r.name.split(|&c| matches!(c, b',' | b'/'));
    let name = fields.next()?;
    let Some(port) = service(args, name, r.space, data) else {
        diag.extend(b"Cannot resolve local port "); diag.extend(name);
        diag.extend(b": Servname not supported for ai_socktype\n");
        return None;
    };
    let host = fields.next().unwrap_or_default();
    let peer = if host.is_empty() { None } else {
        Some(core::str::from_utf8(host).ok().and_then(|s| s.parse().ok()).unwrap_or_else(|| cli::original(args)))
    };
    let remote = service(args, fields.next().unwrap_or_default(), r.space, data)?;
    Some(Socket { target, proto: r.space, port, peer, remote })
}

pub(super) fn hex(s: &[u8]) -> Option<u32> { u32::from_str_radix(core::str::from_utf8(s).ok()?, 16).ok() }

fn endpoint(s: &[u8]) -> Option<(&[u8], u16)> {
    let k = rt::memchr(s, b':')?;
    Some((&s[..k], hex(&s[k + 1..])? as u16))
}

// /proc/net prints each network address as native-endian 32-bit words.
fn matches(addr: &[u8], ip: IpAddr) -> bool {
    let same = |bytes: &[u8]| addr.len() == bytes.len() * 2 && addr.chunks_exact(8).zip(bytes.chunks_exact(4))
        .all(|(a, b)| hex(a).is_some_and(|x| x.to_ne_bytes() == b));
    match ip { IpAddr::V4(v) => same(&v.octets()), IpAddr::V6(v) => same(&v.octets()) }
}

pub(super) fn resolve(sockets: &[Socket], f: &Flags, search: &mut Search) {
    for proto in [b"tcp", b"udp"] {
        let mut look: Vec<_> = (0..sockets.len()).filter(|&i| sockets[i].proto == proto).collect();
        if look.is_empty() { continue; }
        order(&mut look, &|a, b| sockets[a].port < sockets[b].port);
        let wildcard = look.partition_point(|&i| sockets[i].port == 0);
        for v6 in [false, true] {
            if v6 && f.v4 || !v6 && f.v6 { continue; }
            let path = [&b"/proc/net/"[..], proto, if v6 { b"6\0" } else { b"\0" }].concat();
            let Some(mut table) = Table::new(&path) else { continue; };
            while let Some(row) = table.row() {
                let mut cols = words(row);
                let Some((_, port)) = cols.nth(1).and_then(endpoint) else { continue; };
                let first = look.partition_point(|&i| sockets[i].port < port);
                let exact = look[first..].iter().take_while(|&&i| sockets[i].port == port);
                if wildcard == 0 && look.get(first).is_none_or(|&i| sockets[i].port != port) { continue; }
                let Some((addr, remote)) = cols.next().and_then(endpoint) else { continue; };
                let Some(ino) = cols.nth(6).and_then(number).filter(|&n| n != 0) else { continue; };
                for &i in look[..wildcard].iter().chain(exact) {
                    let s = &sockets[i];
                    if (s.remote == 0 || s.remote == remote) && s.peer.is_none_or(|ip| matches(addr, ip)) {
                        search.index.push(((SOCKET, ino), s.target));
                        search.sockets = true;
                    }
                }
            }
        }
    }
}

pub(super) fn unix(search: &mut Search) {
    let Some(mut table) = Table::new(b"/proc/net/unix\0") else { return; };
    let n = search.index.len();
    search.index.sort_unstable();
    while let Some(row) = table.row() {
        let mut fields = words(row);
        let Some(ino) = fields.nth(6).and_then(number) else { continue; };
        let Some(name) = fields.next().filter(|s| !s.starts_with(b"@")) else { continue; };
        // A bound UNIX socket has distinct filesystem and socket inodes.
        let Ok(file) = fs::statx(&sys::cstr(name), false, 0x4800, 0x101) else { continue; };
        if file.mode & 0o170000 != 0o140000 { continue; }
        let dev = fs::device(file.dev);
        for key in [(dev, file.ino), (dev, 0)] {
            let first = search.index[..n].partition_point(|&(id, _)| id < key);
            for j in first..n {
                let (id, target) = search.index[j];
                if id != key { break; }
                search.index.push(((SOCKET, ino), target));
                search.sockets = true;
            }
        }
    }
}
