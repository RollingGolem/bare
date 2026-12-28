use super::*;
use super::{diag::{wide, word, Socket}, print::hex};

#[derive(Default)]
pub(super) struct Groups {
    paths: Vec<(u64, Vec<u8>)>, loaded: bool, messages: Vec<u8>,
    missing: Arg,
}

impl Groups {
    // On x86-64 kernfs inode numbers are the full cgroup IDs. Only directories matter.
    fn load(&mut self) {
        self.loaded = true;
        let mounts = sys::read_file(b"/proc/mounts").unwrap_or_default();
        let root = mounts.split(|&c| c == b'\n').find_map(|line| {
            let mut fields = words(line).skip(1);
            let dir = fields.next()?;
            (fields.next()? == b"cgroup2").then_some(dir)
        });
        let Some(root) = root else {
            self.missing = b"Failed to find cgroup2 mount\n";
            self.messages.extend(self.missing);
            return;
        };
        self.missing = b"Failed to open cgroup2 by ID\n";
        let mut fs = [0u64; 15];
        if unsafe { rt::call(137, sys::cstr(root).as_ptr() as usize, fs.as_mut_ptr() as usize, 0, 0, 0, 0) } != 0 || fs[0] != 0x63677270 {
            self.messages.extend(b"Failed to get cgroup2 ID: No such file or directory\n");
            return;
        }
        if unsafe { sys::geteuid() } == 0 { self.missing = b""; }
        if let Some(st) = sys::do_stat(root, true) { self.paths.push((st.ino, b"/".to_vec())); }
        let mut i = 0;
        while i < self.paths.len() {
            let path = [root, &self.paths[i].1, b"\0"].concat();
            let fd = unsafe { sys::open(path.as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) };
            if fd >= 0 {
                if let Ok(list) = sys::list(fd) {
                    for (ino, kind, name) in sys::entries(&list) {
                        if kind != 4 || matches!(name, b".\0" | b"..\0") { continue; }
                        let parent = if i == 0 { &b""[..] } else { &self.paths[i].1 };
                        self.paths.push((ino, [parent, b"/", &name[..name.len()-1]].concat()));
                    }
                }
                unsafe { sys::close(fd); }
            }
            i += 1;
        }
        self.paths.sort_unstable_by_key(|e| e.0);
    }

    fn show(&mut self, id: u64, out: &mut Vec<u8>) {
        if !self.loaded { self.load(); }
        out.extend(b" cgroup:");
        if let Ok(i) = self.paths.binary_search_by_key(&id, |e| e.0) {
            out.extend(&self.paths[i].1);
        } else {
            self.messages.extend(self.missing);
            out.extend(b"unreachable:");
            hex(out, id, 1);
        }
    }

    pub fn errors(self) { let _ = sys::write_all(2, &self.messages); }
}

fn field(out: &mut Vec<u8>, label: &[u8], value: u64) {
    out.extend(label);
    num(out, value);
}

fn memory(out: &mut Vec<u8>, data: &[u8]) {
    if data.is_empty() { return; }
    let keys: &[Arg] = &[b" skmem:(r", b",rb", b",t", b",tb", b",f", b",w", b",o", b",bl", b",d"];
    for (&key, n) in keys.iter().zip(data.as_chunks::<4>().0) { field(out, key, u32::from_ne_bytes(*n) as u64); }
    out.push(b')');
}

fn shutdown(out: &mut Vec<u8>, attr: &[u8]) {
    if let Some(&mask) = attr.first() {
        out.extend([b' ', if mask & 1 == 0 { b'<' } else { b'-' }, b'-', if mask & 2 == 0 { b'>' } else { b'-' }]);
    }
}

