//! Read-only perf.data queries. No symbol search, trace scripts or event sources.
#![no_std]
#![forbid(unsafe_code)]
#[macro_use] extern crate alloc;
use bare::{cli, fs, prelude::*, rt, sys};
use core::{fmt::Write, str::from_utf8};

mod attr;
mod header;
mod records;
mod report;
mod script;
mod trace;

use attr::Event;
use header::File;
use records::Record;
type Arg = &'static str;

fn text(s: &[u8]) -> Option<&str> {
    if s.iter().any(u8::is_ascii_control) { return None; }
    from_utf8(s).ok()
}

#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);
impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (v, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(v)
    }
    fn short(&mut self) -> Option<u16> { Some(u16::from_le_bytes(*self.take(2)?.first_chunk()?)) }
    fn word(&mut self) -> Option<u32> { Some(u32::from_le_bytes(*self.take(4)?.first_chunk()?)) }
    fn long(&mut self) -> Option<u64> { Some(u64::from_le_bytes(*self.take(8)?.first_chunk()?)) }
    fn end(self) -> Option<()> { self.0.is_empty().then_some(()) }
    fn cstr(&mut self) -> Option<&'a str> {
        let n = sys::find_byte(self.0, 0)?;
        text(&self.take(n + 1)?[..n])
    }
    fn string(&mut self) -> Option<&'a str> {
        let n = self.word()? as usize;
        if n > 1 << 16 { return None; }
        Bytes(self.take(n)?).cstr()
    }
}

