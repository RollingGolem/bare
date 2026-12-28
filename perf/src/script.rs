use super::*;
use records::{Tasks,ADDR,CALLCHAIN,CPU,IP,PERIOD,RAW,STACK,TID,TIME};

const COMM: u64 = 1<<25;
const PID: u64 = 1<<26;
const EVENT: u64 = 1<<27;
const TRACE: u64 = 1<<28;
const SYM: u64 = 1<<29;
const DSO: u64 = 1<<30;
const DSOFF: u64 = 1<<31;
const SYMOFF: u64 = 1<<32;
const MISC: u64 = 1<<33;
const BRANCH: u64 = 1<<34;

pub struct Script {
    fields: Vec<u64>, width: usize, staged: Option<String>,
}

pub fn prepare(f: &File, o: &Options, err: &mut String) -> Option<Script> {
    let (mut add, mut remove) = (0,0);
    let mut target = None;
    let mut replace = false;
    if let Some(s) = o.fields {
        let list = if let Some((t,fields)) = s.split_once(':') {
            target = Some(match t { "hw" => 0, "sw" => 1, "trace" => 2, "raw" => 4, _ => return None });
            fields
        } else if !s.is_empty() { s } else { return None };
        replace = !list.starts_with(['+','-']);
        for part in list.split(',').filter(|_| !list.is_empty()) {
            let name = part.strip_prefix(['+','-']).unwrap_or(part);
            if replace != (name == part) { return None; }
            let bit = match name {
                "comm" => COMM, "pid" => PID, "tid" => TID, "time" => TIME, "cpu" => CPU,
                "event" => EVENT, "ip" => IP, "addr" => ADDR, "period" => PERIOD, "misc" => MISC,
                "sym" => SYM, "dso" => DSO, "dsoff" => DSOFF, "symoff" => SYMOFF,
                "trace" if target.is_none_or(|k| k == 2) => TRACE,
                _ => return None,
            };
            if bit & (add|remove) != 0 { return None; }
            if part.starts_with('-') { remove |= bit; } else { add |= bit; }
        }
        if target.is_none() && (add|remove) & TRACE != 0 {
            let mut warning = String::new();
            for name in ["hardware","software","hardware-cache","raw","breakpoint","unknown","unknown"] {
                writeln!(warning,"'trace' not valid for {name} events. Ignoring.").ok()?;
            }
            err.insert_str(0,&warning);
        }
    }
    let mut script = Script { fields: Vec::new(), width: 0, staged: None };
    for e in &f.events {
        let mut fields = COMM | EVENT | e.sample & (TID|TIME|CPU);
        fields |= if e.kind == 2 { TRACE } else { PERIOD | SYM | SYMOFF | DSO | e.sample & IP };
        if e.kind == 4 { fields |= e.sample & ADDR; }
        if target.is_none_or(|t| t == e.kind) {
            fields = if replace { add } else { fields & !remove | add };
        }
        if e.kind != 2 { fields &= !TRACE; }
        if e.kind == 0 && matches!(e.config, 4|5) && e.period == 1 && e.sample & ADDR != 0
            && (o.fields.is_none() || fields & ADDR != 0) { fields = fields & !ADDR | BRANCH; }
        let dummy = e.kind == 1 && e.config == 9 && f.events.len() > 1;
        if !dummy && (fields & SYMOFF != 0 && fields & SYM == 0
            || fields & SYM != 0 && e.sample & (IP|ADDR) == 0
            || fields & PID != 0 && e.sample & TID == 0
            || fields & (IP|TID|TIME|CPU|ADDR) & !e.sample != 0
            || fields & TRACE != 0 && e.sample & RAW == 0) { return None; }
        if fields & IP != 0 && !o.no_graph {
            if e.sample & STACK != 0 { return None; }
            fields |= e.sample & CALLCHAIN;
            if fields & CALLCHAIN != 0 && fields & BRANCH != 0 { return None; }
        }
        script.width = script.width.max(e.name.len());
        script.fields.push(fields);
    }
    if replace && add == 0 && !f.events.iter().any(|e| Some(e.kind) == target && !(e.kind == 1 && e.config == 9)) {
        return None;
    }
    script.staged = script.walk(f,o,false)?;
    Some(script)
}

