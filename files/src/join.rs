use crate::*;
use bare::{cli::{Long, Options, Out}, locale};
use core::cmp::Ordering::{self, Equal, Greater, Less};
use cut::{quoted, Sep};
use paste::Input;

const HELP: &[u8] = br"Usage: join [OPTION]... FILE1 FILE2
Print pairs of lines with equal join fields. Sort both files by that field.
One FILE can be - for standard input.

  -1 N, -2 N        use field N of file 1 or 2 (default 1)
  -j N              use field N of both files
  -a FILENUM        also print unmatched lines from file 1 or 2
  -v FILENUM        print only unmatched lines from file 1 or 2
  -e STRING         replace empty output fields with STRING
  -o FORMAT         comma-separated 0 (key), 1.N or 2.N, or auto for fixed widths
  -t CHAR           separate fields by CHAR instead of runs of blanks
                    Use '' for whole lines or '\0' for NUL.
  -i, --ignore-case ignore case in keys
      --header      join the first lines as headers
      --check-order reject unsorted input
      --nocheck-order  skip order checks
  -z, --zero-terminated  end lines with NUL
";
const LONG: &[Long] = &[Long("ignore-case", b'i' as u32, 0), Long("check-order", 258, 0), Long("nocheck-order", 259, 0),
    Long("zero-terminated", b'z' as u32, 0), Long("header", 260, 0), Long("help", 256, 0), Long("version", 257, 0)];

#[derive(Clone, Copy, PartialEq)]
enum Check { Always, Unpaired, Never }

struct Join {
    key: [usize; 2], unpaired: [bool; 2], paired: bool, check: Check, header: bool, ignore: bool,
    sep: Option<Sep>, delim: &'static [u8], fill: &'static [u8], end: u8,
    format: Vec<Option<(usize, usize)>>, auto: Option<[usize; 2]>, last_error: Option<i32>,
}

fn index(s: &[u8], file: bool, last_error: &mut Option<i32>) -> usize {
    let t = &s[s.iter().take_while(|&&c| matches!(c, 9..=13 | b' ')).count()..];
    let t = t.strip_prefix(b"+").unwrap_or(t);
    if t.iter().all(u8::is_ascii_digit) {
        let n = t.iter().fold(0usize, |n, x| n.saturating_mul(10).saturating_add((x - b'0') as usize));
        *last_error = Some(if n > isize::MAX as usize { 34 } else { 0 });
        if n > 0 && (!file || n <= 2) { return n.min(isize::MAX as usize) - 1; }
    }
    die(1, &[if file { b"invalid file number: " } else { b"invalid field number: " }, &quoted(s)])
}

impl Join {
    fn field(&mut self, i: usize, k: usize) {
        let old = self.key[i];
        if old != usize::MAX && old != k {
            die(1, &[b"incompatible join fields ", old.to_string().as_bytes(), b", ", k.to_string().as_bytes()]);
        }
        self.key[i] = k;
    }
    fn format(&mut self, mut s: &[u8]) {
        loop {
            let n = s.iter().position(|c| matches!(c, b' ' | b'\t' | b',')).unwrap_or(s.len());
            let t = &s[..n];
            self.format.push(match t {
                b"0" => None,
                [i @ (b'1' | b'2'), b'.', field @ ..] => Some(((i - b'1') as usize, index(field, false, &mut self.last_error))),
                [b'0'..=b'2', ..] => die(1, &[b"invalid field specifier: ", &quoted(t)]),
                _ => die(1, &[b"invalid file number in field spec: ", &quoted(t)]),
            });
            if n + 1 >= s.len() { break; }
            s = &s[n + 1..];
        }
    }

    fn compare(&self, a: &[u8], b: &[u8]) -> Ordering {
        if self.ignore { return a.iter().map(u8::to_ascii_uppercase).cmp(b.iter().map(u8::to_ascii_uppercase)); }
        let loc = locale::cur(1);
        if !loc.iso { return a.cmp(b); }
        if a == b { return Equal; }
        let mut x = a.split(|&c| c == 0);
        let mut y = b.split(|&c| c == 0);
        loop {
            match (x.next(), y.next()) {
                (Some(a), Some(b)) => {
                    if a == b { continue; }
                    // Equal prefixes contribute equal primary weights. A tie still needs all levels.
                    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
                    if a[i..].is_ascii() && b[i..].is_ascii() {
                        let ord = locale::head(&a[i..]).cmp(&locale::head(&b[i..]));
                        if ord != Equal { return ord; }
                    }
                    let ord = locale::compare(a, b, loc);
                    if ord != Equal { return ord; }
                }
                (None, None) => return Equal, (None, _) => return Less, _ => return Greater,
            }
        }
    }

