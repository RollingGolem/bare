use super::*;
use alloc::{collections::BTreeMap, rc::Rc};
use core::cmp::Ordering;
use records::{Tasks,CALLCHAIN,CPU,STACK};

fn record_name(kind: usize) -> Option<&'static str> {
    Some(match kind {
        1 => "MMAP", 2 => "LOST", 3 => "COMM", 4 => "EXIT", 5 => "THROTTLE", 6 => "UNTHROTTLE",
        7 => "FORK", 9 => "SAMPLE", 10 => "MMAP2", 13 => "LOST_SAMPLES", 14 => "SWITCH",
        15 => "SWITCH_CPU_WIDE", 16 => "NAMESPACES", 19 => "CGROUP", 68 => "FINISHED_ROUND",
        69 => "ID_INDEX", 73 => "THREAD_MAP", 74 => "CPU_MAP", 79 => "TIME_CONV", 82 => "FINISHED_INIT",
        _ => return None,
    })
}

fn stats(f: &File, out: &mut String) -> Option<()> {
    let mut count = [0u64;83];
    let mut samples = vec![[0u64;2];f.events.len()];
    f.walk(false, |r| {
        *count.get_mut(r.kind as usize)? += 1;
        let s = &mut samples[r.event];
        if r.kind == 9 { s[0] += 1; }
        if r.kind == 13 { s[1] = s[1].checked_add(r.lost)?; }
        Some(())
    })?;
    let total = count.iter().sum::<u64>();
    writeln!(out,"\nAggregated stats:\n               TOTAL events: {total:10}").ok()?;
    for (i,n) in count.into_iter().enumerate() {
        if n == 0 { continue; }
        let pct = header::scaled(100.0 * n as f64/total as f64,10);
        writeln!(out,"{:>20} events: {n:10}  ({:2}.{}%)",record_name(i)?,pct/10,pct%10).ok()?;
    }
    for (e,counts) in f.events.iter().zip(samples) {
        if counts == [0,0] { continue; }
        writeln!(out,"{} stats:",e.name).ok()?;
        for (kind,n) in [9,13].into_iter().zip(counts) {
            if n != 0 { writeln!(out,"{:>20} events: {n:10}",record_name(kind)?).ok()?; }
        }
    }
    Some(())
}

fn tasks(f: &File, out: &mut String) -> Option<()> {
    let mut tasks = Tasks::default();
    f.walk(true, |r| tasks.update(r,false))?;
    out.push_str("#      pid      tid     ppid  comm\n         0        0       -1 |swapper\n");
    let mut children = BTreeMap::<u32,Vec<u32>>::new();
    for (&tid,t) in &tasks.threads {
        if tid == 0 || tid > i32::MAX as u32 { return None; }
        children.entry(t.parent).or_default().push(tid);
    }
    let mut stack = vec![(u32::MAX,0)];
    while let Some((tid,depth)) = stack.pop() {
        if depth > 64 { return None; }
        if depth > 0 {
            let t = &tasks.threads[&tid];
            writeln!(out,"  {:8} {tid:8} {:8} |{:depth$}{}",t.pid,t.parent as i32,"",t.name).ok()?;
        }
        if let Some(ids) = children.remove(&tid) {
            stack.extend(ids.into_iter().rev().map(|v| (v,depth+1)));
        }
    }
    children.is_empty().then_some(())
}

#[derive(Clone,Copy,PartialEq)]
enum Column { Overhead, Count, Period, Comm, Pid, Dso, Symbol, Addr, Cpu, Ipc, Trace }
use Column::*;

fn columns(o: &Options, trace: bool) -> Option<Vec<Column>> {
    let mut cols = Vec::new();
    if o.fields.is_none() {
        cols.push(Overhead);
        if o.nr { cols.push(Count); }
        if o.period { cols.push(Period); }
    } else if o.nr || o.period || o.sort.is_some() { return None; }
    let mut ipc = false;
    let list = o.fields.or(o.sort).unwrap_or(if trace { "trace" } else { "comm,dso,sym" });
    for (i,key) in list.split(',').enumerate() {
        let c = match key {
            "overhead" if o.fields.is_none() && i == 0 => continue,
            "overhead" if o.fields.is_some() => Overhead,
            "sample" if o.fields.is_some() => Count, "period" if o.fields.is_some() => Period,
            "comm" => Comm, "pid" => Pid, "cpu" => Cpu, "dso" => Dso, "addr" => Addr,
            "sym" => Symbol, "symbol" => { ipc = o.sort.is_some(); Symbol }, "trace" if trace => Trace,
            _ => return None,
        };
        if cols.contains(&c) { return None; }
        cols.push(c);
    }
    if ipc { cols.push(Ipc); }
    Some(cols)
}

