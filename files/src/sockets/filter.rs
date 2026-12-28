use super::*;
use super::diag::{word, Socket};
use bare::pattern::{Pat, PO};

#[derive(Default)]
pub(super) struct Filter {
    expr: Option<Expr>,
    pub code: Vec<u32>,
}

enum Expr {
    And(Box<Expr>, Box<Expr>), Or(Box<Expr>, Box<Expr>), Not(Box<Expr>),
    Host { end: usize, af: u8, bits: u8, addr: [u8;16], port: i64 },
    Port { end: usize, ge: bool, port: i64 },
    Unix(usize, Box<Pat>), Device(u32), Mark(u32, u32), Auto(u32, u32),
}

impl Filter {
    pub fn matches(&self, s: &Socket) -> bool { self.expr.as_ref().is_none_or(|e| e.matches(s)) }
}

impl Expr {
    fn matches(&self, s: &Socket) -> bool {
        match *self {
            Self::And(ref l, ref r) => l.matches(s) && r.matches(s),
            Self::Or(ref l, ref r) => l.matches(s) || r.matches(s),
            Self::Not(ref x) => !x.matches(s),
            Self::Device(n) => s.iface == n,
            Self::Mark(mark, mask) => s.value(15) & mask == mark,
            Self::Auto(lo, hi) => match s.af {
                LOCAL => {
                    let name = s.addr[0];
                    name.is_empty() || name.len() == 6 && name[0] == b'@' && name[1..].iter().all(|c| b"0123456789abcdef".contains(c))
                }
                LINK => s.port[0] == 0 && word(s.addr[0], 0) == 0,
                NL => s.port[0] < 0,
                VM => s.port[0] > 1023,
                _ => (lo..=hi).contains(&(s.port[0] as u32)),
            },
            Self::Unix(end, ref pattern) => pattern.matches(s.addr[end]),
            Self::Port { end, ge, port } => if ge { s.port[end] as i64 >= port } else { s.port[end] as i64 <= port },
            Self::Host { end, af, bits, ref addr, port } => {
                if port != -1 && s.port[end] as i64 != port { return false; }
                if bits == 0 { return true; }
                let mut a = s.addr[end];
                if a.is_empty() { a = &[0;16]; }
                let same = |v: &[u8]| {
                    let n = (bits / 8) as usize;
                    let rem = bits % 8;
                    v.get(..n) == Some(&addr[..n]) && (rem == 0 || v.get(n).is_some_and(|x| (x ^ addr[n]) >> (8-rem) == 0))
                };
                same(a) || af == V4 && s.af == V6 && a.starts_with(&[0,0,0,0,0,0,0,0,0,0,255,255]) && same(&a[12..])
            }
        }
    }

    // Build INET_DIAG_REQ_BYTECODE backwards. A false branch jumps to an
    // already known suffix, or one word past the program to reject the socket.
    fn emit(&self, v: &mut Vec<u32>, fail: usize) -> Option<()> {
        let instruction = |v: &mut Vec<u32>, op: u32, len: u32| {
            let skip = (v.len() + 2 - fail) as u32;
            v.push(op | len << 10 | skip << 18);
        };
        match *self {
            Self::And(ref l, ref r) => { r.emit(v, fail)?; l.emit(v, fail)?; }
            Self::Or(ref l, ref r) => {
                let after = v.len();
                r.emit(v, fail)?;
                let alt = v.len();
                v.push(1 | 4 << 8 | ((alt - after + 1) as u32) << 18);
                l.emit(v, alt + 1)?;
            }
            Self::Not(ref x) => {
                instruction(v, 1, 1);
                x.emit(v, v.len())?;
            }
            Self::Host { end, af, bits, ref addr, port } => {
                let n = if af == V6 { 4 } else { 1 };
                for i in (0..n).rev() { v.push(word(addr, i*4)); }
                v.push(port as u32);
                v.push(af as u32 | (bits as u32) << 8);
                instruction(v, 7 + end as u32, n as u32 + 3);
            }
            Self::Port { end, ge, port } => {
                v.push((port as u32) << 16);
                instruction(v, 2 + end as u32*2 + (!ge) as u32, 2);
            }
            Self::Auto(..) => instruction(v, 6, 1),
            Self::Mark(mark, mask) => {
                v.extend([mask, mark]);
                instruction(v, 10, 3);
            }
            // ss evaluates the whole expression in user space when it contains dev.
            Self::Device(_) | Self::Unix(..) => return None,
        }
        Some(())
    }
}

