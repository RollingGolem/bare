// Embedded tracefs formats. Never evaluate expressions or load traceevent plugins.
use super::*;

struct Field { name: String, offset: usize, size: usize, dynamic: bool }

enum Part { Text(String), Field(usize, u8) }

pub struct Trace {
    fields: Vec<Field>, parts: Option<Vec<Part>>,
}

impl Field {
    fn parse(s: &str) -> Option<Self> {
        let mut pieces = s.split(';').map(str::trim);
        let decl = pieces.next()?;
        let name = decl.split_ascii_whitespace().last()?.trim_start_matches('*').split('[').next()?;
        if name.is_empty() || !name.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'_') { return None; }
        let offset = decimal(pieces.next()?.strip_prefix("offset:")?.trim())? as usize;
        let size = decimal(pieces.next()?.strip_prefix("size:")?.trim())? as usize;
        if offset > 65535 || size > 65535 { return None; }
        Some(Self { name: name.to_owned(), offset, size, dynamic: decl.contains("__data_loc") })
    }

    fn data<'a>(&self, raw: &'a [u8]) -> Option<&'a [u8]> {
        let data = raw.get(self.offset..self.offset+self.size)?;
        if !self.dynamic { return Some(data); }
        let loc = Bytes(data).word()?;
        raw.get((loc & 65535) as usize..)?.get(..(loc >> 16) as usize)
    }
}

fn compile(event: &str, fmt: &str, fields: &[Field]) -> Option<Vec<Part>> {
    let fmt = match event {
        "sched:sched_wakeup" | "sched:sched_wakeup_new" | "sched:sched_waking" =>
            "\"%s:%d [%d] CPU:%03d\", REC->comm, REC->pid, REC->prio, REC->target_cpu",
        "sched:sched_switch" =>
            "\"%s:%d [%d] %S ==> %s:%d [%d]\", REC->prev_comm, REC->prev_pid, REC->prev_prio, REC->prev_state, REC->next_comm, REC->next_pid, REC->next_prio",
        _ if fmt.contains('\\') || fmt.contains("%S") => return None,
        _ => fmt,
    };
    let (mut rest,args) = fmt.strip_prefix('"')?.split_once('"')?;
    let mut args = args.split(',').map(str::trim);
    if !args.next()?.is_empty() { return None; }
    let mut parts = Vec::new();
    while let Some((text,tail)) = rest.split_once('%') {
        let arg = args.next()?;
        let name = arg.strip_prefix("REC->").or_else(||arg.strip_prefix("__get_str(")?.strip_suffix(')'))?;
        let idx = fields.iter().position(|f| f.name == name)?;
        let (kind,n) = match tail.as_bytes() {
            [c @ (b's'|b'u'|b'd'|b'x'|b'S'), ..] => (*c,1),
            [b'0',b'3',b'd',..] => (b'3',3),
            [b'l',c @ (b'u'|b'd'|b'x'), ..] => (c.to_ascii_uppercase(),2),
            [b'l',b'l',c @ (b'u'|b'd'|b'x'), ..] => (c.to_ascii_uppercase(),3),
            _ => return None,
        };
        if parts.len() >= 128 { return None; }
        parts.push(Part::Text(text.to_owned()));
        parts.push(Part::Field(idx,kind));
        rest = &tail[n..];
    }
    if args.next().is_some() { return None; }
    parts.push(Part::Text(rest.to_owned()));
    Some(parts)
}

impl Trace {
    pub fn names(&self, out: &mut String) {
        out.push_str("trace_fields: ");
        for (i,f) in self.fields.iter().enumerate() {
            if i > 0 { out.push(','); }
            out.push_str(&f.name);
        }
    }

    pub fn format(&self, raw: &[u8], mut output: Option<&mut String>) -> Option<()> {
        for part in self.parts.as_ref()? {
            let out = output.as_deref_mut();
            let (idx,kind) = match *part {
                Part::Text(ref s) => { if let Some(out) = out { out.push_str(s); } continue; }
                Part::Field(i,k) => (i,k),
            };
            let data = self.fields[idx].data(raw)?;
            if kind == b's' {
                let text = Bytes(data).cstr()?;
                if let Some(out) = out { out.push_str(text); }
                continue;
            }
            let n = match data.len() {
                1 => data[0] as u64, 2 => Bytes(data).short()? as u64,
                4 => Bytes(data).word()? as u64, 8 => Bytes(data).long()?,
                _ => return None,
            };
            let Some(out) = out else { continue };
            match kind {
                b'd' => write!(out,"{}",n as i32).ok()?,
                b'D' => write!(out,"{}",n as i64).ok()?,
                b'u' => write!(out,"{}",n as u32).ok()?,
                b'U' => write!(out,"{n}").ok()?,
                b'x' => write!(out,"{:x}",n as u32).ok()?,
                b'X' => write!(out,"{n:x}").ok()?,
                b'3' => write!(out,"{:03}",n as i32).ok()?,
                b'S' => {
                    if n & 255 == 0 { out.push('R'); }
                    for (i,state) in "SDTtXZPI".chars().enumerate() {
                        let bit = 1 << i;
                        if n & bit != 0 {
                            if n & (bit-1) != 0 { out.push('|'); }
                            out.push(state);
                        }
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }
}

pub fn read(mut b: Bytes, events: &mut [Event]) -> Option<()> {
    if b.take(10)? != b"\x17\x08Dtracing" || !matches!(b.cstr()?, "0.6") || b.short()? != 0x800
        || b.word()? != 4096 { return None; }
    for key in ["header_page","header_event"] {
        if b.cstr()? != key { return None; }
        let n = b.long()? as usize;
        b.take(n)?;
    }
    if b.word()? != 0 { return None; }
    for _ in 0..b.word()? {
        let system = b.cstr()?;
        if system.len() > 128 { return None; }
        for _ in 0..b.word()? {
            let len = b.long()? as usize;
            if len > 65536 { return None; }
            let mut lines = from_utf8(b.take(len)?).ok()?.lines();
            let name = lines.next()?.strip_prefix("name: ")?.trim();
            let id = decimal(lines.next()?.strip_prefix("ID: ")?.trim())?;
            let event = events.iter_mut().find(|e| e.kind == 2 && e.config == id)?;
            if event.trace.is_some() || name.len() > 255 { return None; }
            event.name = format!("{system}:{name}");
            let mut fields = Vec::new();
            let mut fmt = None;
            for line in lines {
                let s = line.trim();
                if let Some(decl) = s.strip_prefix("field:") {
                    let field = Field::parse(decl)?;
                    if !field.name.starts_with("common_") { fields.push(field); }
                    if fields.len() > 128 { return None; }
                } else if let Some(p) = s.strip_prefix("print fmt: ") { fmt = Some(p); }
            }
            let parts = compile(&event.name,fmt?,&fields);
            event.trace = Some(Trace { fields, parts });
        }
    }
    for _ in 0..2 { let n = b.word()? as usize; b.take(n)?; }
    let n = b.long()? as usize;
    b.take(n)?;
    b.end()
}
