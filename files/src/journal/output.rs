use super::*;
use args::Format;
use file::Field::*;
use select::Span;

// Share the capacity check between all the separators.
#[inline(never)]
fn push(out: &mut Vec<u8>, b: u8) { out.push(b); }

fn bytes(n: u64, out: &mut Vec<u8>) {
    let i = n.max(1).ilog2() / 10;
    out.extend(digits(n >> (10*i), &mut [0; 20]));
    if i > 0 {
        let tenth = ((n >> (10*(i-1))) * 10 / 1024) % 10;
        if tenth != 0 { out.extend(&[b'.', b'0' + tenth as u8]); }
    }
    push(out, b"BKMGTPE"[i as usize]);
}

pub(super) fn usage(files: &[File]) -> Option<Vec<u8>> {
    let blocks = files.iter().try_fold(0u64, |b, f| b.checked_add(u64::try_from(f.stat.blocks).ok()?))?;
    let mut out = b"Archived and active journals take up ".to_vec();
    bytes(blocks.checked_mul(512)?, &mut out);
    out.extend(b" in the file system.\n");
    Some(out)
}

#[inline(never)]
fn two(n: i32) -> [u8; 2] { [b'0' + (n / 10) as u8, b'0' + (n % 10) as u8] }

fn date(mode: Format, sec: u64, out: &mut Vec<u8>) -> i64 {
    let t = time::local(sec as i64);
    let full = mode == Format::Full;
    let iso = matches!(mode, Format::Iso|Format::IsoPrecise);
    if full {
        out.extend(&b"SunMonTueWedThuFriSat".as_chunks::<3>().0[t.wday as usize]);
        push(out, b' ');
    }
    if full || iso {
        out.extend(digits((1900+t.year) as u64, &mut [0; 20]));
        push(out, b'-'); out.extend(&two(t.mon+1)); push(out, b'-');
    } else {
        out.extend(&b"JanFebMarAprMayJunJulAugSepOctNovDec".as_chunks::<3>().0[t.mon as usize]);
        push(out, b' ');
    }
    let [d1,d2] = two(t.mday);
    let [h1,h2] = two(t.hour);
    let [m1,m2] = two(t.min);
    let [s1,s2] = two(t.sec);
    out.extend(&[d1,d2, if iso { b'T' } else { b' ' }, h1,h2,b':',m1,m2,b':',s1,s2]);
    if full {
        push(out, b' ');
        // local returns a NUL-terminated name owned by the current time zone.
        out.extend(unsafe { core::ffi::CStr::from_ptr(t.zone as *const _).to_bytes() });
    }
    t.gmtoff
}

pub(super) fn boots(q: &Query, spans: &[Span]) -> Option<Vec<u8>> {
    let count = spans.len().min(q.lines.unwrap_or(usize::MAX));
    if count == 0 { return None; }
    let chosen = if q.tail() { &spans[spans.len()-count..] } else { &spans[..count] };
    let mut first = Vec::with_capacity(count);
    let mut w = 0;
    for span in chosen {
        let mut line = Vec::with_capacity(32);
        date(Format::Full, span.first / USEC, &mut line);
        w = w.max(line.len());
        first.push(line);
    }
    let base = if q.oldest { 0 } else { count };
    let idx = |i: usize| (i+1) as i32 - base as i32;
    let widest = idx(if q.oldest { count-1 } else { 0 });
    let mut buf = [0; 20];
    let mut n = digits(widest.unsigned_abs() as u64, &mut buf).len() + (widest < 0) as usize;
    let mut out = vec![];
    if !q.quiet {
        n = n.max(3);
        out.resize(n-3, b' ');
        out.extend(b"IDX BOOT ID                          FIRST ENTRY");
        out.resize(out.len()+w+1-11, b' ');
        out.extend(b"LAST ENTRY\n");
    }
    for i in 0..count {
        let k = if q.reverse { count-1-i } else { i };
        let row = idx(k);
        let d = digits(row.unsigned_abs() as u64, &mut buf);
        out.resize(out.len()+n-d.len()-(row < 0) as usize, b' ');
        if row < 0 { push(&mut out, b'-'); }
        out.extend(d); push(&mut out, b' ');
        out.extend(&hex(chosen[k].id)); push(&mut out, b' ');
        out.extend(&first[k]); out.resize(out.len()+w+1-first[k].len(), b' ');
        date(Format::Full, chosen[k].last / USEC, &mut out);
        push(&mut out, b'\n');
    }
    Some(out)
}

fn printable(b: &[u8]) -> bool {
    core::str::from_utf8(b).is_ok_and(|s| s.chars().all(|c| {
        let n = c as u32;
        (c == '\t' || c == '\n' || !c.is_control()) && !(0xfdd0..=0xfdef).contains(&n) && n & 0xfffe != 0xfffe
    }))
}

fn clean<'a>(mut s: &'a [u8], buf: &'a mut Vec<u8>) -> Option<&'a [u8]> {
    if !s.iter().any(|c| matches!(c, b'\t'|b'\r'|27)) { return Some(s); }
    buf.clear();
    while let Some((&c, rest)) = s.split_first() {
        s = rest;
        match c {
            b'\t' => buf.extend(b"        "),
            b'\r' => {
                let n = s.iter().take_while(|&&b| b == b'\r').count();
                s = &s[n..];
                if !s.is_empty() && s[0] != b'\n' { buf.resize(buf.len()+n+1, b'\r'); }
            }
            27 if s.starts_with(b"[") => {
                let n = s[1..].iter().take_while(|c| c.is_ascii_digit() || matches!(c, b';'|b':')).count();
                s = s[1+n..].strip_prefix(b"m")?;
            }
            27 if s.starts_with(b"]") => {
                let n = s[1..].iter().take_while(|&&c| (32..127).contains(&c)).count();
                let end = &s[1+n..];
                s = end.strip_prefix(b"\x07").or_else(|| end.strip_prefix(b"\x1b\\"))?;
            }
            27 => return None,
            _ => buf.push(c),
        }
    }
    Some(buf)
}

