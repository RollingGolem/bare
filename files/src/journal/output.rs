use super::*;
use args::Format;
use bare::num::digits;
use select::Span;

fn bytes(n: u64) -> String {
    if n < 1024 { return format!("{n}B"); }
    let i = n.ilog2()/10;
    let suffix = b" KMGTPE"[i as usize] as char;
    let whole = n >> (10*i);
    let tenth = ((n >> (10*(i-1))) * 10 / 1024) % 10;
    if tenth == 0 { format!("{whole}{suffix}") } else { format!("{whole}.{tenth}{suffix}") }
}

pub(super) fn usage(files: &[File]) -> Option<Vec<u8>> {
    let blocks = files.iter().try_fold(0u64, |b, f| b.checked_add(u64::try_from(f.stat.blocks).ok()?))?;
    Some(format!("Archived and active journals take up {} in the file system.\n", bytes(blocks.checked_mul(512)?)).into_bytes())
}

fn full(t: u64) -> Vec<u8> {
    let mut s = vec![];
    time::strftime(b"%a %Y-%m-%d %T %Z", &time::local((t/USEC) as i64), false, &mut s);
    s
}
pub(super) fn boots(q: &Query, spans: &[Span]) -> Option<Vec<u8>> {
    let count = spans.len().min(q.lines.unwrap_or(usize::MAX));
    if count == 0 { return None; }
    let chosen = if q.tail() { &spans[spans.len()-count..] } else { &spans[..count] };
    let mut lines = vec![];
    if !q.quiet { lines.push((b"IDX".to_vec(), b"BOOT ID".to_vec(), b"FIRST ENTRY".to_vec(), b"LAST ENTRY".to_vec())); }
    for i in 0..count {
        let k = if q.reverse { count-1-i } else { i };
        let idx = (k+1) as i32 - if q.oldest { 0 } else { count as i32 };
        let span = &chosen[k];
        lines.push((idx.to_string().into_bytes(), format!("{:032x}", span.id).into_bytes(), full(span.first), full(span.last)));
    }
    let w = lines.iter().map(|r| r.0.len()).max()?;
    let z = lines.iter().map(|r| r.2.len()).max()?;
    let mut out = vec![];
    for (idx, boot, first, last) in lines {
        out.resize(out.len()+w-idx.len(), b' ');
        out.extend(&idx); out.push(b' ');
        out.extend(&boot); out.resize(out.len()+33-boot.len(), b' ');
        out.extend(&first); out.resize(out.len()+z+1-first.len(), b' ');
        out.extend(&last); out.push(b'\n');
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
struct Clock { sec: Option<u64>, date: Vec<u8>, zone: Vec<u8> }
impl Clock {
    fn put(&mut self, mode: Format, t: u64, out: &mut Vec<u8>) {
        let sec = t / USEC;
        if self.sec != Some(sec) {
            self.sec = Some(sec);
            self.date.clear();
            match mode {
                Format::Unix => self.date.extend(format!("{sec:10}").bytes()),
                Format::Monotonic => self.date.extend(format!("[{sec:5}").bytes()),
                Format::Full => self.date = full(t),
                _ => {
                    let local = time::local(sec as i64);
                    if matches!(mode, Format::Iso|Format::IsoPrecise) {
                        time::strftime(b"%Y-%m-%dT%T", &local, false, &mut self.date);
                        let off = local.gmtoff / 60;
                        self.zone = format!("{:+03}:{:02}", off/60, off.unsigned_abs()%60).into_bytes();
                    } else { time::strftime(b"%b %d %T", &local, false, &mut self.date); }
                }
            }
        }
        out.extend(&self.date);
        if matches!(mode, Format::Unix|Format::Monotonic|Format::Precise|Format::IsoPrecise) {
            out.push(b'.');
            out.extend(&digits(USEC + t%USEC, &mut [0;20])[1..]);
        }
        if mode == Format::Monotonic { out.push(b']'); }
        out.extend(&self.zone);
    }
}

#[derive(Default)]
pub(super) struct Printer {
    pub out: Vec<u8>, pub count: usize, boot: u128, clock: Clock, scratch: Vec<u8>, cleaned: Vec<u8>,
}

impl Printer {
    pub fn show(&mut self, q: &mut Query, file: &mut File, e: &Entry) -> Option<()> {
        if !(q.since..=q.until).contains(&e.realtime) { return None; }
        if !q.quiet && self.boot != 0 && self.boot != e.boot {
            self.out.extend(format!("-- Boot {:032x} --\n", e.boot).bytes());
        }
        self.boot = e.boot;
        let data = &mut self.scratch;
        data.clear();
        let mut fields: [Option<core::ops::Range<usize>>; 6] = Default::default();
        let mut real = e.realtime;
        file.fields(e, |name, value| {
            let i = match name {
                b"MESSAGE" => 0, b"_HOSTNAME" => 1, b"SYSLOG_IDENTIFIER" => 2, b"_COMM" => 3, b"_PID" => 4, b"SYSLOG_PID" => 5,
                b"_SOURCE_REALTIME_TIMESTAMP" => {
                    if value.len() > 1 && value[0] == b'0' { return None; }
                    real = number(value)?;
                    if !(1..1 << 55).contains(&real) { real = e.realtime; }
                    return Some(());
                }
                _ => return Some(()),
            };
            if i == 0 && fields[0].is_some() && q.grep.is_some() { return None; }
            if i == 0 && fields[0].is_some() && q.format == Format::Cat { return Some(()); }
            if data.len()+value.len() > 2 << 20 { return None; }
            fields[i] = Some(data.len()..data.len()+value.len());
            data.extend(value);
            Some(())
        })?;
        let field = |i: usize| fields[i].clone().map(|r| &data[r]);
        let msg = field(0);
        if let Some(re) = &mut q.grep {
            let Some(m) = msg else { return Some(()); };
            if m.len() + 8 > 64 << 10 { return None; }
            let hit = re.find(m, 0).is_some();
            if re.spent { return None; }
            if !hit { return Some(()); }
        }
        self.count += 1;
        let Some(msg) = msg else { return Some(()); };
        let out = &mut self.out;
        if q.format == Format::Cat {
            out.extend(msg); out.push(b'\n');
            return Some(());
        }
        let start = out.len();
        let t = if q.format == Format::Monotonic { (e.mono+real).saturating_sub(e.realtime) } else { real };
        if t >= 1 << 55 { return None; }
        self.clock.put(q.format, t, out);
        let visible = |i| field(i).filter(|p| p.len() < 300 && printable(p));
        if !q.no_host {
            if let Some(host) = visible(1) { out.push(b' '); out.extend(host); }
        }
        let name = visible(2).or_else(|| visible(3));
        out.push(b' '); out.extend(name.unwrap_or(b"unknown"));
        if let Some(pid) = visible(4).or_else(|| visible(5)) { out.push(b'['); out.extend(pid); out.push(b']'); }
        out.extend(b": ");
        let indent = out.len()-start - if name.is_none() { 8 } else { 0 };
        let msg = clean(msg, &mut self.cleaned)?;
        if !printable(msg) {
            out.extend(format!("[{} blob data]\n", bytes(msg.len() as u64)).bytes());
        } else {
            let body = msg.strip_suffix(b"\n").unwrap_or(msg);
            for (i, line) in body.split(|&c| c == b'\n').enumerate() {
                if out.len()+indent+line.len()+1 > LIMIT { return None; }
                if i != 0 { out.resize(out.len()+indent, b' '); }
                out.extend(line); out.push(b'\n');
            }
        }
        Some(())
    }
}