#[derive(Default,Eq,PartialEq,Ord,PartialOrd)]
struct Key {
    comm: Option<Rc<str>>, dso: Option<Rc<str>>, pid: u32, cpu: u32, addr: u64, sym: u64, trace: Option<Box<str>>,
}
impl Key {
    fn named(&self) -> &str { self.comm.as_deref().unwrap_or("") }
    fn object(&self) -> &str { self.dso.as_deref().unwrap_or("[unknown]") }
}

#[derive(Default)]
struct Value { period: u64, count: u64, mode: u16 }
#[derive(Default)]
struct Table {
    rows: BTreeMap<Key,Value>, total: u64, samples: usize,
}

impl Table {
    fn add(&mut self, o: &Options, e: &Event, mask: u16, tasks: &mut Tasks, r: &Record) -> Option<()> {
        if !o.in_range(r) { return Some(()); }
        self.samples += 1;
        let mut visible = o.matches(r);
        let has = |col: Column| mask & (1 << col as u8) != 0;
        let mut key = Key::default();
        if visible && (has(Comm) || has(Pid) || !o.comms.is_empty()) {
            let name = tasks.comm(r)?;
            visible = o.matches_comm(name);
            if has(Comm) { key.comm = Some(name.clone()); }
            if has(Pid) { key.pid = r.tid; }
        }
        if visible || !o.relative_pct { self.total = self.total.checked_add(r.period)?; }
        if !visible { return Some(()); }
        if has(Cpu) { key.cpu = if e.sample & CPU != 0 { r.cpu } else { u32::MAX }; }
        if has(Addr) { key.addr = r.ip; }
        if has(Trace) {
            let mut s = String::new();
            e.trace.as_ref()?.format(r.raw,Some(&mut s))?;
            if !s.is_ascii() || s.len() > 256 { return None; }
            key.trace = Some(s.into_boxed_str());
        }
        if has(Dso) || has(Symbol) {
            if !matches!(r.misc & 7,0|2) { return None; }
            let map = tasks.lookup(r.pid,r.ip);
            if let Some(m) = map {
                if !m.supported(has(Symbol)) { return None; }
                if has(Dso) { key.dso = Some(m.short.clone()); }
            }
            if has(Symbol) {
                key.sym = map.map_or(r.ip, |m| r.ip - m.start + m.offset);
            }
        }
        let v = self.rows.entry(key).or_default();
        if v.count == 0 { v.mode = r.misc & 7; }
        else if v.mode != r.misc & 7 && has(Symbol) { return None; }
        v.period += r.period;
        v.count += 1;
        Some(())
    }

