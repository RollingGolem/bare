use super::*;

fn read(key: &[u8], path: &[u8]) -> Result<Vec<u8>, i32> {
    if let Some(s) = rt::getenv(key) { return sys::read_file(s); }
    match rt::getenv(b"PROC_ROOT") {
        Some(root) => sys::read_file(&[root, &path[5..]].concat()),
        None => sys::read_file(path),
    }
}

fn established() -> Result<i32, i32> {
    let snmp = read(b"PROC_NET_SNMP", b"/proc/net/snmp")?;
    let mut tcp = snmp.split(|&c| c == b'\n').filter_map(|s| s.strip_prefix(b"Tcp:"));
    let index = words(tcp.next().ok_or(3)?).position(|w| w == b"CurrEstab").ok_or(3)?;
    let value = words(tcp.next().ok_or(3)?).nth(index).and_then(decimal).ok_or(3)?;
    Ok(value as i32)
}

pub(super) fn show() {
    let mut counts = [[0i32; 2]; 5];
    let (mut total, mut tcp, mut orphans, mut wait) = (0, 0, 0, 0);
    for (key, path) in [(b"PROC_NET_SOCKSTAT".as_slice(), b"/proc/net/sockstat".as_slice()),
                        (b"PROC_NET_SOCKSTAT6", b"/proc/net/sockstat6")] {
        let data = match read(key, path) {
            Ok(data) => data,
            Err(e) => {
                if key.last() != Some(&b'6') { err(&[b"ss: get_sockstat: ", &sys::strerr(e), b"\n"]); }
                break;
            }
        };
        for line in data.split(|&c| c == b'\n') {
            let mut w = words(line);
            let Some(name) = w.next() else { continue; };
            let mut n = w.skip(1).step_by(2).map(|s| decimal(s).unwrap_or(0) as i32);
            let value = n.next().unwrap_or(0);
            match name {
                b"sockets:" => total = value,
                b"TCP:" => {
                    counts[2][0] = value;
                    orphans = n.next().unwrap_or(0);
                    wait = n.next().unwrap_or(0);
                    tcp = n.next().unwrap_or(0);
                }
                b"TCP6:" => counts[2][1] = value,
                b"RAW:" | b"RAW6:" => counts[0][(name.len() == 5) as usize] = value,
                b"UDP:" | b"UDP6:" => counts[1][(name.len() == 5) as usize] = value,
                b"FRAG:" | b"FRAG6:" => counts[4][(name.len() == 6) as usize] = value,
                _ => (),
            }
        }
    }
    for i in 0..2 { counts[3][i] = counts[0][i] + counts[1][i] + counts[2][i]; }
    let estab = established().unwrap_or_else(|e| { err(&[b"ss: get_snmpstat: ", &sys::strerr(e), b"\n"]); 0 });
    let mut out = Vec::with_capacity(320);
    for (label, value) in [(b"Total: ".as_slice(), total), (b"\nTCP:   ", tcp + wait), (b" (estab ", estab),
        (b", closed ", tcp + wait - counts[2][0] - counts[2][1]), (b", orphaned ", orphans), (b", timewait ", wait)] {
        out.extend(label);
        signed(&mut out, value);
    }
    out.extend(b")\n\nTransport Total     IP        IPv6\n");
    for (name, [v4, v6]) in [b"RAW".as_slice(), b"UDP", b"TCP", b"INET", b"FRAG"].into_iter().zip(counts) {
        out.extend(name);
        out.extend(b"\t ");
        for n in [v4 + v6, v4, v6] {
            out.push(b' ');
            let end = out.len() + 9;
            signed(&mut out, n);
            out.resize(out.len().max(end), b' ');
        }
        out.push(b'\n');
    }
    out.push(b'\n');
    cli::write(&out);
}
