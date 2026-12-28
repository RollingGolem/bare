#![forbid(unsafe_code)]
// Read-only util-linux tables.
use alloc::collections::BTreeMap;
use bare::{cli::{self, Long, Options}, locale, num::digits, path, prelude::*, rt, sys};
use crate::{die, say, stat::fs};

mod filter;
mod findmnt;
mod locks;
mod mountinfo;
mod table;
use filter::Filter;
use table::{Col::{self, *}, Format::*, Output, Table};

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];

pub fn main(args: &[&'static [u8]]) -> i32 {
    if [b"LIBSMARTCOLS_DEBUG".as_slice(), b"LIBSMARTCOLS_DEBUG_PADDING", b"LIBMOUNT_DEBUG", b"LIBBLKID_DEBUG"]
        .iter().any(|v| rt::getenv(v).is_some()) { cli::original(args); }
    match cli::base(args[0]) {
        b"lslocks" => locks::run(args),
        b"findmnt" => findmnt::run(args),
        _ => 127,
    }
}

const fn opt(name: &'static str, code: u8, arg: u8) -> Long { Long(name, code as u32, arg) }
const ALL: u8 = 128;

fn usage() -> ! {
    let _ = sys::write_all(2, &[b"Try '", cli::base(cli::name()), b" --help' for more information.\n"].concat());
    cli::exit(1)
}

fn version() -> i32 {
    write(&[cli::base(cli::name()), b" from util-linux 2.42.4\n"].concat());
    0
}

fn write(s: &[u8]) {
    if let Err(e) = sys::write_all(1, s) {
        if !matches!(e, 9 | 32) { cli::write_error(if s.len() > 4096 { 0 } else { e }); }
    }
}

fn comma_list(mut s: Arg, max: usize, mut item: impl FnMut(Arg, Arg)) {
    for _ in 0..max {
        let n = rt::memchr(s, b',').filter(|&i| i + 1 < s.len()).unwrap_or(s.len());
        if n == 0 { cli::exit(1); }
        item(&s[..n], s);
        if s.len() == n { return; }
        s = &s[n+1..];
    }
    cli::exit(1)
}

fn exclusive(c: u8, groups: &[Arg], seen: &mut [u8], names: &[Long]) {
    for (&group, prev) in groups.iter().zip(seen) {
        if !group.contains(&c) { continue; }
        if *prev != 0 && *prev != c {
            let name = |k| names.iter().find(|o| o.1 == k as u32)
                .map_or_else(|| vec![b'-', k], |o| [b"--", o.0.as_bytes()].concat());
            die(1, &[b"options ", &name(*prev), b" and ", &name(c), b" cannot be combined"]);
        }
        *prev = c;
    }
}

fn number(s: &[u8], what: &[u8], min: i128, max: i128) -> i128 {
    let t = s.trim_ascii_start();
    let mut rest = match t { [b'-' | b'+', v @ ..] => v, _ => t };
    let mut n = 0i128;
    while let [d @ b'0'..=b'9', tail @ ..] = rest {
        n = n.saturating_mul(10).saturating_add((d - b'0') as i128);
        rest = tail;
    }
    if t.starts_with(b"-") { n = -n; }
    let valid = rest.is_empty() && t.last().is_some_and(u8::is_ascii_digit);
    if valid && (min..=max).contains(&n) { return n; }
    let range = valid || if min < 0 { i64::try_from(n).is_err() } else { u64::try_from(n).is_err() };
    die(1, &[what, b": '", s, if range { b"': Numerical result out of range" } else { b"'" }])
}

fn ascii<T: core::str::FromStr>(s: &[u8]) -> Option<T> { core::str::from_utf8(s).ok()?.parse().ok() }
fn num(out: &mut Vec<u8>, n: u64) { out.extend_from_slice(digits(n, &mut [0; 20])); }
fn signed(out: &mut Vec<u8>, n: i64) { if n < 0 { out.push(b'-'); } num(out, n.unsigned_abs()); }
fn spaces(out: &mut Vec<u8>, n: usize) { out.resize(out.len() + n, b' '); }

fn device(out: &mut Vec<u8>, [major, minor]: [u32; 2], pad: bool) {
    let mut buf = [0; 20];
    let a = digits(major as u64, &mut buf);
    if pad { spaces(out, 3usize.saturating_sub(a.len())); }
    out.extend_from_slice(a);
    out.push(b':');
    let b = digits(minor as u64, &mut buf);
    out.extend_from_slice(b);
    if pad { spaces(out, 3usize.saturating_sub(b.len())); }
}

fn size(out: &mut Vec<u8>, n: u64, bytes: bool) {
    if bytes || n == 0 { num(out, n); return; }
    let power = n.ilog2() / 10;
    let unit = 1u64 << (10 * power);
    let tenth = ((n % unit) * 10 + unit / 2) / unit;
    num(out, n / unit + (tenth == 10) as u64);
    if (1..10).contains(&tenth) { out.extend([b'.', b'0' + tenth as u8]); }
    out.push(b"BKMGTPE"[power as usize]);
}