    fn show(&self, rows: [Option<&Line>; 2], out: &mut Out) {
        let key = usize::from(rows[0].is_none());
        let mut first = true;
        let mut emit = |i: usize, k| {
            if !first { out.put(self.delim); }
            first = false;
            let text = rows[i].map_or(&b""[..], |r| r.get(k));
            out.put(if text.is_empty() { self.fill } else { text });
        };
        if self.format.is_empty() {
            emit(key, self.key[key]);
            for i in 0..2 {
                let n = self.auto.map_or_else(|| rows[i].map_or(0, |r| r.fields.len()), |n| n[i]);
                for k in 0..n { if k != self.key[i] { emit(i, k); } }
            }
        } else {
            for f in &self.format {
                let (i, k) = f.unwrap_or((key, self.key[key]));
                emit(i, k);
            }
        }
        out.put(&[self.end]);
    }
}

#[derive(Default)]
struct Line { text: Vec<u8>, fields: Vec<(usize, usize)> }
impl Line {
    fn read(&mut self, input: &mut Input, opt: &Join, limit: usize, out: &mut Out) -> bool {
        self.text.clear();
        self.fields.clear();
        loop {
            match input.part(opt.end) {
                Ok(Some((part, done))) => { self.text.extend_from_slice(part); if done { break; } }
                Ok(None) => if self.text.is_empty() { return false; } else { break; },
                Err(e) => { out.flush(); die(1, &[b"read error: ", &sys::strerr(e)]); }
            }
        }
        let s = &self.text;
        if s.is_empty() { return true; }
        let Some(sep) = opt.sep else { self.fields.push((0, s.len())); return true; };
        let blanks = matches!(sep, Sep::Blanks(_));
        let mut i = if blanks { sep.skip(s) } else { 0 };
        while let Some((a, b)) = sep.find(&s[i..]) {
            self.fields.push((i, i + a));
            if self.fields.len() == limit { return true; }
            i += b;
        }
        if !blanks || i < s.len() { self.fields.push((i, s.len())); }
        true
    }
    #[inline]
    fn get(&self, n: usize) -> &[u8] { self.fields.get(n).map_or(b"", |&(i, j)| &self.text[i..j]) }
}

struct Side {
    name: &'static [u8], key: usize, limit: usize, input: Input, line: Line, ready: bool, number: usize,
    group: Vec<Line>, warned: bool,
}
impl Side {
    fn new(name: &'static [u8], i: usize, opt: &Join) -> Self {
        let key = opt.key[i];
        let limit = if opt.format.is_empty() { usize::MAX } else {
            opt.format.iter().flatten().filter(|f| f.0 == i).fold(key, |k, f| k.max(f.1)) + 1
        };
        let fd = cut::source(name).unwrap_or_else(|e| die(1, &[&prefix(name), b": ", &sys::strerr(e)]));
        Self { name, key, limit, input: Input::new(fd, 64 << 10), line: Line::default(), ready: false, number: 0, group: vec![], warned: false }
    }
    fn read(&mut self, opt: &Join, out: &mut Out) {
        self.ready = self.line.read(&mut self.input, opt, self.limit, out);
        if self.ready { self.number += 1; }
    }
    fn current(&self) -> Option<&Line> { self.ready.then_some(&self.line) }
    fn key(&self) -> &[u8] { self.line.get(self.key) }

