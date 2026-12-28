// GNU bc batch calculations. Commit stdin and output only after the whole program succeeds.
#![no_std]
#[macro_use]
extern crate alloc;

mod number;
mod math;
use alloc::collections::BTreeMap;
use bare::{cli, fs, prelude::*, rt, sys};
use number::{Num, LIMIT};

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}

fn run(args: &[&[u8]]) -> Option<i32> {
    if rt::getenv(b"BC_ENV_ARGS").is_some() || rt::getenv(b"POSIXLY_CORRECT").is_some() { return None; }
    let mut math = false;
    for (i, &a) in args.iter().enumerate().skip(1) {
        match a {
            b"--" if i + 1 == args.len() => break,
            b"--quiet" => (),
            b"--mathlib" => math = true,
            [b'-', flags @ ..] if !flags.is_empty() && flags.iter().all(|c| matches!(c, b'l' | b'q')) => math |= flags.contains(&b'l'),
            _ => return None,
        }
    }
    let width = match rt::getenv(b"BC_LINE_LENGTH") {
        None => 68,
        Some(s) => match core::str::from_utf8(s).ok()?.parse::<i32>().ok()? {
            0 => usize::MAX, n if n < 3 => 68, n => n as usize - 2,
        },
    };
    let stat = sys::do_fstat(0)?;
    let pipe = fs::kind(&stat) == sys::S_IFIFO;
    let src = if pipe {
        // A named FIFO can acquire another writer after POLLHUP.
        let mut info = sys::Fs::default();
        if unsafe { rt::call(138, 0, &mut info as *mut _ as usize, 0, 0, 0, 0) } != 0 || info.kind != 0x50495045 { return None; }
        fs::peek_closed_stdin()?
    } else {
        if fs::kind(&stat) != sys::S_IFREG || fs::id(&stat) == fs::id(&sys::do_fstat(1)?) { return None; }
        let start = usize::try_from(unsafe { sys::lseek(0, 0, 1) }).ok()?;
        let n = usize::try_from(stat.size).ok()?.checked_sub(start)?;
        if n > 1 << 20 { return None; }
        let mut data = vec![0; n + 1];
        if unsafe { rt::call(17, 0, data.as_mut_ptr() as usize, n + 1, start, 0, 0) } != n as isize { return None; }
        data.pop();
        data
    };
    if src.contains(&0) { return None; }
    let out = Calc {
        rest: &src, token: b"", math, scale: if math { 20 } else { 0 }, ibase: 10, obase: 10,
        vars: BTreeMap::new(), last: Num::default(), active: true, left: 1 << 26,
        out: vec![], column: 0, width,
    }.eval()?;
    if pipe {
        if fs::consume_stdin(&src).is_err() { return Some(1); }
    } else {
        let now = sys::do_fstat(0)?;
        if (stat.size, stat.ctime, stat.ctimensec) != (now.size, now.ctime, now.ctimensec) { return None; }
        if unsafe { sys::lseek(0, 0, 1) } != stat.size - src.len() as i64 { return None; }
        if unsafe { sys::lseek(0, stat.size, 0) } != stat.size { return Some(1); }
    }
    let _ = sys::write_all(1, &out);
    Some(0)
}

struct Calc<'a> {
    rest: &'a [u8], token: &'a [u8],
    math: bool, scale: usize, ibase: usize, obase: usize,
    vars: BTreeMap<&'a [u8], Num>, last: Num, active: bool, left: usize,
    out: Vec<u8>, column: usize, width: usize,
}

fn variable(s: &[u8]) -> bool {
    s == b"." || s.first().is_some_and(u8::is_ascii_lowercase) && !matches!(s,
        b"auto" | b"break" | b"continue" | b"define" | b"else" | b"for" | b"halt" | b"history" | b"if" |
        b"length" | b"limits" | b"print" | b"quit" | b"read" | b"return" | b"sqrt" | b"void" | b"warranty" | b"while")
}

