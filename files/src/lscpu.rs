// Linux CPU reports. Sysroot snapshots use the same readers as the running system.
use bare::{cli::{self, Long, Options}, num::digits, prelude::*, rt, sys};
use crate::die;

mod data;
mod report;
mod table;
use table::{Col, Table};

type Arg = &'static [u8];
type Bytes = Vec<u8>;

const HELP: &[u8] = b"
Usage:
 lscpu [options]

Display information about the CPU architecture.

Options:
 -a, --all               print both online and offline CPUs (default for -e)
 -b, --online            print online CPUs only (default for -p)
 -B, --bytes             print sizes in bytes rather than in human readable format
 -C, --caches[=<list>]   info about caches in extended readable format
 -c, --offline           print offline CPUs only
 -J, --json              use JSON for default or extended format
 -e, --extended[=<list>] print out an extended readable format
 -p, --parse[=<list>]    print out a parsable format
 -r, --raw               use raw output format (for -e, -p and -C)
 -s, --sysroot <dir>     use specified directory as system root
 -x, --hex               print hexadecimal masks rather than lists of CPUs
     --annotate[=<when>] annotate columns with a tooltip (always|never|auto)
 -y, --physical          print physical instead of logical IDs
     --hierarchic[=when] use subsections in summary (auto, never, always)
     --output-all        print all available columns for -e, -p or -C
     --arm-id[=<id>]     print the known ARM implementers and their names. If an id is given, print all the cores for that implementer.
     --arm-model <id>    print the name of the given ARM implementer and model. Requires --arm-id=<id>.

 -H, --list-columns      list the available columns
 -h, --help              display this help
 -V, --version           display version

For more details see lscpu(1).
";

const fn l(c: u8) -> u32 { c as u32 }
const LONG: &[Long] = &[
    Long("all", l(b'a'), 0), Long("online", l(b'b'), 0), Long("bytes", l(b'B'), 0), Long("caches", l(b'C'), 2),
    Long("offline", l(b'c'), 0), Long("help", l(b'h'), 0), Long("extended", l(b'e'), 2), Long("json", l(b'J'), 0),
    Long("parse", l(b'p'), 2), Long("raw", l(b'r'), 0), Long("sysroot", l(b's'), 1), Long("physical", l(b'y'), 0),
    Long("hex", l(b'x'), 0), Long("annotate", 256, 2), Long("version", l(b'V'), 0), Long("output-all", 257, 0),
    Long("hierarchic", 258, 2), Long("list-columns", l(b'H'), 0), Long("arm-id", 259, 2), Long("arm-model", 260, 1),
];

#[derive(Default)]
struct Opt {
    mode: u8, filter: u8, root: Arg, list: Option<Arg>, cols: Vec<Col>, all: bool, physical: bool, hex: bool, bytes: bool,
    json: bool, raw: bool, annotate: bool, tree: bool, width: usize,
}
impl Opt {
    fn summary(&self) -> bool { self.mode == 0 }
    fn parse(&self) -> bool { self.mode == b'p' }
    fn legacy(&self) -> bool { self.parse() && self.list.is_none() }
}