    fn print(self, cols: &[Column], o: &Options, tasks: &Tasks, out: &mut String) -> Option<()> {
        if self.samples == 0 { return Some(()); }
        let mut rows: Vec<_> = self.rows.into_iter().collect();
        rows.sort_unstable_by(|(a,x),(b,y)| {
            for col in cols {
                let cmp = match col {
                    Overhead | Period => y.period.cmp(&x.period),
                    Count if o.fields.is_some() => y.count.cmp(&x.count), Count => Ordering::Equal,
                    Comm => a.comm.cmp(&b.comm), Pid => a.pid.cmp(&b.pid), Cpu => a.cpu.cmp(&b.cpu),
                    Dso => a.dso.is_none().cmp(&b.dso.is_none()).then_with(|| a.object().cmp(b.object())),
                    Addr => a.addr.cmp(&b.addr), Trace => a.trace.cmp(&b.trace), Symbol => Ordering::Equal,
                    Ipc => a.sym.cmp(&b.sym),
                };
                if cmp != Ordering::Equal { return cmp; }
            }
            // -n breaks ties after the requested keys, before unresolved IPs.
            if o.nr && x.count != y.count { y.count.cmp(&x.count) } else { a.sym.cmp(&b.sym) }
        });
        let (mut name,mut dso,mut trace) = (7,if o.sep.is_some() { 13 } else { 16 },12);
        for (k,_) in &rows {
            if !k.named().is_ascii() || !k.object().is_ascii() { return None; }
            name = name.max(k.named().len());
            dso = dso.max(k.object().len());
            if self.samples > 1 { trace = trace.max(k.trace.as_deref().unwrap_or("").len()); }
            if cols.contains(&Pid) { name = name.max(tasks.threads.get(&k.pid)?.name.len()); }
        }
        for (k,v) in rows {
            if (v.period as u128)*1_000_000 < (self.total.max(1) as u128)*(o.limit as u128) { continue; }
            for (i,&col) in cols.iter().enumerate() {
                if i != 0 || o.sep.is_none() { out.push_str(o.sep.unwrap_or("  ")); }
                let start = out.len();
                match col {
                    Overhead => {
                        let pct = header::scaled(100.0 * v.period as f64/self.total.max(1) as f64,100);
                        let width = if o.sep.is_some() { out.push(' '); 0 } else { 4 };
                        write!(out,"{:width$}.{:02}%",pct/100,pct%100).ok()?;
                    }
                    Count | Period => {
                        let width = if o.sep.is_some() { 0 } else { 11 };
                        write!(out," {:width$}",if col == Count { v.count } else { v.period }).ok()?;
                    }
                    Comm => write!(out,"{:<name$}",k.named()).ok()?,
                    Pid => write!(out,"{:7}:{:<name$}",k.pid as i32,tasks.threads.get(&k.pid)?.name).ok()?,
                    Cpu => if k.cpu == u32::MAX { out.push_str("-001"); } else { write!(out,"{:03}",k.cpu).ok()?; },
                    Dso => write!(out,"{:<dso$}",k.object()).ok()?,
                    Addr => if k.addr == 0 { out.push_str("0                 "); } else { write!(out,"{:<#18x}",k.addr).ok()?; },
                    Symbol => {
                        out.push_str(if v.mode == 2 { "[.] " } else { "[H] " });
                        if k.sym != 0 { out.push_str("0x"); }
                        write!(out,"{:016x}",k.sym).ok()?;
                        if k.sym == 0 && cols.last() != Some(&Symbol) { out.push_str("  "); }
                    }
                    Ipc => out.push_str("-      -            "),
                    Trace => {
                        let s = k.trace.as_deref()?;
                        let width = if cols.last() == Some(&Trace) { 0 } else { trace };
                        write!(out,"{s:<width$.trace$}").ok()?;
                    }
                }
                if let Some(sep) = o.sep {
                    if i+1 != cols.len() {
                        let width: usize = match col { Overhead => 8, Count | Period => 12, _ => 0 };
                        out.push_str(&"            "[..width.saturating_sub(out.len()-start)]);
                    }
                    if out[start..].contains(sep) {
                        let escaped = out[start..].replace(sep,".");
                        out.truncate(start);
                        out.push_str(&escaped);
                    }
                }
            }
            out.push('\n');
            if out.len() > 8 << 20 { return None; }
        }
        out.push_str("\n\n");
        Some(())
    }
}

pub fn run(f: &File, o: &Options, out: &mut String) -> Option<()> {
    if o.stats { return stats(f,out); }
    if o.tasks { return tasks(f,out); }
    let mut cols = columns(o,f.events.iter().all(|e| e.kind == 2))?;
    if f.events.iter().any(|e| e.sample & 2048 != 0 || e.sample & (CALLCHAIN|STACK) != 0 && !(o.no_graph && o.no_children)) { return None; }
    if o.comms.len() == 1 && cols.contains(&Comm) {
        writeln!(out,"# comm: {}",o.comms[0]).ok()?;
        if cols.iter().any(|c| !matches!(c, Overhead | Count | Period | Comm)) { cols.retain(|&c| c != Comm); }
    }
    let maps = cols.contains(&Dso) || cols.contains(&Symbol);
    let mask = cols.iter().fold(0, |m,&c| m | 1 << c as u8);
    // A histogram commutes until samples cross a task or map change.
    let mut sort = false;
    loop {
        let mut tasks = Tasks::default();
        let mut tables: Vec<_> = f.events.iter().map(|_| Table::default()).collect();
        let mut entries = 0;
        let (mut high,mut change) = (0,0);
        let direct = !sort && f.timed();
        let mut retry = false;
        let result = f.walk(sort, |r| {
            if r.kind != 9 {
                if direct && (matches!(r.kind,3|4|7) || maps && matches!(r.kind,1|10)) {
                    if r.time < high { retry = true; return None; }
                    high = r.time;
                    change = r.time;
                }
                return tasks.update(r,maps);
            }
            if direct {
                if r.time < change { retry = true; return None; }
                high = high.max(r.time);
            }
            let t = &mut tables[r.event];
            let n = t.rows.len();
            t.add(o,&f.events[r.event],mask,&mut tasks,r)?;
            entries += t.rows.len() - n;
            (entries <= 65536).then_some(())
        });
        if retry { sort = true; continue; }
        result?;
        if tables.iter().all(|t| t.samples == 0) { return None; }
        for t in tables { t.print(&cols,o,&tasks,out)?; }
        return Some(());
    }
}