#[derive(Default, PartialEq)]
enum Command { #[default] Evlist, Report, Script }

#[derive(Default)]
struct Options {
    cmd: Command, path: Option<Arg>, header: bool, only: bool, info: bool,
    verbose: bool, freq: bool, group: bool, trace_fields: bool,
    stats: bool, tasks: bool, quiet: bool, nr: bool, period: bool, sort: Option<Arg>, no_children: bool,
    fields: Option<Arg>, sep: Option<Arg>, no_graph: bool, ns: bool, relative: bool, delta: bool,
    show_tasks: bool, show_mmap: bool, limit: u32, pid: Vec<u32>, tid: Vec<u32>, cpu: Vec<u32>,
    comms: Vec<Arg>, window: Option<(u64, u64)>, relative_pct: bool,
}

fn decimal(s: &str) -> Option<u64> {
    if s.is_empty() || !s.as_bytes().iter().all(u8::is_ascii_digit) { return None; }
    s.parse().ok()
}

fn fixed(s: &str, scale: u32) -> Option<u64> {
    let (a, b) = s.split_once('.').unwrap_or((s, ""));
    let shift = scale.checked_sub(b.len() as u32)?;
    decimal(a)?.checked_mul(10u64.pow(scale))?.checked_add(if b.is_empty() { 0 } else { decimal(b)? * 10u64.pow(shift) })
}

fn unique<T: Ord>(values: &mut [T]) -> Option<()> {
    values.sort_unstable();
    values.windows(2).all(|p| p[0] != p[1]).then_some(())
}

fn numbers(value: &str, dest: &mut Vec<u32>, cpu: bool) -> Option<()> {
    if !dest.is_empty() { return None; }
    for part in value.split(',') {
        let (a, b) = part.split_once('-').filter(|_| cpu).unwrap_or((part, part));
        let (a, b) = (decimal(a)?, decimal(b)?);
        if b > if cpu { 4095 } else { i32::MAX as u64 } || b < a || b - a + dest.len() as u64 >= 4096 { return None; }
        dest.extend(a as u32..=b as u32);
    }
    unique(dest)
}

impl Options {
    fn parse(args: &[&'static [u8]]) -> Option<Self> {
        use Command::*;
        let cmd = match *args.get(1)? { b"evlist" => Evlist, b"report" => Report, b"script" => Script, _ => return None };
        if args.len() > 64 || args.iter().any(|s| s.len() > 4096) { return None; }
        let mut o = Self { cmd, ..Self::default() };
        let mut words = args[2..].iter().map(|s| from_utf8(s).ok());
        while let Some(s) = words.next() {
            let s = s?;
            let (key, mut inline) = if s.starts_with("--") {
                s.split_once('=').map_or((s, None), |(k, v)| (k, Some(v)))
            } else if s.len() > 2 && s.starts_with('-') && b"iFscCgt".contains(&s.as_bytes()[1]) {
                (&s[..2], Some(&s[2..]))
            } else { (s, None) };
            let mut value = || inline.take().or_else(|| words.next().flatten());
            match key {
                "-i" | "--input" if o.path.is_none() => o.path = Some(value()?),
                "-v" | "--verbose" if o.cmd == Evlist && !o.verbose => o.verbose = true,
                "-F" | "--freq" if o.cmd == Evlist => o.freq = true,
                "-g" | "--group" if o.cmd == Evlist => o.group = true,
                "--trace-fields" if o.cmd == Evlist => o.trace_fields = true,
                _ if o.cmd == Evlist => return None,
                "--header" => o.header = true,
                "--header-only" => { o.header = true; o.only = true; }
                "-I" | "--show-info" => o.info = true,
                "--no-inline" => (),
                "-F" | "--fields" if o.fields.is_none() => o.fields = Some(value()?),
                "--pid" => numbers(value()?, &mut o.pid, false)?,
                "--tid" => numbers(value()?, &mut o.tid, false)?,
                "-C" | "--cpu" => numbers(value()?, &mut o.cpu, true)?,
                "-c" | "--comms" if o.comms.is_empty() => {
                    for name in value()?.split(',') {
                        if name.is_empty() || name.contains('/') { return None; }
                        o.comms.push(name);
                    }
                    unique(&mut o.comms)?;
                }
                "--time" if o.window.is_none() => {
                    let (a,b) = value()?.split_once(',')?;
                    let start = if a.is_empty() { 0 } else { fixed(a, 9)? };
                    let stop = if b.is_empty() { u64::MAX } else { fixed(b, 9)? };
                    if stop <= start || a.is_empty() && b.is_empty() { return None; }
                    o.window = Some((start, stop));
                }
                "-G" | "--hide-call-graph" if o.cmd == Script => o.no_graph = true,
                "--ns" if o.cmd == Script => o.ns = true,
                "--reltime" if o.cmd == Script => o.relative = true,
                "--deltatime" if o.cmd == Script => o.delta = true,
                "--show-task-events" if o.cmd == Script => o.show_tasks = true,
                "--show-mmap-events" if o.cmd == Script => o.show_mmap = true,
                _ if o.cmd == Script => return None,
                "--stdio" | "--stdio-color" if key == "--stdio" || value()? == "never" => (),
                "--stats" => o.stats = true,
                "--tasks" => o.tasks = true,
                "-q" | "--quiet" => o.quiet = true,
                "-n" | "--show-nr-samples" => o.nr = true,
                "-qn" | "-nq" => { o.nr = true; o.quiet = true; }
                "--show-total-period" => o.period = true,
                "-s" | "--sort" if o.sort.is_none() => o.sort = Some(value()?),
                "-t" | "--field-separator" if o.sep.is_none() => {
                    let sep = value()?;
                    if !matches!(sep, "," | "|" | ":" | ";" | "/" | "\t") { return None; }
                    o.sep = Some(sep);
                }
                "--no-children" => o.no_children = true,
                "--no-call-graph" => o.no_graph = true,
                "-g" | "--call-graph" if value()? == "none" => o.no_graph = true,
                "--percent-limit" => o.limit = fixed(value()?, 4)?.try_into().ok()?,
                "--percentage" => o.relative_pct = match value()? { "relative" => true, "absolute" => false, _ => return None },
                _ => return None,
            }
            if inline.is_some() { return None; }
        }
        if o.group && (o.verbose || o.freq || o.trace_fields) || o.relative && o.delta || o.tasks && o.stats
            || o.quiet && o.only || o.cmd == Report && !(o.only || o.quiet || o.stats || o.tasks)
            || (o.stats || o.tasks || o.only) && (o.sort.is_some() || o.fields.is_some() || o.sep.is_some() || o.filtered())
            || (o.show_tasks || o.show_mmap) && (o.filtered() || o.relative || o.delta)
            || o.path.is_some_and(|p| p.is_empty() || p.starts_with('-')) { return None; }
        Some(o)
    }

    fn filtered(&self) -> bool {
        !self.comms.is_empty() || !self.pid.is_empty() || !self.tid.is_empty() || !self.cpu.is_empty() || self.window.is_some()
    }
    fn matches(&self, r: &Record) -> bool {
        let has = |list: &[u32], n| list.is_empty() || list.binary_search(&n).is_ok();
        has(&self.pid, r.pid) && has(&self.tid, r.tid)
    }
    fn matches_comm(&self, name: &str) -> bool {
        self.comms.is_empty() || self.comms.binary_search(&name).is_ok()
    }
    fn in_range(&self, r: &Record) -> bool {
        (r.time == 0 || self.window.is_none_or(|(a,b)| r.time >= a && r.time <= b))
            && (self.cpu.is_empty() || self.cpu.binary_search(&r.cpu).is_ok())
    }
}

fn custom_config() -> bool {
    if let Some(path) = rt::getenv(b"PERF_CONFIG") { return path != b"/dev/null"; }
    let present = |p: &[u8]| sys::do_stat(p,false).is_some() || sys::errno() != sys::ENOENT;
    rt::getenv(b"PERF_CONFIG_NOSYSTEM") != Some(b"1") && present(b"/etc/perfconfig")
        || rt::getenv(b"PERF_CONFIG_NOGLOBAL") != Some(b"1")
            && rt::getenv(b"HOME").is_some_and(|h| present(&[h,b"/.perfconfig"].concat()))
}

fn run(args: &[&'static [u8]]) -> Option<i32> {
    let mut o = Options::parse(args)?;
    if fs::privileged() || sys::isatty(1) != 0 || custom_config() || rt::getenv(b"PERF_DEBUG").is_some() { return None; }
    let stdin = sys::do_fstat(0)?;
    if o.path.is_none() && fs::kind(&stdin) == sys::S_IFIFO { return None; }
    let path = o.path.unwrap_or("perf.data");
    if ["/proc/", "/sys/", "/dev/"].iter().any(|p| path.starts_with(p)) { return None; }
    let fd = fs::regular(fs::CWD, path.as_bytes(), false).ok()?;
    let st = fd.stat().ok()?;
    if fd.0 < 3 || st.uid != sys::getuid() || fs::kind(&st) != sys::S_IFREG
        || [stdin,sys::do_fstat(1)?,sys::do_fstat(2)?].iter().any(|s| fs::id(s) == fs::id(&st)) { return None; }
    let mut out = String::new();
    let f = File::read(fd.0, st, &o, &mut out)?;
    let sample = f.events[0].sample;
    if o.cpu.last().is_some_and(|&c| c >= f.cpus.unwrap_or(4096) || sample & records::CPU == 0)
        || o.window.is_some() && sample & records::TIME == 0
        || (!o.pid.is_empty() || !o.tid.is_empty()) && sample & records::TID == 0 { return None; }
    if let Some((start,stop)) = o.window.filter(|_| o.relative) {
        let base = f.first?;
        o.window = Some((base.checked_add(start)?,base.checked_add(stop)?));
    }
    let mut err = String::new();
    if !o.quiet && f.cpus.is_none() {
        err.push_str("WARNING: perf.data is missing HEADER_NRCPUS, using MAX_NR_CPUS (4096) as CPU bound\n");
    }
    let script = if o.only { None } else { match o.cmd {
        Command::Evlist => { f.evlist(&o, &mut out)?; None }
        Command::Report => { report::run(&f, &o, &mut out)?; None }
        Command::Script => Some(script::prepare(&f, &o, &mut err)?),
    }};
    let end = fd.stat().ok()?;
    if (st.size,st.ctime,st.ctimensec) != (end.size,end.ctime,end.ctimensec) { return None; }
    let _ = sys::write_all(2, err.as_bytes());
    cli::write(out.as_bytes());
    // A changed input or I/O error after this point must never restart the command.
    if let Some(s) = script {
        if s.print(&f, &o).is_none() { cli::die(1, &[b"error reading perf data"]); }
    }
    Some(0)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}
