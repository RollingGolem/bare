use super::{File, Report};
use crate::{named, prefix, say};
use bare::{prelude::*, rt, sys};

const ALL: u32 = 0o7777;
enum Source { Bits, Conditional, Copy(u8), Exact }
struct Step { who: u32, op: u8, bits: u32, source: Source }
pub(super) struct Mode { steps: Vec<Step>, mask: u32, warn: bool }

fn octal(s: &[u8]) -> Option<u32> {
    let mut n = 0;
    for &c in s {
        if !(b'0'..=b'7').contains(&c) { return None; }
        n = n * 8 + (c - b'0') as u32;
        if n > ALL { return None; }
    }
    Some(n)
}

impl Mode {
    pub fn number(bits: u32, exact: bool) -> Self {
        let source = if exact { Source::Exact } else { Source::Bits };
        Self { steps: vec![Step { who: ALL, op: b'=', bits: bits & ALL, source }], mask: 0, warn: false }
    }
    pub fn parse(s: &[u8], warn: bool) -> Option<Self> {
        if s.first()?.is_ascii_digit() { return Some(Self::number(octal(s)?, s.len() >= 5)); }
        let mut steps = vec![];
        for clause in s.split(|c| *c == b',') {
            let mut tail = clause;
            let mut who = 0;
            while let [c, rest @ ..] = tail {
                who |= match c { b'u' => 0o4700, b'g' => 0o2070, b'o' => 0o1007, b'a' => ALL, _ => break };
                tail = rest;
            }
            if tail.is_empty() { return None; }
            while let [op @ (b'+' | b'-' | b'='), rest @ ..] = tail {
                let mut bits = 0;
                let mut source = Source::Bits;
                tail = rest;
                match rest {
                    [b'0'..=b'7', ..] if who == 0 => {
                        bits = octal(rest)?;
                        source = Source::Exact;
                        who = ALL;
                        tail = &[];
                    }
                    [c @ (b'u' | b'g' | b'o'), next @ ..] => {
                        source = Source::Copy(match c { b'u' => 6, b'g' => 3, _ => 0 });
                        tail = next;
                    }
                    _ => while let [c, next @ ..] = tail {
                        bits |= match c {
                            b'r' => 0o444, b'w' => 0o222, b'x' => 0o111, b's' => 0o6000, b't' => 0o1000,
                            b'X' => { source = Source::Conditional; 0 }
                            _ => break,
                        };
                        tail = next;
                    },
                }
                steps.push(Step { who, op: *op, bits, source });
            }
            if !tail.is_empty() { return None; }
        }
        let mut mask = 0;
        if steps.iter().any(|s| s.who == 0) {
            unsafe { mask = sys::umask(0); sys::umask(mask); }
        }
        Some(Self { steps, mask, warn: warn && mask != 0 })
    }
    fn apply(&self, mode: u32, mask: u32) -> u32 {
        let dir = mode & sys::S_IFMT == sys::S_IFDIR;
        let mut m = mode & ALL;
        for s in &self.steps {
            let bits = match s.source {
                Source::Copy(k) => (m >> k & 7) * 0o111,
                Source::Conditional if dir || m & 0o111 != 0 => s.bits | 0o111,
                _ => s.bits,
            } & if s.who == 0 { !mask } else { s.who };
            match s.op {
                b'+' => m |= bits,
                b'-' => m &= !bits,
                _ => {
                    // On directories only =OCTAL, five digits or a reference clears unmentioned set-ID bits.
                    let keep = if dir && !matches!(s.source, Source::Exact) { 0o6000 } else { 0 };
                    m = m & (keep | if s.who == 0 { 0 } else { !s.who }) | bits;
                }
            }
        }
        m
    }
    pub fn change(&self, file: File, original: File, mode: u32, report: &mut Report) {
        let old = mode & ALL;
        let mut new = self.apply(mode, self.mask);
        let r = unsafe { rt::call(if file.flags == 0 { 268 } else { 452 }, file.fd as usize, file.name.as_ptr() as usize, new as usize, file.flags, 0, 0) }; // fchmodat, fchmodat2
        if r == -95 { return report.skip_link(file.path); }
        if r < 0 { report.error(b"changing permissions of ", file.path, -r as i32); }
        if report.verbose != 0 {
            let mut verified = true;
            if r == 0 && new & 0o7000 != 0 {
                match sys::stat_at(original.fd, original.name, true) {
                    Ok(st) => new = st.mode & ALL,
                    Err(e) => { report.diagnose(b"getting new attributes of ", file.path, e); verified = false; }
                }
            }
            if report.all() || r == 0 && verified && new != old {
                let name = named(file.path);
                if r == 0 && (!verified || new == old) { report.line(&[b"mode of ", &name, b" retained as ", &show(new)]); }
                else {
                    let (start, verb): (&[u8], &[u8]) = if r < 0 { (b"failed to change mode of ", b" from ") } else { (b"mode of ", b" changed from ") };
                    report.line(&[start, &name, verb, &show(old), b" to ", &show(new)]);
                }
            }
        }
        if r == 0 && self.warn {
            let expected = self.apply(mode, 0);
            if new & !expected != 0 {
                report.bad = true;
                say(&[&prefix(file.path), b": new permissions are ", &show(new)[6..15], b", not ", &show(expected)[6..15]]);
            }
        }
    }
}

fn show(bits: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(16);
    for shift in [9, 6, 3, 0] { v.push(b'0' + ((bits >> shift) & 7) as u8); }
    v.push(b' ');
    sys::perms(bits, true, &mut v);
    v[5] = b'(';
    v.push(b')');
    v
}