fn usage() -> ! {
    let _ = sys::write_all(2, b"Try 'lscpu --help' for more information.\n");
    cli::exit(1)
}
fn exclusive(old: &mut u8, new: u8) {
    if *old != 0 && *old != new {
        let name = |c: u8| LONG.iter().find(|x| x.1 == c as u32).unwrap().0.as_bytes();
        die(1, &[b"options --", name(*old), b" and --", name(new), b" cannot be combined"]);
    }
    *old = new;
}
fn unsigned(s: &[u8]) -> Option<(usize, &[u8])> {
    let (s, base) = match s {
        [b'0', b'x' | b'X', rest @ ..] => (rest, 16),
        [b'0', b'b' | b'B', rest @ ..] => (rest, 2),
        [b'0', ..] => (s, 8),
        _ => (s, 10),
    };
    let mut n = 0usize;
    let mut len = 0;
    for &c in s {
        let Some(d) = (c as char).to_digit(base) else { break };
        n = n.saturating_mul(base as usize).saturating_add(d as usize);
        len += 1;
    }
    (len != 0).then_some((n, &s[len..]))
}
fn arm_id(raw: &[u8], model: bool) {
    let s = raw.trim_ascii_start();
    let neg = s.starts_with(b"-");
    let s = if matches!(s.first(), Some(b'-' | b'+')) { &s[1..] } else { s };
    let value = unsigned(s).filter(|(_, rest)| rest.is_empty());
    let range = value.is_some_and(|(v, _)| v > if model { 4095 } else { 255 } || neg && v != 0);
    if range || value.is_none() {
        die(1, &[b"failed to parse ", if model { b"model" } else { b"implementer" }, b" id: '", raw, b"'",
            if range { b": Numerical result out of range" } else { b"" }]);
    }
}
fn output(out: &[u8]) -> i32 {
    if let Err(e) = sys::write_all(1, out) {
        if out.len() >= 4096 { cli::write_error(0); }
        if e != 9 { cli::write_error(e); }
    }
    0
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    if [b"LIBSMARTCOLS_DEBUG".as_slice(), b"LIBSMARTCOLS_DEBUG_PADDING", b"LSCPU_DEBUG", b"LIBUL_DEBUG"]
        .iter().any(|k| rt::getenv(k).is_some()) { cli::original(args) }
    let tty = unsafe { sys::isatty(1) } != 0;
    let mut o = Opt { tree: tty, ..Opt::default() };
    let mut annotate = None;
    let mut opts = Options::new(args, b"s", b"Cep", LONG, usage);
    let (mut columns, mut arm, mut implementer) = (false, 0, false);
    while let Some((option, arg)) = opts.next() {
        match option {
            256 => annotate = arg,
            257 => o.all = true,
            258 => o.tree = match arg.unwrap_or(b"always") {
                b"auto" => tty, b"always" => true, b"never" => false,
                _ => die(1, &[b"unsupported --flat argument"]),
            },
            259 | 260 => {
                arm = option;
                if let Some(a) = arg {
                    arm_id(a, option == 260);
                    implementer |= option == 259;
                }
            }
            _ => match option as u8 {
                b'h' => return output(HELP),
                b'V' => return output(b"lscpu from util-linux 2.42.4\n"),
                b'H' => columns = true,
                c @ (b'a' | b'b' | b'c') => exclusive(&mut o.filter, c),
                c @ (b'C' | b'e' | b'p') => {
                    exclusive(&mut o.mode, c);
                    arm = 0;
                    if let Some(a) = arg { o.list = Some(a.strip_prefix(b"=").unwrap_or(a)); }
                }
                b's' => o.root = arg.unwrap(),
                b'J' => o.json = true,
                b'r' => o.raw = true,
                b'B' => o.bytes = true,
                b'x' => o.hex = true,
                b'y' => o.physical = true,
                _ => opts.invalid(option),
            },
        }
    }
    o.annotate = match annotate.unwrap_or(b"auto") {
        b"auto" => tty, b"always" => true, b"never" => false,
        s => die(1, &[b"invalid argument of --annotate: ", s]),
    };
    if columns { return output(&table::columns(&o)); }
    if arm == 260 && !implementer { die(1, &[b"--arm-model option needs to be used with --arm-id"]); }
    if arm == 0 && o.filter != 0 && o.summary() {
        die(1, &[b"options --all, --online and --offline may only be used with options --extended or --parse."]);
    }
    if !opts.free.is_empty() { crate::say(&[b"bad usage"]); usage(); }
    // ARM implementer and part names require the architecture-specific database.
    if arm != 0 { cli::original(args) }
    if o.summary() {
        o.raw = false;
        if tty && !o.json {
            let mut w = [0u16; 4];
            unsafe { rt::call(16, 1, 0x5413, w.as_mut_ptr() as usize, 0, 0, 0); }
            o.width = if w[1] != 0 { w[1] as usize } else {
                rt::getenv(b"COLUMNS").and_then(|v| core::str::from_utf8(v.trim_ascii_start()).ok()?.parse::<u32>().ok())
                    .filter(|&n| n != 0).unwrap_or(80) as usize
            };
        }
    } else {
        if o.list.is_none() { o.list = rt::getenv(if o.mode == b'C' { b"LSCPU_CACHES_COLUMNS" } else { b"LSCPU_COLUMNS" }); }
        if o.filter == 0 { o.filter = if o.parse() { b'b' } else { b'a' }; }
    }
    let mut out = vec![];
    data::render(&mut o, args, &mut out);
    output(&out)
}

fn decimal(n: usize) -> Bytes { digits(n as u64, &mut [0; 20]).to_vec() }
fn number(s: &[u8]) -> Option<usize> { core::str::from_utf8(s.trim_ascii()).ok()?.parse().ok() }
fn float(s: &[u8]) -> f32 {
    if matches!(s, [b'0', b'x' | b'X', ..]) { return unsigned(s).map_or(0., |v| v.0 as f32); }
    let parse = |v: &[u8]| core::str::from_utf8(v).ok()?.parse::<f64>().ok();
    if let Some(n) = parse(s) { return n as f32; }
    let n = s.iter().take_while(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.')).count();
    parse(&s[..n]).unwrap_or(0.) as f32
}

// The kernel exposes frequencies in kHz. The report stores MHz with single precision.
fn fixed(value: f64, places: usize) -> Bytes {
    if value.is_nan() { return b"nan".to_vec(); }
    if value.is_infinite() { return if value < 0. { b"-inf".to_vec() } else { b"inf".to_vec() }; }
    let scale = 10usize.pow(places as u32);
    let scaled = value.abs() * scale as f64;
    let whole = scaled as usize;
    let rest = scaled - whole as f64;
    let n = whole.saturating_add((rest > 0.5 || rest == 0.5 && whole & 1 != 0) as usize);
    let mut out = decimal(n / scale);
    if value < 0. { out.insert(0, b'-'); }
    if places > 0 {
        let mut buf = [0; 20];
        let part = digits((n % scale) as u64, &mut buf);
        out.push(b'.');
        out.resize(out.len() + places - part.len(), b'0');
        out.extend(part);
    }
    out
}