fn prefix(out: &mut String, fields: u64, r: &Record, comm: &str, t: u64, ns: bool) -> Option<()> {
    if fields & COMM != 0 {
        if fields & CALLCHAIN == 0 { out.push_str(&"                "[comm.len().min(16)..]); }
        out.push_str(comm);
        out.push(' ');
    }
    let (pid,tid) = r.source.unwrap_or((r.pid,r.tid));
    if fields & (PID|TID) != 0 {
        let id = if fields & PID != 0 { pid } else { tid };
        if id > i32::MAX as u32 || tid > i32::MAX as u32 { return None; }
        number(out,id as u64,7,false);
        if fields & (PID|TID) == PID|TID {
            out.push('/');
            let start = out.len();
            number(out,tid as u64,0,false);
            out.push_str(&"       "[(out.len()-start).min(7)..]);
        }
        out.push(' ');
    }
    if fields & CPU != 0 { out.push('['); number(out,r.cpu as u64,3,true); out.push_str("] "); }
    if fields & MISC != 0 {
        let mode = match (r.kind,r.misc & 7,r.misc & 8192) {
            (3,0,8192) => "E", (_,0,0) => "", (_,1,0) => "K", (_,2,0) => "U",
            _ => return None,
        };
        write!(out,"{mode:5} ").ok()?;
    }
    if fields & TIME != 0 {
        number(out,t/1_000_000_000,5,false);
        out.push('.');
        if ns { number(out,t%1_000_000_000,9,true); }
        else { number(out,t/1000%1_000_000,6,true); }
        out.push_str(": ");
    }
    Some(())
}

fn number(out: &mut String, n: u64, width: usize, zero: bool) {
    let mut buf = [0;20];
    let d = bare::num::digits(n,&mut buf);
    let pad = if zero { "0000000000" } else { "          " };
    out.push_str(&pad[..width.saturating_sub(d.len())]);
    out.push_str(from_utf8(d).unwrap());
}

fn hex(out: &mut String, mut n: u64) {
    let mut buf = [b' ';16];
    for b in buf.iter_mut().rev() {
        *b = b"0123456789abcdef"[(n & 15) as usize];
        n >>= 4;
        if n == 0 { break; }
    }
    out.push_str(from_utf8(&buf).unwrap());
}

fn address(tasks: &Tasks, r: &Record, fields: u64, ip: u64, out: &mut String, print: bool) -> Option<()> {
    let map = if fields & (SYM|DSO|DSOFF) != 0 {
        if !matches!(r.misc & 7,0|2) { return None; }
        let m = tasks.lookup(r.pid,ip);
        if m.is_some_and(|v| !v.supported(fields & SYM != 0)) { return None; }
        m
    } else { None };
    if !print { return Some(()); }
    hex(out,ip);
    if fields & SYM != 0 { out.push_str(" [unknown]"); }
    if fields & (DSO|DSOFF) != 0 {
        out.push_str(" (");
        if let Some(m) = map {
            out.push_str(&m.name);
            if fields & DSOFF != 0 { write!(out,"+0x{:x}",ip - m.start + m.offset).ok()?; }
        } else { out.push_str("[unknown]"); }
        out.push(')');
    }
    Some(())
}

fn sideband(r: &Record, out: &mut String) -> Option<()> {
    let (p,t) = (r.pid,r.tid);
    out.push_str("PERF_RECORD_");
    match r.kind {
        3 => write!(out,"COMM{}: {}:{p}/{t}",if r.misc & 8192 != 0 { " exec" } else { "" },r.name).ok()?,
        4 | 7 => write!(out,"{}({p}:{t}):({}:{})",if r.kind == 7 { "FORK" } else { "EXIT" },r.ppid,r.ptid).ok()?,
        1 | 10 => {
            if r.misc & 7 != 2 || r.misc & 0x7000 != 0 { return None; }
            let m = r.mapping.as_ref()?;
            write!(out,"MMAP{} {p}/{t}: [{:#x}({:#x}) @ ",if r.kind == 10 { "2" } else { "" },m.start,m.len).ok()?;
            if m.offset == 0 { out.push('0'); } else { write!(out,"{:#x}",m.offset).ok()?; }
            if r.kind == 1 { out.push_str("]: x "); }
            else {
                let mut b = Bytes(m.detail);
                write!(out," {:02x}:{:02x} {} {}]: ",b.word()?,b.word()?,b.long()?,b.long()?).ok()?;
                let (prot,flags) = (b.word()?,b.word()?);
                for (mask,letter) in [(1,'r'),(2,'w'),(4,'x')] { out.push(if prot & mask != 0 { letter } else { '-' }); }
                out.push(if flags & 1 != 0 { 's' } else { 'p' });
                out.push(' ');
            }
            out.push_str(r.name);
        }
        _ => return None,
    }
    Some(())
}