impl<'a> Calc<'a> {
    fn next(&mut self) -> Option<&'a [u8]> {
        let mut s = self.rest;
        loop {
            s = match s {
                [b' ' | b'\t', r @ ..] | [b'\\', b'\n', r @ ..] => r,
                [b'#', ..] => &s[sys::find_byte(s, b'\n').unwrap_or(s.len())..],
                [b'/', b'*', r @ ..] => &r[sys::find(r, b"*/")? + 2..],
                _ => break,
            };
        }
        let n = match s {
            [] => 0,
            [b'"', r @ ..] => sys::find_byte(r, b'"')? + 2,
            [b'a'..=b'z', ..] => s.iter().take_while(|&&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_').count(),
            [b'0'..=b'9' | b'A'..=b'Z' | b'.', ..] => {
                let n = s.iter().take_while(|&&c| c.is_ascii_digit() || c.is_ascii_uppercase() || c == b'.').count();
                if s[n..].starts_with(b"\\\n") { return None; }
                n
            }
            [b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'<' | b'>' | b'!' | b'=', b'=', ..] => 2,
            [a, b, ..] if a == b && b"+-&|".contains(a) => 2,
            _ => 1,
        };
        self.rest = &s[n..];
        Some(core::mem::replace(&mut self.token, &s[..n]))
    }
    fn accept(&mut self, s: &[u8]) -> Option<bool> {
        if self.token != s { return Some(false); }
        self.next()?;
        Some(true)
    }
    fn get(&self, name: &[u8]) -> Num {
        match name {
            b"scale" => Num::int(self.scale), b"ibase" => Num::int(self.ibase), b"obase" => Num::int(self.obase),
            b"last" | b"." => self.last.clone(),
            _ => self.vars.get(name).cloned().unwrap_or_default(),
        }
    }
    fn set(&mut self, name: &'a [u8], x: &Num) -> Option<()> {
        if !self.active { return Some(()); }
        match name {
            b"scale" | b"ibase" | b"obase" => {
                if x.neg { return None; }
                let n = x.small()?;
                match name {
                    b"scale" if n <= LIMIT => self.scale = n,
                    b"ibase" if (2..=36).contains(&n) => self.ibase = n,
                    b"obase" if (2..=i32::MAX as usize).contains(&n) => self.obase = n,
                    _ => return None,
                }
            }
            b"last" | b"." => self.last = x.clone(),
            _ => {
                self.vars.insert(name, x.clone());
                if self.vars.len() > 1024 { return None; }
            }
        }
        Some(())
    }
    fn call(&mut self, name: &[u8], depth: usize) -> Option<Num> {
        if !matches!(name, b"sqrt" | b"length" | b"scale")
            && !(self.math && matches!(name, b"a" | b"e" | b"l" | b"s" | b"c" | b"j")) { return None; }
        let mut x = self.expr(1, depth)?.0;
        let mut order = Num::default();
        if name == b"j" {
            if !self.accept(b",")? { return None; }
            order = x;
            x = self.expr(1, depth)?.0;
        }
        if !self.accept(b")")? { return None; }
        if !self.active { return Some(Num::default()); }
        match name {
            b"sqrt" => x.sqrt(self.scale, &mut self.left),
            b"length" => Some(Num::int(x.len())),
            b"scale" => Some(Num::int(x.scale)),
            _ => math::eval(name[0], x, order, self.scale, &mut self.left),
        }
    }
    fn change(&mut self, name: &'a [u8], op: &[u8], post: bool) -> Option<Num> {
        if !variable(name) { return None; }
        let old = self.get(name);
        let new = old.clone().op(&op[..1], Num::int(1), self.scale, &mut self.left)?;
        self.set(name, &new)?;
        Some(if post { old } else { new })
    }
    // The second result suppresses automatic printing of an unparenthesized assignment.
    fn expr(&mut self, min: u8, depth: usize) -> Option<(Num, bool)> {
        if depth > 128 { return None; }
        let depth = depth + 1;
        let t = self.next()?;
        let mut assign = false;
        let mut x = match t {
            b"(" => {
                let n = self.expr(1, depth)?.0;
                if !self.accept(b")")? { return None; }
                n
            }
            b"-" | b"!" => {
                let (n, a) = self.expr(if t == b"-" { 9 } else { 3 }, depth)?;
                assign = a;
                if t == b"-" { n.minus() } else { Num::int(n.zero() as usize) }
            }
            b"++" | b"--" => { let name = self.next()?; self.change(name, t, false)? }
            [b'0'..=b'9' | b'A'..=b'Z' | b'.', ..] if t != b"." => Num::read(t, self.ibase, &mut self.left)?,
            [b'a'..=b'z', ..] if self.accept(b"(")? => self.call(t, depth)?,
            _ if variable(t) => match self.token {
                b"++" | b"--" => { let op = self.next()?; self.change(t, op, true)? }
                b"=" | b"+=" | b"-=" | b"*=" | b"/=" | b"%=" | b"^=" => {
                    let op = self.next()?;
                    let old = (op != b"=").then(|| self.get(t));
                    let mut n = self.expr(5, depth)?.0;
                    if let Some(v) = old.filter(|_| self.active) { n = v.op(&op[..1], n, self.scale, &mut self.left)?; }
                    self.set(t, &n)?;
                    assign = true;
                    n
                }
                _ => self.get(t),
            },
            _ => return None,
        };
        loop {
            let prec = match self.token {
                b"||" => 1, b"&&" => 2, b"==" | b"!=" | b"<" | b"<=" | b">" | b">=" => 4,
                b"+" | b"-" => 6, b"*" | b"/" | b"%" => 7, b"^" => 8, _ => break,
            };
            if prec < min { break; }
            let op = self.next()?;
            let active = self.active;
            self.active &= !(op == b"&&" && x.zero() || op == b"||" && !x.zero());
            let (y, rhs_assign) = self.expr(prec + (op != b"^") as u8, depth)?;
            if self.active { x = x.op(op, y, self.scale, &mut self.left)?; }
            else if op == b"||" { x = Num::int(1); }
            self.active = active;
            assign &= rhs_assign && matches!(op, b"&&" | b"||");
        }
        Some((x, assign))
    }
    fn put(&mut self, c: u8) {
        if c == b'\n' { self.column = 0; }
        else {
            if self.column == self.width { self.out.extend(b"\\\n"); self.column = 0; }
            self.column += 1;
        }
        self.out.push(c);
    }
    fn item(&mut self, print: bool) -> Option<()> {
        if self.token.starts_with(b"\"") {
            let t = self.next()?;
            let mut bytes = t[1..t.len() - 1].iter().copied();
            while let Some(c) = bytes.next() {
                if !print || c != b'\\' { self.put(c); continue; }
                match bytes.next() {
                    Some(b'a') => self.put(7), Some(b'b') => self.put(8), Some(b'f') => self.put(12),
                    Some(b'n') => self.put(b'\n'), Some(b'q') => self.put(b'"'), Some(b'r') => self.put(b'\r'),
                    Some(b't') => self.put(b'\t'), Some(b'\\') => self.put(b'\\'), _ => (),
                }
            }
        } else {
            let (x, assign) = self.expr(1, 0)?;
            if print || !assign {
                for c in x.format(self.obase, &mut self.left)? { self.put(c); }
                if !print { self.put(b'\n'); }
                self.last = x;
            }
        }
        (self.out.len() <= 4 << 20).then_some(())
    }
    fn eval(mut self) -> Option<Vec<u8>> {
        self.next()?;
        while !self.token.is_empty() {
            if !matches!(self.token, b";" | b"\n") {
                let print = self.accept(b"print")?;
                self.item(print)?;
                while print && self.accept(b",")? { self.item(true)?; }
            }
            match self.next()? {
                b"\n" => (),
                b";" if !self.token.is_empty() => (),
                _ => return None,
            }
        }
        Some(self.out)
    }
}