fn timer(out: &mut Vec<u8>, s: &Socket) {
    let timer = s.raw[2] as usize;
    if timer == 0 { return; }
    let names: &[Arg] = &[b"off", b"on", b"keepalive", b"timewait", b"persist", b"unknown"];
    out.extend(b" timer:(");
    out.extend(if s.db == SCTP { b"T3_RTX" } else { names[timer.min(5)] });
    out.push(b',');
    let ms = word(s.raw, 52) as u64;
    let (minutes, secs, part) = (ms / 60000, ms / 1000 % 60, ms % 1000);
    if minutes != 0 { num(out, minutes); out.extend(b"min"); }
    let fractional = minutes == 0 && secs < 10 && part != 0;
    if secs != 0 && minutes < 10 {
        num(out, secs);
        if fractional { out.push(b'.'); } else { out.extend(b"sec"); }
    }
    if fractional {
        out.extend(&digits(1000 + part, &mut [0;20])[1..]);
        out.extend(if secs != 0 { &b"sec"[..] } else { b"ms" });
    }
    field(out, b",", s.raw[3] as u64);
    out.push(b')');
}

fn identity(out: &mut Vec<u8>, s: &Socket, uid: u32, pos: usize) {
    nonzero(out, b" uid:", uid as u64);
    field(out, b" ino:", s.ino as u64);
    out.extend(b" sk:");
    hex(out, wide(s.raw, pos), 1);
}

fn link(c: &Config, s: &Socket, out: &mut Vec<u8>) -> Option<()> {
    let sep: &[u8] = if c.oneline { b" " } else { b"\n\t" };
    if s.af == LINK {
        if s.has(2) || s.has(3) || s.has(4) { return None; }
        identity(out, s, s.value(5), 8);
        if s.has(0) {
            let info = s.attr[0];
            out.extend(sep);
            field(out, b"ver:", word(info, 4) as u64);
            field(out, b" cpy_thresh:", word(info, 12) as u64);
            let flags = word(info, 20);
            out.extend(b" flags( ");
            if flags == 0 { out.push(b'0'); }
            for (i, key) in [b"running".as_slice(), b" auxdata", b" origdev", b" vnethdr", b" loss"].iter().enumerate() {
                if flags & (1 << i) != 0 { out.extend(*key); }
            }
            out.extend(b" )");
        }
    } else {
        if s.has(5) { return None; }
        identity(out, s, s.value(2), 8);
        for (n, label) in [(3, b"rx(entries:".as_slice()), (4, b"tx(entries:")] {
            if s.has(n) { out.extend(sep); field(out, label, s.value(n) as u64); out.push(b')'); }
        }
        if s.has(9) {
            out.extend(sep);
            for (i, key) in [b"stats(rx dropped:".as_slice(), b",rx invalid:", b",rx queue full:", b",rx fill ring empty:",
                b",tx invalid:", b",tx ring empty:"].iter().enumerate() { field(out, key, wide(s.attr[9], i*8)); }
            out.push(b')');
        }
    }
    Some(())
}

