// Local open files. Nothing is printed until we know we can describe every selected file.
use alloc::collections::{BTreeMap, BTreeSet};
use bare::{cli, ids, locale, num::digits, path, prelude::*, rt, sys};
use crate::stat::fs;

mod options;
mod paths;
mod print;
mod scan;
use options::{Options, Format};
use paths::Paths;
use print::Report;

type Arg = &'static [u8];
type Device = [u32; 2];
type Key = (Device, u64);

fn number(s: &[u8]) -> Option<u32> {
    if !s.first()?.is_ascii_digit() { return None; }
    core::str::from_utf8(s).ok()?.parse().ok()
}
fn num(out: &mut Vec<u8>, n: u64) { out.extend_from_slice(digits(n, &mut [0; 20])); }
fn device(out: &mut Vec<u8>, [a, b]: Device) { num(out, a as u64); out.push(b','); num(out, b as u64); }

#[derive(Clone, Copy, PartialEq)]
enum Fd { Named(Arg), Number(u32) }

struct Process<'a> {
    pid: u32, ppid: u32, pgid: u32, uid: u32, command: &'a [u8],
    tid: u32, task: &'a [u8],
}

struct File<'a> {
    fd: Fd, kind: Arg, key: Key, raw: Option<Device>,
    size: Option<u64>, links: Option<u32>, offset: Option<u64>, flags: Option<u32>,
    access: u8, lock: u8, name: &'a [u8],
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
    let mut paths = Paths::new(&opts, &fmt)?;
    let mut out = Report::new(fmt, users);
    if paths.failed { let _ = sys::write_all(2, &paths.errors); return Some(1); }

    if paths.empty() && opts.no_targets() { return Some(0); }
    scan::run(&mut opts, &mut paths, &mut out)?;

    let missed = opts.missing(&paths)?;
    let _ = sys::write_all(2, &paths.errors);
    out.print();
    if missed && opts.verbose { opts.diagnostics(&paths); }
    Some((!opts.quiet && (!paths.errors.is_empty() || missed)) as i32)
}

fn directory(name: &[u8]) -> Result<Vec<u8>, i32> {
    let fd = unsafe { sys::open(sys::cstr(name).as_ptr(), sys::O_CLOEXEC | 0o600000, 0) }; // O_DIRECTORY | O_NOFOLLOW
    if fd < 0 { return Err(sys::errno()); }
    let data = sys::list(fd);
    unsafe { sys::close(fd); }
    data.map_err(|(_, e)| e)
}

fn metadata(name: &[u8], follow: bool) -> Result<fs::File, i32> {
    // AT_NO_AUTOMOUNT | AT_STATX_DONT_SYNC
    fs::statx(&sys::cstr(name), false, if follow { 0x4800 } else { 0x4900 }, 0x17ff)
}