fn integer(s: &[u8]) -> Option<i64> {
    let neg = s.starts_with(b"-");
    let s = if neg || s.starts_with(b"+") { &s[1..] } else { s };
    let (s, base) = if s.starts_with(b"0x") || s.starts_with(b"0X") { (&s[2..], 16) }
        else if s.starts_with(b"0b") || s.starts_with(b"0B") { (&s[2..], 2) }
        else if s.starts_with(b"0") { (s, 8) } else { (s, 10) };
    if !s.first()?.is_ascii_hexdigit() { return None; }
    let n = i64::from_str_radix(core::str::from_utf8(s).ok()?, base).ok()?;
    Some(if neg { -n } else { n })
}

fn ipv4(host: &[u8], short: bool) -> Option<[u8; 4]> {
    let mut addr = [0; 4];
    let mut parts = host.split(|&c| c == b'.').enumerate().peekable();
    while let Some((i, p)) = parts.next() {
        let n = u32::try_from(integer(p)?).ok()?;
        if n > 255 && short && i < 3 && parts.peek().is_none() && p.iter().all(u8::is_ascii_digit) && n.leading_zeros() >= 8*i as u32 {
            addr[i..].copy_from_slice(&n.to_be_bytes()[i..]);
        } else {
            *addr.get_mut(i)? = n.try_into().ok()?;
        }
    }
    Some(addr)
}

fn mask(s: &[u8]) -> Option<u8> {
    if let Some(n) = integer(s) { return n.try_into().ok(); }
    let mask = u32::from_be_bytes(ipv4(s, false)?);
    let host = !mask;
    (host & host.wrapping_add(1) == 0).then_some(mask.leading_ones() as u8)
}

fn prefix(s: &[u8], family: u8) -> Option<(u8, u8, [u8;16])> {
    let mut addr = [0;16];
    if matches!(s, b"" | b"*" | b"all" | b"any" | b"default") { return Some((0, 0, addr)); }
    let mut parts = s.split(|&c| c == b'/');
    let host = parts.next()?;
    let af = if host.contains(&b':') {
        addr = core::str::from_utf8(host).ok()?.parse::<core::net::Ipv6Addr>().ok()?.octets();
        V6
    } else if host.eq_ignore_ascii_case(b"localhost") {
        if family == V6 { addr[15] = 1; V6 } else { addr[..4].copy_from_slice(&[127,0,0,1]); V4 }
    } else {
        addr[..4].copy_from_slice(&ipv4(host, s == host)?);
        V4
    };
    if family != 0 && family != af { return None; }
    let max = if af == V4 { 32 } else { 128 };
    let bits = match parts.next() {
        Some(p) => mask(p)?,
        None => max,
    };
    (bits <= max && parts.next().is_none()).then_some((af, bits, addr))
}

fn endpoint(af: u8, value: &[u8], port_only: bool) -> Option<(u8, [u8;16], i64)> {
    let (host, port) = if port_only { (&b""[..], value) }
        else { value.split_at(rt::memchr(value, b':').unwrap_or(value.len())) };
    let port = match port.strip_prefix(b":").unwrap_or(port) {
        b"" | b"*" => -1,
        b"kernel" if af == NL => 0,
        p if af == LINK => integer(p).or_else(|| names::index(p).map(i64::from))?,
        p if af == VM => u32::try_from(integer(p)?).ok()? as i64,
        p => integer(p)?,
    };
    let mut addr = [0;16];
    if matches!(host, b"" | b"*") { return Some((0, addr, port)); }
    let number = || u32::try_from(integer(host)?).ok();
    let n = match af {
        NL => names::PROTOCOLS.iter().position(|&s| s == host).map(|n| n as u32)
            .or_else(|| number().filter(|&n| n <= 255))?,
        LINK if host.eq_ignore_ascii_case(b"ipv4") => 0x800,
        LINK => names::ETHER.iter().find_map(|&(n, s)| s.eq_ignore_ascii_case(host).then_some(n))
            .or_else(|| number().filter(|&n| n <= 65535))?,
        _ => number()?,
    };
    addr[..4].copy_from_slice(&n.to_ne_bytes());
    Some((32, addr, port))
}

