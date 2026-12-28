// util-linux column and rev
use crate::*;
use bare::{cli::{Long, Options}, locale};

mod colors;
mod options;
mod table;
use options::Config;

fn usage() -> ! {
    let _ = sys::write_all(2, &[b"Try '", cli::base(cli::name()), b" --help' for more information.\n"].concat());
    cli::exit(1)
}

// The original only reports errno when the last buffered write fails at close.
fn write(data: &[u8], wide: bool) {
    if let Err(e) = sys::write_all(1, data) {
        let limit = if e == 9 { 8192 } else { 4096 };
        if data.len() > limit && (!wide || data.iter().filter(|&&b| b & 0xc0 != 0x80).count() > limit) {
            cli::write_error(0);
        }
        if e != 9 { cli::write_error(e); }
    }
}

fn flush(out: &mut Vec<u8>, wide: bool) {
    write(out, wide);
    out.clear();
}

fn pad(out: &mut Vec<u8>, mut n: usize, byte: u8) {
    while n > 128 << 10 {
        out.resize(out.len() + (128 << 10), byte);
        flush(out, false);
        n -= 128 << 10;
    }
    out.resize(out.len() + n, byte);
}

// Like fgetwc, accept up to six bytes in UTF-8 locales. Zero length denotes a partial character.
fn glyph(s: &[u8]) -> (u32, usize) {
    let first = s[0];
    if first < 128 { return (first as u32, 1); }
    let n = first.leading_ones() as usize;
    let invalid = (u32::MAX, 1);
    if !(0xc2..=0xfd).contains(&first) || !locale::cur(0).utf8 { return invalid; }
    let mut c = (first & (0x7f >> n)) as u32;
    for &b in &s[1..n.min(s.len())] {
        if b & 0xc0 != 0x80 { return invalid; }
        c = c << 6 | (b & 63) as u32;
    }
    if s.len() < n { return (0, 0); }
    if c < [0, 0, 128, 2048, 65536, 1 << 21, 1 << 26][n] || (0xd800..=0xdfff).contains(&c) { invalid } else { (c, n) }
}

fn inputs(files: &[&[u8]], rev: bool, mut process: impl FnMut(&mut paste::Input) -> Result<(), i32>) -> i32 {
    let mut status = 0;
    for i in 0..files.len().max(1) {
        let fd = if let Some(f) = files.get(i) {
            // A dash is a literal file name in both tools.
            let fd = unsafe { sys::open(sys::cstr(f).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) };
            if fd < 0 {
                say(&[if rev { b"cannot open " } else { b"" }, f, b": ", &sys::strerr(sys::errno())]);
                status = if rev { 1 } else { status + 1 };
                continue;
            }
            fd
        } else { 0 };
        let result = process(&mut paste::Input::new(fd, 64 << 10));
        if fd == 0 && !files.is_empty() { unsafe { sys::close(fd); } }
        if let Err(e) = result {
            say(&[if rev { b"fgetwc() failed: " } else { b"read failed: " }, &sys::strerr(e)]);
            if rev { return 1; }
            cli::exit(1)
        }
    }
    status
}

