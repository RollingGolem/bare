// Socket statistics from Linux SOCK_DIAG and /proc/net.
#![forbid(unsafe_code)]
use bare::{fs, sys::socket, cli::{self, Long, Options}, num::digits, prelude::*, rt, sys};

mod diag;
mod details;
mod filter;
mod names;
mod print;
mod summary;

type Arg = &'static [u8];

const TCP: u32 = 1;
const UDP: u32 = 2;
const RAW: u32 = 4;
const DCCP: u32 = 8;
const SCTP: u32 = 16;
const MPTCP: u32 = 32;
const INET: u32 = TCP | UDP | RAW | DCCP | SCTP | MPTCP;
const U_STR: u32 = 64;
const U_DGR: u32 = 128;
const U_SEQ: u32 = 256;
const UNIX: u32 = U_STR | U_DGR | U_SEQ;
const P_RAW: u32 = 512;
const P_DGR: u32 = 1024;
const PACKET: u32 = P_RAW | P_DGR;
const NETLINK: u32 = 2048;
const V_STR: u32 = 4096;
const V_DGR: u32 = 8192;
const VSOCK: u32 = V_STR | V_DGR;
const XDP: u32 = 16384;
const ALL: u32 = INET | UNIX | PACKET | NETLINK | VSOCK | XDP;

const LOCAL: u8 = 1;
const V4: u8 = 2;
const V6: u8 = 10;
const BOTH: u64 = (1 << V4) | (1 << V6);
const NL: u8 = 16;
const LINK: u8 = 17;
const VM: u8 = 40;
const AF_XDP: u8 = 44;
const FAMILIES: &[(Arg, u8, u32)] = &[
    (b"inet", V4, INET), (b"inet6", V6, INET), (b"unix", LOCAL, UNIX),
    (b"link", LINK, PACKET), (b"netlink", NL, NETLINK), (b"vsock", VM, VSOCK), (b"xdp", AF_XDP, XDP),
];

const STATES: u32 = (1 << 14) - 1;
const UNCONN: u32 = 1 << 7;
const LISTEN: u32 = 1 << 10;
const BUCKET: u32 = (1 << 3) | (1 << 6);
const CONNECTED: u32 = STATES & !(LISTEN | UNCONN);
const DEFAULT: u32 = CONNECTED & !BUCKET;
const HELP: Arg = include_bytes!("sockets/help.txt");

fn state(s: &[u8]) -> Option<u32> {
    let names: &[Arg] = &[b"unknown", b"established", b"syn-sent", b"syn-recv", b"fin-wait-1",
        b"fin-wait-2", b"time-wait", b"unconnected", b"close-wait", b"last-ack", b"listening", b"closing"];
    if let Some(i) = names.iter().position(|name| s.eq_ignore_ascii_case(name)) { return Some(1 << i); }
    let sets: &[(Arg, u32)] = &[
        (b"close", UNCONN), (b"closed", UNCONN), (b"syn-rcv", 1 << 3), (b"all", STATES),
        (b"connected", CONNECTED), (b"synchronized", CONNECTED & !(1 << 2)), (b"bucket", BUCKET),
        (b"big", STATES & !BUCKET), (b"bound-inactive", 1 << 13),
    ];
    sets.iter().find_map(|&(name, mask)| s.eq_ignore_ascii_case(name).then_some(mask))
}

#[derive(Default)]
struct Config {
    tables: u32, families: u64, preferred: u8, states: u32,
    numeric: bool, no_header: bool, no_queues: bool, processes: bool, threads: bool,
    timers: bool, details: bool, memory: bool, info: bool, oneline: bool, tos: bool,
    sockopt: bool, cgroup: bool, summary: bool,
}

fn table(token: &[u8]) -> Option<u32> {
    Some(match token.strip_prefix(b"!").unwrap_or(token) {
        b"all" => ALL, b"inet" => INET, b"tcp" => TCP, b"udp" => UDP, b"raw" => RAW,
        b"dccp" => DCCP, b"mptcp" => MPTCP, b"sctp" => SCTP, b"unix" => UNIX,
        b"unix_stream" | b"u_str" => U_STR, b"unix_dgram" | b"u_dgr" => U_DGR,
        b"unix_seqpacket" | b"u_seq" => U_SEQ, b"packet" => PACKET, b"netlink" => NETLINK,
        b"packet_raw" | b"p_raw" => P_RAW, b"packet_dgram" | b"p_dgr" => P_DGR,
        b"vsock" => VSOCK, b"vsock_stream" | b"v_str" => V_STR, b"vsock_dgram" | b"v_dgr" => V_DGR,
        b"xdp" => XDP, b"tipc" => return None,
        _ => { err(&[b"ss: \"", token, b"\" is illegal socket table id\n"]); usage() }
    })
}