fn host(c: &mut Config, end: usize, port_only: bool, mut value: &[u8], cmp: u8) -> Option<Expr> {
    let mut family = c.preferred;
    for &(name, af, _) in FAMILIES {
        if let Some(rest) = value.strip_prefix(name).and_then(|s| s.strip_prefix(b":")) {
            family = af;
            value = rest;
            break;
        }
    }
    if family != 0 {
        c.preferred = family;
        c.families = 1 << family;
    }
    if family == LOCAL {
        if cmp != b'=' { return Some(Expr::Port { end, port: -1, ge: cmp == b'>' }); }
        let o = PO { ext: false, nocase: true, utf8: false, iso: false };
        return Some(Expr::Unix(end, Box::new(Pat::new(value, o))));
    }
    if matches!(family, NL | LINK | VM) {
        let (bits, addr, port) = endpoint(family, value, port_only)
            .unwrap_or_else(|| c.fail(1, &[b"Cannot parse dst/src address.\n"]));
        return Some(if cmp == b'=' { Expr::Host { end, af: family, bits, addr, port } }
            else { Expr::Port { end, port, ge: cmp == b'>' } });
    }
    if family == AF_XDP { return None; }
    let (address, service) = if port_only {
        (&b""[..], value)
    } else if let Some(v) = value.strip_prefix(b"[") {
        let Some(k) = rt::memchr(v, b']') else { c.fail(1, &[b"Cannot parse dst/src address.\n"]); };
        (&v[..k], &v[k+1..])
    } else if let Some(v) = value.strip_prefix(b"*") {
        (&b""[..], v)
    } else {
        let from = rt::memchr(value, b'/').unwrap_or(0);
        value.split_at(rt::memrchr(&value[from..], b':').map_or(value.len(), |k| from+k))
    };
    let service = service.strip_prefix(b":").unwrap_or(service);
    let mut port = -1;
    if !service.is_empty() && !service.starts_with(b"*") {
        port = if let Some(n) = integer(service) { n }
            else { names::port(service, c.tables).unwrap_or_else(|| c.fail(1, &[
                b"Error: \"", service, b"\" does not look like a port.\nCannot parse dst/src address.\n"])) };
    }
    if cmp != b'=' { return Some(Expr::Port { end, port, ge: cmp == b'>' }); }
    let (af, bits, addr) = if let Some(p) = prefix(address, family) { p }
    else if address.contains(&b':') || address.contains(&b'/') || address.iter().all(|c| c.is_ascii_digit() || *c == b'.') || integer(address).is_some() {
        c.fail(1, &[b"Error: an inet prefix is expected rather than \"", address, b"\".\nCannot parse dst/src address.\n"])
    } else { return None; };
    Some(Expr::Host { end, af, bits, addr, port })
}

fn syntax(c: &Config) -> ! {
    c.fail(255, &[b"ss: bison bellows (while parsing filter): \"syntax error!\" Sorry.\n", HELP])
}

type Tokens<'a> = core::iter::Peekable<alloc::vec::IntoIter<&'a [u8]>>;

fn operator(value: &[u8]) -> (u8, bool) {
    match value {
        b"=" | b"==" | b"eq" => (b'=', false), b"!=" | b"ne" | b"neq" => (b'=', true),
        b">=" | b"ge" | b"geq" => (b'>', false), b"<=" | b"le" | b"leq" => (b'<', false),
        b">" | b"gt" => (b'<', true), b"<" | b"lt" => (b'>', true),
        _ => (0, false),
    }
}