fn rev(args: &[&'static [u8]]) -> i32 {
    let mut opt = Options::new(args, b"", b"", &[Long("zero", 48, 0), Long("version", 86, 0), Long("help", 104, 0)], usage);
    let mut end = b'\n';
    while let Some((c, _)) = opt.next() {
        match c as u8 {
            b'0' => end = 0,
            b'h' | b'V' => return options::info(true, c as u8),
            _ => opt.invalid(c),
        }
    }
    let mut out = vec![];
    let tty = unsafe { sys::isatty(1) != 0 };
    let flush_at = if tty { 0 } else if sys::errno() == 9 { 8192 } else { 4096 };
    let mut buffered = 0;
    let mut capacity = 8192;
    let status = inputs(&opt.free, true, |input| {
        let mut start = out.len();
        let mut at = start;
        let mut offset = 0;
        let mut chars = 0;
        loop {
            let (s, end_of_line) = match input.part(end) {
                Ok(Some(part)) => part,
                Ok(None) => break,
                Err(e) => { out.truncate(start); return Err(e); }
            };
            offset += s.len() + end_of_line as usize;
            out.extend_from_slice(s);
            if out[at..].is_ascii() { chars += out.len() - at; at = out.len(); }
            // Reverse bytes within each character before reversing the whole record.
            while at < out.len() {
                let (c, n) = glyph(&out[at..]);
                if c == u32::MAX || n == 0 && end_of_line {
                    out.truncate(start);
                    return Err(84);
                }
                if n == 0 { break; }
                if n > 1 { out[at..at+n].reverse(); }
                at += n;
                chars += 1;
            }
            if end_of_line {
                // A separator that exactly fills rev's wide buffer is kept
                // inside the record while that buffer doubles.
                chars += 1;
                while chars > capacity { capacity *= 2; }
                if chars == capacity {
                    capacity *= 2;
                    out.push(end);
                    at += 1;
                    continue;
                }
                out[start..].reverse();
                out.push(end);
                buffered += chars;
                if buffered > flush_at { flush(&mut out, true); buffered = 0; }
                start = out.len();
                at = start;
                chars = 0;
            }
        }
        // glibc discards a partial final character only when its last read
        // also produced at least one complete character.
        if at < out.len() && out.len() - at >= (offset - 1) % 4096 + 1 {
            out.truncate(start);
            return Err(84);
        }
        out.truncate(at);
        let trailing = at > start && out[at-1] == end;
        out[start..at-trailing as usize].reverse();
        buffered += chars;
        while chars >= capacity { capacity *= 2; }
        if buffered > flush_at { flush(&mut out, true); buffered = 0; }
        Ok(())
    });
    write(&out, true);
    status
}

fn csi(s: &[u8]) -> Option<&[u8]> {
    let i = s.iter().position(|b| !(b'0'..=b'?').contains(b))?;
    Some(&s[i+glyph(&s[i..]).1.max(1)..])
}

// A paired OSC 8 can contain CSI sequences in its label. Both terminators
// are expected to have the same length, even for malformed hyperlinks.
fn control(kind: u8, s: &[u8]) -> Option<(&[u8], isize)> {
    let end = |v: &[u8]| v.iter().position(|b| matches!(b, 7 | 27));
    let i = (kind == b']') as usize;
    let i = i + end(&s[i..])?;
    let mut tail = &s[i+1..];
    if kind != b']' || s[0] != b'8' { return Some((tail, 0)); }
    let mut w = if s[i] == 27 { -2 } else { 0 };
    while let Some(&b) = tail.first() {
        if b == 27 {
            if *tail.get(1)? == b'[' { tail = csi(&tail[2..])?; continue; }
            let close = &tail[2..];
            return Some((&close[end(close)?+1..], w));
        }
        let (c, n) = glyph(tail);
        w += locale::width(c) as isize;
        tail = &tail[n.max(1)..];
    }
    None
}

// Grid output knows control strings. Table output recognizes SGR and
// character set designations instead.
fn width(mut s: &[u8], table: bool) -> usize {
    let mut w = 0isize;
    let mut escapes = true;
    while !s.is_empty() {
        let b = s[0];
        if b == 27 && s.len() > 2 {
            let kind = s[1];
            let tail = &s[2..];
            if !table && kind == 27 { s = tail; continue; }
            if table {
                if (b'('..=b'+').contains(&kind) && tail[0].is_ascii() { s = &s[3..]; continue; }
                if escapes && kind == b'[' {
                    if let Some(i) = rt::memchr(tail, b'm') { s = &tail[i+1..]; continue; }
                    escapes = false;
                }
            } else if escapes && kind == b'[' {
                if let Some(t) = csi(tail) { s = t; continue; }
            } else if escapes && matches!(kind, b']' | b'P' | b'^' | b'_') {
                if let Some((t, added)) = control(kind, tail) { s = t; w += added; continue; }
                escapes = false;
            }
        }
        if b < 128 { w += (32..127).contains(&b) as isize; s = &s[1..]; }
        else {
            let (c, n) = glyph(s);
            w += locale::width(c) as isize;
            s = &s[n.max(1)..];
        }
    }
    w as usize
}

fn clean<'a>(s: &'a [u8], scratch: &'a mut Vec<u8>) -> &'a [u8] {
    let s = &s[..rt::memchr(s, 0).unwrap_or(s.len())];
    if s.iter().all(|&b| matches!(b, b' ' | 9..=13)) { return b""; }
    if s.is_ascii() { return s; }
    const HEX: &[u8] = b"0123456789abcdef";
    scratch.clear();
    let (mut start, mut i) = (0, 0);
    let mut invalid = false;
    while i < s.len() {
        let (c, n) = glyph(&s[i..]);
        let bad = c == u32::MAX || n == 0;
        if bad || s[i] == b'\\' && s.get(i+1) == Some(&b'x') {
            invalid |= bad;
            scratch.extend_from_slice(&s[start..i]);
            let b = s[i] as usize;
            scratch.extend([b'\\', b'x', HEX[b >> 4], HEX[b & 15]]);
            start = i + 1;
        }
        i += n.max(1);
    }
    if !invalid { return s; }
    scratch.extend_from_slice(&s[start..]);
    scratch
}

#[derive(Default)]
struct Cells {
    bytes: Vec<u8>,
    // Each entry describes the slice from the previous end to this end.
    ends: Vec<(usize, usize)>,
}

impl Cells {
    fn add(&mut self, s: &[u8], width: usize) {
        self.bytes.extend_from_slice(s);
        self.ends.push((self.bytes.len(), width));
    }
    fn get(&self, i: usize) -> (&[u8], usize) {
        let start = if i == 0 { 0 } else { self.ends[i-1].0 };
        let (end, w) = self.ends[i];
        (&self.bytes[start..end], w)
    }

    fn grid(&self, cfg: &Config) {
        let count = self.ends.len();
        if count == 0 { return; }
        let max = self.ends.iter().map(|x| x.1).max().unwrap();
        let stride = cfg.spaces.map_or((max | 7).saturating_add(1), |n| max.saturating_add(n)).max(1);
        let cols = if cfg.width <= max { 1 }
            else if cfg.width < stride && !cfg.across { if cfg.spaces.is_some() { 2 } else { 1 } }
            else { (cfg.width + cfg.spaces.unwrap_or(0)) / stride };
        let cols = if cols == 0 { count } else { cols };
        let rows = count.div_ceil(cols);
        let step = if cfg.across { 1 } else { rows };
        let mut out = vec![];
        for r in 0..rows {
            let mut i = if cfg.across { r * cols } else { r };
            let start = i;
            for col in 1..=cols {
                let (s, w) = self.get(i);
                out.extend_from_slice(s);
                i += step;
                if i >= count || col == cols { break; }
                if cfg.spaces.is_some() { pad(&mut out, stride - w, b' '); }
                else { pad(&mut out, (stride - w).div_ceil(8), b'\t'); }
            }
            if !cfg.across || cfg.width <= max || start+1 != count || self.ends[start].1 != 0 { out.push(b'\n'); }
            if out.len() >= 128 << 10 { flush(&mut out, true); }
        }
        write(&out, true);
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    if cli::base(args[0]) == b"rev" { return rev(args); }
    let Some(cfg) = Config::parse(args) else { return 0 };
    let mut data = Cells::default();
    let mut scratch = vec![];
    let mut table = table::Table::new(&cfg);
    let mut saved = vec![];
    let mut line = |s: &[u8]| {
        let s = clean(s, &mut scratch);
        if !s.is_empty() || cfg.keep {
            if cfg.table { table.row(&cfg, &mut data, s); }
            else { data.add(s, width(s, false)); }
        }
    };
    let status = inputs(&cfg.files, false, |input| {
        while let Some((s, done)) = input.part(b'\n')? {
            if done && saved.is_empty() { line(s); }
            else {
                saved.extend_from_slice(s);
                if done { line(&saved); saved.clear(); }
            }
        }
        if !saved.is_empty() { line(&saved); saved.clear(); }
        Ok(())
    });
    if cfg.table { return table.print(&cfg, &data, status); }
    data.grid(&cfg);
    if data.ends.is_empty() { status } else { (status != 0) as i32 }
}