fn inet(c: &Config, s: &Socket, out: &mut Vec<u8>, groups: &mut Groups) -> Option<()> {
    if c.timers { timer(out, s); }
    let group = wide(s.attr[21], 0);
    if c.details {
        identity(out, s, word(s.raw, 64), 44);
        if s.value(15) != 0 { out.extend(b" fwmark:0x"); hex(out, s.value(15) as u64, 1); }
        if group != 0 { groups.show(group, out); }
        if let Some(&only) = s.attr[11].first() { field(out, b" v6only:", only as u64); }
        shutdown(out, s.attr[8]);
    }
    if c.tos {
        for (i, label) in [(5, b" tos:".as_slice()), (6, b" tclass:"), (17, b" class_id:")] {
            if let Some(&byte) = s.attr[i].first() {
                let val = if i == 17 { s.value(i) } else { byte as u32 };
                out.extend(label);
                if val != 0 { out.extend(b"0x"); }
                hex(out, val as u64, 1);
            }
        }
    }
    if c.cgroup && s.has(21) { groups.show(group, out); }
    if c.sockopt && s.attr[22].len() >= 2 {
        let flags = u16::from_le_bytes([s.attr[22][0],s.attr[22][1]]);
        let labels: &[Arg] = &[b" recverr", b" is_icsk", b" freebind", b" hdrincl", b" mc_loop",
            b" transparent", b" mc_all", b" nodefrag", b" bind_addr_no_port", b" recverr_rfc4884", b" defer_connect"];
        out.extend(if c.oneline { &b" "[..] } else { b"\n\t" });
        out.extend(b"inet-sockopt: (");
        for (i, &label) in labels.iter().enumerate() {
            if flags & (1 << i) != 0 { out.extend(label); }
        }
        out.push(b')');
    }
    if c.memory || c.info && s.db != UDP && s.attr[10].first() != Some(&17) {
        if !c.oneline { out.extend(b"\n\t"); }
        if s.has(18) { return None; }
        memory(out, s.attr[7]);
        match s.db {
            SCTP => sctp_info(s, out)?,
            MPTCP => mptcp_info(s.attr[2], out),
            TCP => {
                if s.has(2) { tcp_info(c, s, out); }
                if s.has(19) { ulp(s.attr[19], out)?; }
            }
            _ if s.has(2) => return None,
            _ => (),
        }
    }
    Some(())
}

pub(super) fn extra(c: &Config, s: &Socket, out: &mut Vec<u8>, groups: &mut Groups) -> Option<()> {
    match s.af {
        V4 | V6 => inet(c, s, out, groups)?,
        NL if c.processes => {
            if c.details { out.extend(b" sk=0 cb=0 groups=0x"); hex(out, s.value(1) as u64, 8); }
            if c.memory { out.push(b'\t'); memory(out, s.attr[0]); }
        }
        LOCAL => {
            if c.memory { memory(out, s.attr[5]); }
            if c.details {
                shutdown(out, s.attr[6]);
                if s.has(1) {
                    let dev = word(s.attr[1], 4);
                    field(out, b" ino:", s.value(1) as u64);
                    field(out, b" dev:", (dev >> 8 & 4095) as u64);
                    field(out, b"/", ((dev & 255) | ((dev >> 12) & !255)) as u64);
                }
                if s.has(3) {
                    out.extend(b" peers:");
                    for &p in s.attr[3].as_chunks::<4>().0 { field(out, b" ", u32::from_ne_bytes(p) as u64); }
                }
            }
        }
        LINK | AF_XDP => {
            if c.details { link(c, s, out)?; }
            if c.memory { memory(out, s.attr[if s.af == LINK {6} else {8}]); }
        }
        _ => (),
    }
    Some(())
}

// The measurements below are nonnegative normal doubles, or zero.
fn real(out: &mut Vec<u8>, x: f64, fmt: u8, prec: usize) {
    use bare::num::{format, Ld, ZERO};
    let bits = x.to_bits();
    let n = if x == 0.0 { ZERO } else {
        Ld { m: (bits << 11) | (1 << 63), e: (bits >> 52) as i32 - 1086, ..ZERO }
    };
    format(&n, Default::default(), 0, Some(prec), fmt, out);
}

fn metric(out: &mut Vec<u8>, value: u32) { real(out, value as f64 / 1000., b'g', 6); }

fn rate(out: &mut Vec<u8>, numeric: bool, value: f64) {
    if numeric { real(out, value, b'f', 0); }
    else {
        let mut unit = 0;
        let mut scale = 1.;
        while value >= scale * 1000. && unit < 4 { unit += 1; scale *= 1000.; }
        real(out, value / scale, b'g', if unit == 0 { 6 } else { 3 });
        if unit != 0 { out.push(b"kMGT"[unit-1]); }
    }
    out.extend(b"bps");
}

fn nonzero(out: &mut Vec<u8>, label: &[u8], n: u64) {
    if n != 0 { field(out, label, n); }
}