fn err(parts: &[&[u8]]) { let _ = sys::write_all(2, &parts.concat()); }
fn usage() -> ! { let _ = sys::write_all(2, HELP); cli::exit(255) }
fn help() -> ! { cli::write(HELP); cli::exit(0) }
fn num(out: &mut Vec<u8>, n: u64) { out.extend(digits(n, &mut [0; 20])); }
fn signed(out: &mut Vec<u8>, n: i32) { if n < 0 { out.push(b'-'); } num(out, n.unsigned_abs() as u64); }
fn words(s: &[u8]) -> impl Iterator<Item=&[u8]> { s.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()) }
fn decimal(s: &[u8]) -> Option<u32> { core::str::from_utf8(s).ok()?.parse().ok() }

const fn flag(name: &'static str, key: u8) -> Long { Long(name, key as u32, 0) }
const fn arg(name: &'static str, key: u8) -> Long { Long(name, key as u32, 1) }
const LONG: &[Long] = &[
    flag("numeric", b'n'), flag("resolve", b'r'), flag("options", b'o'), flag("extended", b'e'),
    flag("memory", b'm'), flag("info", b'i'), flag("processes", b'p'), flag("threads", b'T'),
    flag("bpf", b'b'), flag("events", b'E'), flag("dccp", b'd'), flag("tcp", b't'), flag("sctp", b'S'),
    flag("udp", b'u'), flag("raw", b'w'), flag("unix", b'x'), flag("tipc", 0), flag("vsock", 1),
    flag("all", b'a'), flag("listening", b'l'), flag("bound-inactive", b'B'),
    flag("ipv4", b'4'), flag("ipv6", b'6'), flag("packet", b'0'),
    arg("family", b'f'), arg("socket", b'A'), arg("query", b'A'), flag("summary", b's'),
    arg("diag", b'D'), arg("filter", b'F'), flag("version", b'V'), flag("help", b'h'),
    flag("context", b'Z'), flag("contexts", b'z'), arg("net", b'N'), flag("tipcinfo", 6),
    flag("tos", 2), flag("cgroup", 3), flag("kill", b'K'), flag("no-header", b'H'),
    flag("no-queues", b'Q'), flag("xdp", 4), flag("mptcp", b'M'), flag("oneline", b'O'),
    flag("inet-sockopt", 5), flag("bpf-maps", 7), arg("bpf-map-id", 8),
];

fn unsupported(key: u8) -> bool {
    matches!(key, b'K' | b'D' | b'F' | b'N' | b'E' | b'r' | b'b' | b'Z' | b'z' | 0 | 6..=8)
}

// Check even the options after help or an error before printing anything.
fn handoff(arg: &[u8]) -> bool {
    let Some(rest) = arg.strip_prefix(b"-") else { return false; };
    if let Some(long) = rest.strip_prefix(b"-") {
        let name = long.split(|&c| c == b'=').next().unwrap();
        let mut candidates = LONG.iter().filter(|l| l.0.as_bytes().starts_with(name));
        return candidates.next().is_some_and(|l| unsupported(l.1 as u8) &&
            (l.0.as_bytes() == name || candidates.next().is_none()));
    }
    rest.iter().copied().take_while(|c| !matches!(c, b'A' | b'f')).any(unsupported)
}

impl Config {
    fn family(&mut self, af: u8) {
        self.preferred = af;
        self.families |= 1 << af;
        self.states |= if matches!(af, NL | LINK | AF_XDP) { UNCONN } else { DEFAULT };
    }

    fn select(&mut self, db: u32) {
        self.tables |= db;
        if db & (TCP | MPTCP | DCCP | SCTP | U_STR | U_SEQ | VSOCK) != 0 { self.states |= DEFAULT; }
        if db & (UDP | RAW) != 0 { self.states |= 2; }
        if db & (PACKET | NETLINK | XDP | U_DGR) != 0 { self.states |= UNCONN; }
    }

    fn parse(&mut self, args: &[Arg]) -> Option<Vec<Arg>> {
        let mut opts = Options::new(args, b"fADFN", b"", LONG, usage);
        let (mut query, mut states) = (false, 0);
        while let Some((k, arg)) = opts.next() {
            match k as u8 {
                key if unsupported(key) => return None,
                b'n' => self.numeric = true, b'H' => self.no_header = true, b'Q' => self.no_queues = true,
                b'O' => self.oneline = true, b'p' => self.processes = true, b'T' => self.threads = true,
                b'o' => self.timers = true, b'e' => { self.details = true; self.timers = true; }
                b'm' => self.memory = true, b'i' => self.info = true, b's' => self.summary = true,
                2 => self.tos = true, 3 => self.cgroup = true, 5 => self.sockopt = true,
                b'a' => states = STATES, b'l' => states = LISTEN | UNCONN, b'B' => states = 1 << 13,
                b't' => self.select(TCP), b'u' => self.select(UDP), b'w' => self.select(RAW),
                b'd' => self.select(DCCP), b'S' => self.select(SCTP), b'M' => self.select(MPTCP),
                b'4' => self.family(V4), b'6' => self.family(V6), b'x' => self.family(LOCAL),
                b'0' => self.family(LINK), 1 => self.family(VM), 4 => self.family(AF_XDP),
                b'f' => {
                    let s = arg?;
                    if s == b"help" { help(); }
                    if s == b"tipc" { return None; }
                    let Some(&(_, af, _)) = FAMILIES.iter().find(|&&(name,_,_)| name == s) else {
                        err(&[b"ss: \"", s, b"\" is invalid family\n"]); usage()
                    };
                    self.family(af);
                }
                b'A' => {
                    if !query {
                        self.tables = 0;
                        if states == 0 { states = DEFAULT; }
                        query = true;
                    }
                    for part in arg?.split(|&c| c == b',') {
                        if part.starts_with(b"!") { self.tables &= !table(part)?; }
                        else { self.select(table(part)?); }
                    }
                }
                b'v' | b'V' => { cli::write(b"ss utility, iproute2-7.0.0\n"); cli::exit(0) }
                b'h' => help(),
                _ => opts.invalid(k),
            }
        }
        let default = !query && self.tables == 0 && self.families == 0;
        if self.summary && default && opts.free.is_empty() { summary::show(); cli::exit(0); }
        let mut i = 0;
        while let Some(&kind @ (b"state" | b"exclude" | b"excl")) = opts.free.get(i) {
            let Some(&s) = opts.free.get(i+1) else {
                self.fail(255, &[b"Command line is not complete. Try option \"help\"\n"])
            };
            let set = state(s).unwrap_or_else(|| self.fail(255, &[b"ss: wrong state name: ", s, b"\n"]));
            if i == 0 { states = if kind == b"state" { 0 } else { STATES }; }
            if kind == b"state" { states |= set; } else { states &= !set; }
            i += 2;
        }
        if default {
            self.select(ALL);
            if states == 0 { states = DEFAULT; }
        }
        if states != 0 { self.states = states; }
        if self.tables & INET != 0 && self.families & BOTH == 0 {
            self.families |= BOTH;
        }
        for &(_, af, db) in FAMILIES {
            if db != INET && self.tables & db != 0 { self.families |= 1 << af; }
            if self.families & (1 << af) != 0 && self.tables & db == 0 { self.tables |= db; }
        }
        if self.tables == 0 { self.fail(0, &[b"ss: no socket tables to show with such filter.\n"]); }
        opts.free.drain(..i);
        Some(opts.free)
    }

    fn dual_tcp(&self) -> bool {
        self.families & BOTH == BOTH && !matches!(self.preferred, V4 | V6)
    }

    fn fail(&self, code: i32, parts: &[&[u8]]) -> ! {
        err(parts);
        if self.summary { summary::show(); }
        cli::exit(code)
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    if args[1..].iter().any(|a| handoff(a)) { cli::original(args); }
    let mut c = Config::default();
    let rest = c.parse(args).unwrap_or_else(|| cli::original(args));
    if [b"PROC_ROOT".as_slice(), b"TCPDIAG_FILE", b"PROC_NET_TCP", b"PROC_NET_UDP", b"PROC_NET_RAW",
        b"PROC_NET_UNIX", b"PROC_NET_PACKET", b"PROC_NET_NETLINK", b"PROC_NET_DCCP", b"PROC_NET_SCTP",
        b"PROC_NET_MPTCP"].iter().any(|k| rt::getenv(k).is_some()) { cli::original(args); }
    let filter = filter::parse(&mut c, &rest).unwrap_or_else(|| cli::original(args));
    let mut out = print::Output::new(&c);
    diag::collect(&c, &filter, &mut out).unwrap_or_else(|| cli::original(args));
    if c.summary { summary::show(); }
    out.finish();
    0
}