#[derive(Default)]
struct Clock { sec: Option<u64>, date: Vec<u8>, zone: [u8; 6] }
impl Clock {
    fn put(&mut self, mode: Format, t: u64, out: &mut Vec<u8>) {
        let sec = t / USEC;
        let iso = matches!(mode, Format::Iso|Format::IsoPrecise);
        if self.sec != Some(sec) {
            self.sec = Some(sec);
            self.date.clear();
            if matches!(mode, Format::Unix|Format::Monotonic) {
                let width: usize = if mode == Format::Unix { 10 } else { self.date.push(b'['); 5 };
                let mut buf = [0; 20];
                let d = digits(sec, &mut buf);
                self.date.resize(self.date.len()+width.saturating_sub(d.len()), b' ');
                self.date.extend(d);
            } else {
                let off = date(mode, sec, &mut self.date) / 60;
                if iso {
                    let [a,b] = two((off.unsigned_abs() / 60) as i32);
                    let [c,d] = two((off.unsigned_abs() % 60) as i32);
                    // journalctl signs the whole hours, including for historical sub-hour offsets.
                    self.zone = [if off/60 < 0 { b'-' } else { b'+' }, a,b,b':',c,d];
                }
            }
        }
        out.extend(&self.date);
        if matches!(mode, Format::Unix|Format::Monotonic|Format::Precise|Format::IsoPrecise) {
            push(out, b'.');
            out.extend(&digits(USEC + t%USEC, &mut [0;20])[1..]);
        }
        if mode == Format::Monotonic { push(out, b']'); }
        if iso { out.extend(&self.zone); }
    }
}

type Fields = [Option<core::ops::Range<usize>>; Source as usize];

#[inline(never)]
fn display_field<'a>(data: &'a [u8], fields: &Fields, key: file::Field) -> Option<&'a [u8]> {
    let value = &data[fields[key as usize].clone()?];
    (key == Message || value.len() < 300 && printable(value)).then_some(value)
}

#[derive(Default)]
pub(super) struct Printer {
    pub out: Vec<u8>, pub count: usize, boot: u128, clock: Clock, scratch: Vec<u8>, cleaned: Vec<u8>,
}

impl Printer {
    pub fn show(&mut self, q: &mut Query, file: &mut File, e: &Entry) -> Option<()> {
        if !(q.since..=q.until).contains(&e.realtime) { return None; }
        if !q.quiet && self.boot != 0 && self.boot != e.boot {
            self.out.extend(b"-- Boot "); self.out.extend(&hex(e.boot)); self.out.extend(b" --\n");
        }
        self.boot = e.boot;
        let data = &mut self.scratch;
        data.clear();
        let mut fields: Fields = Default::default();
        let mut real = e.realtime;
        file.fields(e, |key, value| {
            if key == Source {
                if value.len() > 1 && value[0] == b'0' { return None; }
                real = number(value)?;
                if !(1..1 << 55).contains(&real) { real = e.realtime; }
                return Some(());
            }
            let i = key as usize;
            if key == Message && fields[i].is_some() {
                if q.grep.is_some() { return None; }
                if q.format == Format::Cat { return Some(()); }
            }
            if data.len()+value.len() > 2 << 20 { return None; }
            fields[i] = Some(data.len()..data.len()+value.len());
            data.extend(value);
            Some(())
        })?;
        let visible = |i| display_field(data, &fields, i);
        let msg = visible(Message);
        if let Some(re) = &mut q.grep {
            let Some(m) = msg else { return Some(()); };
            if !re.matches(m)? { return Some(()); }
        }
        self.count += 1;
        let Some(msg) = msg else { return Some(()); };
        let out = &mut self.out;
        if q.format == Format::Cat {
            out.extend(msg); push(out, b'\n');
            return Some(());
        }
        let start = out.len();
        let t = if q.format == Format::Monotonic { (e.mono+real).saturating_sub(e.realtime) } else { real };
        if t >= 1 << 55 { return None; }
        self.clock.put(q.format, t, out);
        if !q.no_host {
            if let Some(host) = visible(Host) { push(out, b' '); out.extend(host); }
        }
        let name = visible(Tag).or_else(|| visible(Comm));
        push(out, b' '); out.extend(name.unwrap_or(b"unknown"));
        if let Some(pid) = visible(Pid).or_else(|| visible(SyslogPid)) { push(out, b'['); out.extend(pid); push(out, b']'); }
        out.extend(b": ");
        let indent = out.len()-start - if name.is_none() { 8 } else { 0 };
        let msg = clean(msg, &mut self.cleaned)?;
        if !printable(msg) {
            push(out, b'['); bytes(msg.len() as u64, out); out.extend(b" blob data]\n");
        } else {
            let body = msg.strip_suffix(b"\n").unwrap_or(msg);
            for (i, line) in body.split(|&c| c == b'\n').enumerate() {
                if out.len()+indent+line.len()+1 > LIMIT { return None; }
                if i != 0 { out.resize(out.len()+indent, b' '); }
                out.extend(line); push(out, b'\n');
            }
        }
        Some(())
    }
}
