// Local, non-interactive reads. Finish the query and verify the snapshot before writing a byte.
use bare::{cli, fs, prelude::*, rt, sys, time};

mod args;
mod file;
mod output;
mod select;
use args::{Action, Query};
use file::{Entry, File};
use output::Printer;

const LIMIT: usize = 16 << 20;
const USEC: u64 = 1_000_000;

fn id(s: &[u8]) -> Option<u128> {
    if s.len() != 32 || !s.iter().all(u8::is_ascii_hexdigit) { return None; }
    u128::from_str_radix(core::str::from_utf8(s).ok()?, 16).ok()
}

fn number(s: &[u8]) -> Option<u64> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) { return None; }
    core::str::from_utf8(s).ok()?.parse().ok()
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}

fn run(args: &[&'static [u8]]) -> Option<i32> {
    let mut q = Query::parse(args)?;
    let mut j = file::Journal::open(&q)?;
    let mut status = 0;
    let out = match q.action {
        Action::Usage => output::usage(&j.files)?,
        Action::Boots => output::boots(&q, &j.boots()?)?,
        Action::Show => {
            if q.utc { time::set_tz(Some(b"UTC0".to_vec())); }
            let mut selection = select::Selection::new(&mut j, &q)?;
            let mut display = Printer::default();
            let mut tail = vec![];
            let limit = q.lines.unwrap_or(usize::MAX);
            while display.count + tail.len() < limit {
                let Some(h) = selection.next(&mut j)? else { break; };
                if q.tail() && !q.reverse {
                    if tail.len() == 65536 { return None; }
                    tail.push(h);
                } else {
                    display.show(&mut q, &mut j.files[h.file], &h.entry)?;
                    if display.out.len() > LIMIT { return None; }
                }
            }
            for h in tail.into_iter().rev() {
                display.show(&mut q, &mut j.files[h.file], &h.entry)?;
                if display.out.len() > LIMIT { return None; }
            }
            if display.count == 0 {
                if !q.quiet { display.out.extend(b"-- No entries --\n"); }
                status = q.grep.is_some() as i32;
            }
            display.out
        }
    };
    j.unchanged()?;
    if let Err(e) = sys::write_all(1, &out) {
        if q.action == Action::Boots {
            let _ = sys::write_all(2, &[b"Failed to print table: ".as_slice(), &sys::strerr(e), b"\n"].concat());
            return Some(1);
        }
    }
    Some(status)
}