impl Script {
    pub fn print(self, f: &File, o: &Options) -> Option<()> {
        if let Some(s) = self.staged { cli::write(s.as_bytes()); }
        else { self.walk(f,o,true)?; }
        Some(())
    }

    // Stage short traces. For long ones validate the rest before replaying in bounded chunks.
    fn walk(&self, f: &File, o: &Options, emit: bool) -> Option<Option<String>> {
        let maps = self.fields.iter().any(|&v| v & (IP|BRANCH) != 0 && v & (SYM|DSO|DSOFF) != 0);
        let mut tasks = Tasks::default();
        let mut previous = 0;
        let mut print = true;
        let mut out = String::new();
        f.walk(true, |r| {
            let fields = self.fields[r.event];
            if matches!(r.kind,2|13) { return None; }
            if r.kind != 9 && r.kind != 4 { tasks.update(r,maps)?; }
            if r.kind == 9 {
                if fields == 0 || !o.matches(r) || !o.in_range(r) { return Some(()); }
                let comm = if fields & COMM != 0 || !o.comms.is_empty() { &**tasks.comm(r)? } else { "" };
                if !o.matches_comm(comm) { return Some(()); }
                let e = &f.events[r.event];
                if e.kind == 1 && e.config == 9 && f.events.len() > 1 { return None; }
                if print {
                    let mut time = r.time;
                    if o.relative || o.delta {
                        if previous != 0 { time = time.wrapping_sub(previous); } else { time = 0; }
                        if previous == 0 || o.delta { previous = r.time; }
                    }
                    prefix(&mut out,fields,r,comm,time,o.ns)?;
                    if fields & PERIOD != 0 { number(&mut out,r.period,10,false); out.push(' '); }
                    if fields & EVENT != 0 {
                        for _ in e.name.len()..self.width { out.push(' '); }
                        out.push_str(&e.name);
                        out.push_str(": ");
                    }
                }
                if fields & TRACE != 0 { e.trace.as_ref()?.format(r.raw,print.then_some(&mut out))?; }
                if fields & ADDR != 0 && print { hex(&mut out,r.addr); }
                if fields & CALLCHAIN != 0 {
                    let mut chain = Bytes(r.chain);
                    if print { out.push('\n'); }
                    while !chain.0.is_empty() {
                        let ip = chain.long()?;
                        if ip == (-512i64) as u64 { continue; }
                        if ip >= (-4095i64) as u64 { return None; }
                        if print { out.push('\t'); }
                        address(&tasks,r,fields,ip,&mut out,print)?;
                        if print { out.push('\n'); }
                    }
                } else if fields & IP != 0 {
                    if print { out.push(' '); }
                    address(&tasks,r,fields,r.ip,&mut out,print)?;
                }
                if fields & BRANCH != 0 {
                    if print { out.push_str(" => "); }
                    address(&tasks,r,fields,r.addr,&mut out,print)?;
                }
            } else {
                let show = o.show_tasks && matches!(r.kind,3|4|7) || o.show_mmap && matches!(r.kind,1|10);
                if show {
                    prefix(&mut out,fields,r,tasks.comm(r)?,r.time,o.ns)?;
                    sideband(r,&mut out)?;
                }
                if r.kind == 4 { tasks.update(r,maps)?; }
                if !show { return Some(()); }
            }
            out.push('\n');
            if !print || out.len() >= 128 << 10 {
                if emit { cli::write(out.as_bytes()); }
                print = emit;
                out.clear();
            }
            Some(())
        })?;
        if emit { cli::write(out.as_bytes()); }
        Some(print.then_some(out))
    }
}