fn tcp_info(c: &Config, s: &Socket, out: &mut Vec<u8>) {
    // linux/tcp.h tcp_info grows at the end. An absent tail reads as zero.
    let info = s.attr[2];
    let byte = |i: usize| info.get(i).copied().unwrap_or(0);
    let n = |i| word(info, i);
    let big = |i| wide(info, i);
    let flags = byte(5);
    if c.timers {
        for (mask, key) in [(1, b" ts".as_slice()), (64, b" usec_ts"), (2, b" sack"),
            (8, b" ecn"), (16, b" ecnseen"), (32, b" fastopen")] {
            if flags & mask != 0 { out.extend(key); }
        }
    }
    if !s.attr[4].is_empty() {
        out.push(b' ');
        out.extend(s.attr[4].split(|&x| x == 0).next().unwrap_or_default());
    }
    if flags & 4 != 0 {
        field(out, b" wscale:", (byte(6) & 15) as u64);
        field(out, b",", (byte(6) >> 4) as u64);
    }
    if n(8) != 0 && n(8) != 3000000 { out.extend(b" rto:"); metric(out, n(8)); }
    nonzero(out, b" backoff:", byte(4) as u64);
    if n(68) != 0 { out.extend(b" rtt:"); metric(out, n(68)); out.push(b'/'); metric(out, n(72)); }
    if n(12) != 0 { out.extend(b" ato:"); metric(out, n(12)); }
    for (key, offset) in [(b" mss:".as_slice(), 16), (b" pmtu:", 60), (b" rcvmss:", 20),
        (b" advmss:", 84), (b" cwnd:", 80)] { nonzero(out, key, n(offset) as u64); }
    if n(76) < 65535 { nonzero(out, b" ssthresh:", n(76) as u64); }
    for (key, offset) in [(b" bytes_sent:".as_slice(), 200), (b" bytes_retrans:", 208),
        (b" bytes_acked:", 120), (b" bytes_received:", 128)] { nonzero(out, key, big(offset)); }
    for (key, offset) in [(b" segs_out:".as_slice(), 136), (b" segs_in:", 140),
        (b" data_segs_out:", 156), (b" data_segs_in:", 152)] { nonzero(out, key, n(offset) as u64); }
    if s.has(9) {
        let d = s.attr[9];
        if word(d, 0) & 65535 == 0 { out.extend(b" dctcp:fallback_mode"); }
        else {
            field(out, b" dctcp:(ce_state:", (word(d, 0) >> 16) as u64);
            field(out, b",alpha:", word(d,4) as u64);
            field(out, b",ab_ecn:", word(d,8) as u64);
            field(out, b",ab_tot:", word(d,12) as u64);
            out.push(b')');
        }
    }
    if s.has(16) {
        let bbr = s.attr[16];
        out.extend(b" bbr:(bw:");
        rate(out, c.numeric, wide(bbr, 0) as f64 * 8.);
        out.extend(b",mrtt:");
        metric(out, word(bbr, 8));
        for (key, k) in [(b",pacing_gain:".as_slice(), 12), (b",cwnd_gain:", 16)] {
            if word(bbr, k) != 0 { out.extend(key); real(out, word(bbr, k) as f64 / 256., b'g', 6); }
        }
        out.push(b')');
    }
    let vegas = word(s.attr[3], 8);
    let rtt = if s.value(3) != 0 && vegas != 0 && vegas != 0x7fffffff { vegas } else { n(68) };
    if rtt != 0 && n(80) != 0 && n(16) != 0 {
        out.extend(b" send ");
        rate(out, c.numeric, n(80) as f64 * n(16) as f64 * 8000000. / rtt as f64);
    }
    for (key, offset) in [(b" lastsnd:".as_slice(), 44), (b" lastrcv:", 52), (b" lastack:", 56)] {
        nonzero(out, key, n(offset) as u64);
    }
    if !matches!(big(104), 0 | u64::MAX) {
        out.extend(b" pacing_rate ");
        rate(out, c.numeric, big(104) as f64 * 8.);
        if !matches!(big(112), 0 | u64::MAX) { out.push(b'/'); rate(out, c.numeric, big(112) as f64 * 8.); }
    }
    if big(160) != 0 { out.extend(b" delivery_rate "); rate(out, c.numeric, big(160) as f64 * 8.); }
    nonzero(out, b" delivered:", n(192) as u64);
    nonzero(out, b" delivered_ce:", n(196) as u64);
    if byte(7) & 1 != 0 { out.extend(b" app_limited"); }
    if big(168) != 0 {
        field(out, b" busy:", big(168) / 1000);
        out.extend(b"ms");
        for (key, offset) in [(b" rwnd_limited:".as_slice(), 176), (b" sndbuf_limited:", 184)] {
            let v = big(offset);
            if v != 0 {
                field(out, key, v / 1000);
                out.extend(b"ms(");
                real(out, 100. * v as f64 / big(168) as f64, b'f', 1);
                out.extend(b"%)");
            }
        }
    }
    nonzero(out, b" unacked:", n(24) as u64);
    if n(36) != 0 || n(100) != 0 {
        field(out, b" retrans:", n(36) as u64);
        field(out, b"/", n(100) as u64);
    }
    nonzero(out, b" lost:", n(32) as u64);
    if s.state != 10 { nonzero(out, b" sacked:", n(28) as u64); }
    nonzero(out, b" dsack_dups:", n(216) as u64);
    nonzero(out, b" fackets:", n(40) as u64);
    if n(88) != 3 { field(out, b" reordering:", n(88) as u64); }
    nonzero(out, b" reord_seen:", n(220) as u64);
    if n(92) != 0 { out.extend(b" rcv_rtt:"); metric(out, n(92)); }
    nonzero(out, b" rcv_space:", n(96) as u64);
    nonzero(out, b" rcv_ssthresh:", n(64) as u64);
    nonzero(out, b" notsent:", n(144) as u64);
    if !matches!(n(148), 0 | u32::MAX) { out.extend(b" minrtt:"); metric(out, n(148)); }
    for (key, offset) in [(b" rcv_ooopack:".as_slice(),224), (b" snd_wnd:",228),
        (b" rcv_wnd:",232), (b" rehash:",236)] { nonzero(out, key, n(offset) as u64); }
}