fn term(c: &mut Config, tokens: &mut Tokens) -> Option<Expr> {
    let key = tokens.next().unwrap_or_else(|| syntax(c));
    match key {
        b"(" => {
            let group = expression(c, tokens)?;
            if tokens.next() != Some(b")".as_slice()) { syntax(c); }
            return Some(group);
        }
        b"!" | b"not" => return Some(Expr::Not(Box::new(term(c, tokens)?))),
        b"autobound" => { let (lo, hi) = names::ephemeral(); return Some(Expr::Auto(lo, hi)); }
        b"dst" | b"src" | b"sport" | b"dport" | b"dev" | b"fwmark" => (),
        b"cgroup" => return None,
        b")" | b"or" | b"and" | b"|" | b"&" | b"||" | b"&&" => syntax(c),
        _ if operator(key).0 != 0 => syntax(c),
        _ => { host(c, 0, false, key, b'=')?; syntax(c) }
    }
    let mut value = tokens.next().unwrap_or_else(|| syntax(c));
    let (op, negate) = operator(value);
    let port = matches!(key, b"dport" | b"sport");
    if !port && (op != 0 && op != b'=' || matches!(key, b"src" | b"dst") && negate) { syntax(c); }
    if op != 0 { value = tokens.next().unwrap_or_else(|| syntax(c)); }
    if operator(value).0 != 0 || matches!(value, b"(" | b")" | b"or" | b"and" | b"not" | b"!" | b"|" | b"&" |
        b"||" | b"&&" | b"src" | b"dst" | b"dport" | b"sport" | b"dev" | b"fwmark" | b"cgroup" | b"autobound") {
        syntax(c);
    }
    let test = if key == b"fwmark" {
        let mut parts = value.split(|&b| b == b'/');
        let parse = |s: &[u8]| integer(s).unwrap_or_else(|| c.fail(1, &[b"Cannot parse mark ", value, b".\n"])) as u32;
        let mark = parse(parts.next()?);
        Expr::Mark(mark, parts.next().map_or(u32::MAX, parse))
    } else if key == b"dev" {
        let id = names::index(value).or_else(|| u32::try_from(integer(value)?).ok())
            .unwrap_or_else(|| c.fail(1, &[b"Cannot parse device.\n"]));
        Expr::Device(id)
    } else {
        host(c, usize::from(key[0] == b'd'), port, value, if op == 0 { b'=' } else { op })?
    };
    Some(if negate { Expr::Not(Box::new(test)) } else { test })
}

fn expression(c: &mut Config, tokens: &mut Tokens) -> Option<Expr> {
    let mut expr = term(c, tokens)?;
    while let Some(&word) = tokens.peek() {
        let or = match word {
            b")" => break,
            b"|" | b"||" | b"or" => { tokens.next(); true }
            b"&" | b"&&" | b"and" => { tokens.next(); false }
            _ => false,
        };
        let (a, b) = (Box::new(expr), Box::new(term(c, tokens)?));
        expr = if or { Expr::Or(a, b) } else { Expr::And(a, b) };
    }
    Some(expr)
}

pub(super) fn parse(c: &mut Config, args: &[Arg]) -> Option<Filter> {
    if args.is_empty() { return Some(Filter::default()); }
    let mut buf = Vec::new();
    for arg in args {
        let mut escaped = false;
        for &b in *arg {
            if escaped { escaped = false; buf.push(b); }
            else if b == b'\\' { escaped = true; }
            else { buf.push(if matches!(b, b' ' | b'\t') { 0 } else { b }); }
        }
        buf.push(0);
    }
    let words: Vec<_> = buf.split(|&b| b == 0).filter(|w| !w.is_empty()).take(257).collect();
    if words.len() > 256 { return None; }
    if words.is_empty() { return Some(Filter::default()); }
    let mut tokens = words.into_iter().peekable();
    let expr = expression(c, &mut tokens)?;
    if tokens.next().is_some() { syntax(c); }
    let mut code = Vec::new();
    if c.families & BOTH != 0 {
        if expr.emit(&mut code, 0).is_some() { code.reverse(); } else { code.clear(); }
    }
    Some(Filter { expr: Some(expr), code })
}
