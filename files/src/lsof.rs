#![deny(unsafe_code)]
// Local open files. Nothing is printed until we know we can describe every selected file.
use alloc::collections::{BTreeMap, BTreeSet};
use bare::{cli, ids, locale, num::digits, path, prelude::*, rt, sys};
use crate::stat::fs;

mod mounts;
mod options;
mod paths;
mod print;
mod scan;
mod sockets;
use options::{Options, Format};
use paths::Paths;
use print::Report;

type Arg = &'static [u8];
type Device = [u32; 2];
type Key = (Device, u64);

fn words(s: &[u8]) -> impl Iterator<Item = &[u8]> { s.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()) }
fn decimal(s: &[u8]) -> Option<u64> { core::str::from_utf8(s).ok()?.parse().ok() }
fn number(s: &[u8]) -> Option<u32> {
    if !s.first()?.is_ascii_digit() { return None; }
    core::str::from_utf8(s).ok()?.parse().ok()
}
fn num(out: &mut Vec<u8>, n: u64) { out.extend_from_slice(digits(n, &mut [0; 20])); }
fn device(out: &mut Vec<u8>, [a, b]: Device) { num(out, a as u64); out.push(b','); num(out, b as u64); }

fn merge_ranges(ranges: &mut Vec<(u32, u32)>) {
    ranges.sort_unstable();
    ranges.dedup_by(|r, prev| {
        if r.0 > prev.1 { return false; }
        prev.1 = prev.1.max(r.1);
        true
    });
}

fn in_ranges(ranges: &[(u32, u32)], n: u32) -> bool {
    ranges.get(ranges.partition_point(|&(_, b)| b < n)).is_some_and(|&(a, _)| a <= n)
}

#[derive(Clone, Copy, PartialEq)]
enum Fd { Named(Arg), Number(u32) }

struct Process<'a> {
    pid: u32, ppid: u32, pgid: u32, uid: u32, command: &'a [u8],
    tid: u32, task: &'a [u8],
}

struct File<'a> {
    fd: Fd, kind: Arg, key: Key, raw: Option<Device>,
    size: Option<u64>, links: Option<u32>, offset: Option<u64>, flags: Option<u32>,
    access: u8, lock: u8, name: &'a [u8], socket: Option<&'a sockets::Socket>,
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}

fn local_accounts() -> bool {
    ids::local(false) || sys::do_stat(b"/etc/nsswitch.conf", false).is_none() && sys::errno() == sys::ENOENT
}

fn run(args: &[Arg]) -> Option<i32> {
    let mut users = ids::Names::default();
    let (mut opts, fmt) = Options::parse(args, &mut users)?;
    if sys::statfs(b"/proc").ok()?.kind != 0x9fa0 { return None; }
    let data;
    let mounts = if fmt.silent && opts.proc_only(&fmt) { vec![] } else {
        data = sys::read_file(b"/proc/self/mountinfo").ok()?;
        // A skipped or truncated row could hide a remote mount.
        data.strip_suffix(b"\n")?.split(|&c| c == b'\n').map(|line| fs::mounts(line).next()).collect::<Option<Vec<_>>>()?
    };
    mounts::run(&mounts, |worker| {
        let mut paths = Paths::new(&opts, &fmt, &mounts)?;
        let mut out = Report::new(fmt, users);
        let missed = if paths.failed || paths.empty() && opts.no_targets() { false } else {
            scan::run(&mut opts, &mut paths, &mut out, worker)?;
            opts.missing(&paths)?
        };
        Some(move || finish(opts, paths, out, missed))
    })
}

fn finish(opts: Options, paths: Paths, out: Report, missed: bool) -> i32 {
    let _ = sys::write_all(2, &paths.warnings);
    let _ = sys::write_all(2, &paths.errors);
    if paths.failed { return 1; }
    out.print();
    if missed && opts.verbose { opts.diagnostics(&paths); }
    (!opts.quiet && (!paths.errors.is_empty() || missed)) as i32
}

fn directory(name: &[u8]) -> Result<Vec<u8>, i32> { bare::fs::entries(name, false) }

fn metadata(name: &[u8], follow: bool) -> Result<fs::File, i32> {
    // AT_NO_AUTOMOUNT | AT_STATX_DONT_SYNC
    fs::statx(&sys::cstr(name), false, if follow { 0x4800 } else { 0x4900 }, 0x17ff)
}