pub(super) const SCTP_STATE: &[Arg] = &[b"CLOSED", b"COOKIE_WAIT", b"COOKIE_ECHOED", b"ESTAB",
    b"SHUTDOWN_PENDING", b"SHUTDOWN_SENT", b"SHUTDOWN_RECEIVED", b"ACK_SENT"];

fn sctp_info(s: &Socket, out: &mut Vec<u8>) -> Option<()> {
    for (k, label) in [(12, b" locals:".as_slice()), (13, b" peers:")] {
        for (i, sa) in s.attr[k].as_chunks::<128>().0.iter().enumerate() {
            out.extend(if i == 0 { label } else { b"," });
            match sa[0] {
                V4 => print::ipv4(out, &sa[4..8]),
                V6 => print::ipv6(out, &sa[8..24]),
                _ => (),
            }
        }
    }
    let data = s.attr[2];
    if data.is_empty() { return Some(()); }
    let n = |pos| word(data, pos);
    if n(0) != 0 { out.extend(b" tag:"); hex(out, n(0) as u64, 0); }
    if n(4) != 0 { out.extend(b" state:"); out.extend(*SCTP_STATE.get(n(4) as usize)?); }
    nonzero(out, b" rwnd:", n(8) as u64);
    for (i, key) in [b" unackdata:".as_slice(), b" penddata:", b" instrms:", b" outstrms:"].iter().enumerate() {
        nonzero(out, key, (n(12+i*2) & 65535) as u64);
    }
    for (i, key) in [b" inqueue:".as_slice(), b" outqueue:", b" overerr:", b" maxburst:", b" maxseg:", b" prwnd:"].iter().enumerate() {
        nonzero(out, key, n(24+i*4) as u64);
    }
    if n(48) != 0 { out.extend(b" ptag:"); hex(out, n(48) as u64, 0); }
    for (key, i) in [(b" pcapable:".as_slice(), 52), (b" psack:", 53), (b" autoclose:", 344), (b" adapind:", 348),
        (b" pdpoint:", 352), (b" nodelay:", 356), (b" nofrag:", 357), (b" v4mapped:", 358), (b" fraginl:", 359)] {
        let val = if (344..356).contains(&i) { n(i) } else { data.get(i).copied().unwrap_or(0) as u32 };
        nonzero(out, key, val as u64);
    }
    Some(())
}