    /// Keep the previous line in a reusable slot. Return whether this one has the same key.
    fn advance(&mut self, opt: &Join, out: &mut Out, slot: usize, check: bool) -> bool {
        if slot == self.group.len() { self.group.push(Line::default()); }
        core::mem::swap(&mut self.group[slot], &mut self.line);
        self.read(opt, out);
        if !self.ready { return false; }
        let order = opt.compare(self.group[slot].get(self.key), self.key());
        if check && !self.warned && order == Greater {
            let s = &self.line.text;
            out.flush();
            say(&[self.name, b":", self.number.to_string().as_bytes(), b": is not sorted: ", &s[..rt::memchr(s, 0).unwrap_or(s.len())]]);
            if opt.check == Check::Always { cli::exit(1); }
            self.warned = true;
        }
        order == Equal
    }
    fn skip(&mut self, opt: &Join, out: &mut Out, check: bool) {
        if check && !self.warned { self.advance(opt, out, 0, true); } else { self.read(opt, out); }
    }
    fn gather(&mut self, opt: &Join, out: &mut Out, check: bool) -> usize {
        let mut n = 0;
        while self.advance(opt, out, n, check) {
            if opt.paired { n += 1; }
        }
        n + 1
    }
}

fn join(mut opt: Join, names: [&'static [u8]; 2]) -> i32 {
    let mut out = Out::new();
    let mut left = Side::new(names[0], 0, &opt);
    let mut right = Side::new(names[1], 1, &opt);
    left.read(&opt, &mut out);
    right.read(&opt, &mut out);
    if opt.auto.is_some() { opt.auto = Some([left.line.fields.len(), right.line.fields.len()]); }
    if opt.header && (left.ready || right.ready) {
        opt.show([left.current(), right.current()], &mut out);
        left.read(&opt, &mut out);
        right.read(&opt, &mut out);
    }
    let mut check = opt.check == Check::Always;
    while left.ready && right.ready {
        match opt.compare(left.key(), right.key()) {
            Equal => {
                // Read both equal-key groups, including the lookahead for --check-order, before writing pairs.
                let n = left.gather(&opt, &mut out, check);
                let m = right.gather(&opt, &mut out, check);
                if opt.paired {
                    for a in &left.group[..n] {
                        for b in &right.group[..m] { opt.show([Some(a), Some(b)], &mut out); }
                    }
                }
                continue;
            }
            Less => {
                if opt.unpaired[0] { opt.show([left.current(), None], &mut out); }
                left.skip(&opt, &mut out, check);
            }
            Greater => {
                if opt.unpaired[1] { opt.show([None, right.current()], &mut out); }
                right.skip(&opt, &mut out, check);
            }
        }
        check = opt.check != Check::Never;
    }
    for (i, side) in [&mut left, &mut right].into_iter().enumerate() {
        while side.ready && (opt.unpaired[i] || check && !side.warned) {
            if opt.unpaired[i] {
                let mut rows = [None; 2];
                rows[i] = side.current();
                opt.show(rows, &mut out);
            }
            side.skip(&opt, &mut out, check);
        }
        side.input.finish();
    }
    out.flush();
    if left.warned || right.warned { say(&[b"input is not in sorted order"]); 1 } else { 0 }
}

#[derive(Clone, Copy, PartialEq)]
enum Operand { File, Format, Field(usize) }

pub fn main(args: &[&'static [u8]]) -> i32 {
    cut::check_locale(args, true);
    let coll = cut::category(b"LC_COLLATE");
    let mut opt = Join { key: [usize::MAX; 2], unpaired: [false; 2], paired: true, check: Check::Unpaired, header: false,
        ignore: false, sep: None, delim: b" ", fill: b"", end: b'\n', format: vec![], auto: None, last_error: None };
    let (mut tab, mut fill) = (None, None);
    let mut names = Vec::<(&[u8], Operand)>::with_capacity(2);
    let (mut old, mut kind) = ([0usize; 2], Operand::File);
    let (mut at, mut options) = (1, true);
    let mut last = *args.last().unwrap();
    while let Some(&word) = args.get(at) {
        at += 1;
        if options && word == b"--" { options = false; kind = Operand::File; continue; }
        if !options || word.len() < 2 || word[0] != b'-' {
            let f = word;
            // With obsolete -j1 FIELD and -o FMT FMT ... an operand is a file until a third one arrives.
            if names.len() == 2 {
                let Some(k) = names.iter().position(|&(_, k)| k != Operand::File) else {
                    say(&[b"extra operand ", &named(f)]); usage1();
                };
                match names.remove(k) {
                    (x, Operand::Format) => opt.format(x),
                    (x, Operand::Field(i)) => { old[i] -= 1; let n = index(x, false, &mut opt.last_error); opt.field(i, n); }
                    _ => unreachable!(),
                }
            }
            names.push((f, kind));
            if kind != Operand::Format { kind = Operand::File; }
            continue;
        }
        // GNU join processes files and options in argument order, including diagnostics.
        let mut o = Options::new(&args[at - 2..], b"12aejotv", b"", LONG, usage1);
        let n = if word[1] == b'-' { 1 } else { word.len() - 1 };
        for i in 1..=n {
            let (c, value) = o.next().unwrap();
            if value.is_some() && i == n { at += 1; }
            let a = value.unwrap_or_default();
            kind = Operand::File;
            match c {
                256 => { cli::write(HELP); return 0; }
                257 => return about(),
                258 => opt.check = Check::Always,
                259 => opt.check = Check::Never,
                260 => opt.header = true,
                _ => match c as u8 {
                    b'1' | b'2' => { let n = index(a, false, &mut opt.last_error); opt.field(c as usize - 49, n); }
                    b'j' if matches!(word, b"-j1" | b"-j2") => {
                        let i = (a[0] - b'1') as usize;
                        old[i] += 1;
                        kind = Operand::Field(i);
                    }
                    b'j' => { let n = index(a, false, &mut opt.last_error); opt.field(0, n); opt.field(1, n); }
                    b'a' | b'v' => { opt.unpaired[index(a, true, &mut opt.last_error)] = true; if c == b'v' as u32 { opt.paired = false; } }
                    b'e' => {
                        if fill.replace(a).is_some_and(|s| s != a) { die(1, &[b"conflicting empty-field replacement strings"]); }
                        opt.fill = a;
                    }
                    b't' => {
                        let d = if a == b"\\0" { &b"\0"[..] } else { a };
                        if Sep::character(d).is_none() { die(1, &[b"multi-character tab ", &quoted(a)]); }
                        if tab.replace(d).is_some_and(|t| t != d) { die(1, &[b"incompatible tabs"]); }
                    }
                    b'o' if a == b"auto" => opt.auto = Some([0; 2]),
                    b'o' => {
                        opt.format(a);
                        kind = Operand::Format;
                        if at == args.len() {
                            if let Some(i) = a.iter().position(|c| matches!(c, b' ' | b'\t' | b',')) {
                                last = &last[..last.len() - a.len() + i];
                            }
                        }
                    }
                    b'i' => opt.ignore = true, b'z' => opt.end = 0,
                    _ => o.invalid(c),
                }
            }
            if value.is_some() { break; }
        }
    }
    if names.is_empty() { say(&[b"missing operand"]); usage1(); }
    if names.len() == 1 { say(&[b"missing operand after ", &quoted(last)]); usage1(); }
    for i in 0..2 {
        if old[i] != 0 { opt.field(0, i); opt.field(1, i); }
    }
    for k in &mut opt.key { if *k == usize::MAX { *k = 0; } }
    match tab {
        None => opt.sep = Some(Sep::Blanks(opt.end == 0)),
        Some([]) => {}
        Some(d) => { opt.sep = Sep::character(d); opt.delim = d; }
    }
    if names[0].0 == b"-" && names[1].0 == b"-" {
        let msg = b"both files cannot be standard input";
        // GNU includes the last errno from locale lookup or numeric conversion.
        let error = opt.last_error.unwrap_or_else(|| {
            let names = [coll, cut::category(b"LC_CTYPE"), cut::category(b"LC_MESSAGES"), cut::category(b"LANG")];
            if names.iter().any(|&s| s.starts_with(b"C.") && s != b"C.utf8") { sys::ENOENT } else { 0 }
        });
        if error == 0 { die(1, &[msg]); }
        die(1, &[msg, b": ", &sys::strerr(error)]);
    }
    if !opt.ignore && !matches!(coll, b"C" | b"POSIX")
        && !(locale::cur(1).utf8 && (coll.starts_with(b"C.") || coll.starts_with(b"en_US."))) { cli::original(args); }
    join(opt, [names[0].0, names[1].0])
}