fn mptcp_info(data: &[u8], out: &mut Vec<u8>) {
    let byte = |i: usize| data.get(i).copied().unwrap_or(0) as u64;
    for (i, key) in [b" subflows:".as_slice(), b" add_addr_signal:", b" add_addr_accepted:", b" subflows_max:",
        b" add_addr_signal_max:", b" add_addr_accepted_max:"].iter().enumerate() { nonzero(out, key, byte(i)); }
    if word(data, 8) & 1 != 0 { out.extend(b" fallback"); }
    if word(data, 8) & 2 != 0 { out.extend(b" remote_key"); }
    if word(data, 12) != 0 { out.extend(b" token:"); hex(out, word(data, 12) as u64, 0); }
    for (i, key) in [b" write_seq:".as_slice(), b" snd_una:", b" rcv_nxt:"].iter().enumerate() {
        nonzero(out, key, wide(data, 16+i*8));
    }
    nonzero(out, b" local_addr_used:", byte(40));
    nonzero(out, b" local_addr_max:", byte(41));
    nonzero(out, b" csum_enabled:", byte(42));
    nonzero(out, b" retransmits:", word(data, 44) as u64);
    for (i, key) in [b" bytes_retrans:".as_slice(), b" bytes_sent:", b" bytes_received:", b" bytes_acked:"].iter().enumerate() {
        nonzero(out, key, wide(data, 48+i*8));
    }
    nonzero(out, b" subflows_total:", byte(80));
    nonzero(out, b" endp_laminar_max:", byte(81));
    nonzero(out, b" last_data_sent:", word(data, 84) as u64);
    nonzero(out, b" last_data_recv:", word(data, 88) as u64);
    nonzero(out, b" last_ack_recv:", word(data, 92) as u64);
}

fn ulp(data: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let mut attrs = [&[][..]; 4];
    diag::attributes(data, &mut attrs)?;
    if !attrs[1].is_empty() {
        out.extend(b" tcp-ulp-");
        out.extend(attrs[1].split(|&x| x == 0).next()?);
    }
    if !attrs[2].is_empty() { return None; }
    if attrs[3].is_empty() { return Some(()); }
    let mut sf = [&[][..]; 11];
    let present = diag::attributes(attrs[3], &mut sf)?;
    let flags = word(sf[8], 0);
    if flags != 0 {
        out.extend(b" flags:");
        for (i, &key) in b"MmJjBbecv".iter().enumerate() {
            if flags & (1 << i) != 0 { out.push(key); }
        }
    }
    if present & 0x606 == 0x606 {
        for k in [1, 2] {
            out.extend(if k == 1 { b" token:".as_slice() } else { b"/" });
            hex(out, word(sf[k], 0) as u64, 4);
            field(out, b"(id:", *sf[k+8].first()? as u64);
            out.push(b')');
        }
    }
    if !sf[4].is_empty() { field(out, b" seq:", wide(sf[4], 0)); }
    for (k, label) in [(5, b" sfseq:".as_slice()), (6, b" ssnoff:"), (7, b" maplen:")] {
        if !sf[k].is_empty() { field(out, label, word(sf[k], 0) as u64); }
    }
    Some(())
}
