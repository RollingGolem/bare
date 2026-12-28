use super::*;
use bare::time;

const FEATURES: &str = "RESERVED TRACING_DATA BUILD_ID HOSTNAME OSRELEASE VERSION ARCH NRCPUS CPUDESC CPUID TOTAL_MEM CMDLINE EVENT_DESC CPU_TOPOLOGY NUMA_TOPOLOGY BRANCH_STACK PMU_MAPPINGS GROUP_DESC AUXTRACE STAT CACHE SAMPLE_TIME MEM_TOPOLOGY CLOCKID DIR_FORMAT BPF_PROG_INFO BPF_BTF COMPRESSED CPU_PMU_CAPS CLOCK_DATA HYBRID_TOPOLOGY PMU_CAPS CPU_DOMAIN_INFO E_MACHINE CLN_SIZE";
const HEADER: usize = 104;

pub struct File {
    pub fd: i32, pub offset: usize, pub size: usize, pub cpus: Option<u32>, pub first: Option<u64>,
    pub events: Vec<Event>, pub ids: Vec<(u64, usize)>,
}

fn read(fd: i32, pos: usize, n: usize) -> Option<Vec<u8>> {
    if n > 8 << 20 { return None; }
    let mut buf = vec![0; n];
    fs::pread(fd, pos, &mut buf).ok()?;
    Some(buf)
}

fn date(out: &mut String, t: i64, fmt: &[u8]) -> Option<()> {
    let mut buf = Vec::new();
    time::strftime(fmt, &time::checked_local(t)?, false, &mut buf);
    out.push_str(from_utf8(&buf).ok()?);
    Some(())
}

// Round the exact binary value like printf, including halfway cases.
pub fn scaled(x: f64, scale: u64) -> u64 {
    let bits = x.to_bits();
    let shift = 1075 - (bits >> 52);
    if shift >= 64 { return 0; }
    let n = ((bits & ((1 << 52) - 1)) | (1 << 52)) * scale;
    let whole = n >> shift;
    let half = 1 << (shift - 1);
    whole + ((n & (2*half-1)) + (whole & 1) > half) as u64
}

impl File {
    pub fn read(fd: i32, st: sys::Stat, o: &Options, out: &mut String) -> Option<Self> {
        let show = o.header && !o.quiet;
        let len = usize::try_from(st.size).ok()?;
        let mut header = [0;HEADER];
        if len < HEADER { return None; }
        fs::pread(fd, 0, &mut header).ok()?;
        let mut h = Bytes(&header);
        if h.take(8)? != b"PERFILE2" || h.long()? != HEADER as u64 { return None; }
        let stride = h.long()? as usize;
        let (attrs, bytes) = (h.long()? as usize,h.long()? as usize);
        let (offset,size) = (h.long()? as usize,h.long()? as usize);
        let end = offset.checked_add(size)?;
        if !(80..=160).contains(&stride) || stride % 8 != 0 || bytes % stride != 0 || !(1..=1024).contains(&(bytes/stride))
            || attrs < HEADER || attrs.checked_add(bytes)? > offset || offset % 8 != 0 || size == 0 || end > len
            || h.long()? != 0 || h.long()? != 0 { return None; }
        let features = h.long()?;
        if features & 1 != 0 || features >> 35 != 0 || h.0.iter().any(|&b| b != 0) { return None; }
        let prefix = read(fd, HEADER, offset - HEADER)?;
        let mut f = Self { fd, offset, size, cpus: None, first: None, events: Vec::new(), ids: Vec::new() };
        let start = attrs - HEADER;
        let mut prev = 0;
        for entry in prefix[start..start+bytes].chunks_exact(stride) {
            let (raw, section) = entry.split_at(stride-16);
            let mut sec = Bytes(section);
            let mut ids = Vec::new();
            let (pos,n) = (sec.long()? as usize, sec.long()? as usize);
            if n != 0 {
                let at = pos.checked_sub(HEADER)?;
                if at < prev || (at|n) % 8 != 0 || at.checked_add(n)? > start || n/8 + f.ids.len() > 65536 { return None; }
                let mut b = Bytes(&prefix[at..at+n]);
                while !b.0.is_empty() {
                    let id = b.long()?;
                    ids.push(id);
                    f.ids.push((id,f.events.len()));
                }
                prev = at+n;
            }
            let e = Event::new(raw, ids)?;
            if let Some(first) = f.events.first() {
                if e.flags & (1<<18) != first.flags & (1<<18) || e.sample & 0x102c6 != first.sample & 0x102c6
                    || e.sample & 0x10000 == 0 && (e.sample & 64 == 0 || e.sample & 15 != first.sample & 15) { return None; }
            }
            f.events.push(e);
        }
        f.ids.sort_unstable();
        if f.ids.windows(2).any(|p| p[0].0 == p[1].0) { return None; }
        if show {
            out.push_str("# ========\n# captured on    : ");
            date(out,st.mtime,b"%a %b %e %T %Y")?;
            writeln!(out,"\n# header version : 1\n# data offset    : {offset}\n# data size      : {size}\n# feat offset    : {end}").ok()?;
        }
        let tail = read(fd, end, len-end)?;
        let table = features.count_ones() as usize * 16;
        let mut sec = Bytes(tail.get(..table)?);
        let mut next = table;
        let mut missing = String::new();
        for (key,name) in FEATURES.split(' ').enumerate().skip(1) {
            if features >> key & 1 == 0 {
                if show { missing.push_str(name); missing.push(' '); }
                continue;
            }
            let (pos,n) = (sec.long()? as usize, sec.long()? as usize);
            if pos != end + next { return None; }
            let data = tail[next..].get(..n)?;
            next += n;
            f.feature(key, name, Bytes(data), show, o.info, out)?;
            if out.len() > 8 << 20 { return None; }
        }
        if next != tail.len() { return None; }
        for e in &mut f.events {
            if e.kind == 2 && e.trace.is_none() { return None; }
            e.set_name()?;
        }
        if show { writeln!(out,"# missing features: {missing}\n# ========\n#").ok()?; }
        Some(f)
    }

    fn feature(&mut self, key: usize, name: &str, mut b: Bytes, show: bool, info: bool, out: &mut String) -> Option<()> {
        match key {
            1 => return trace::read(b, &mut self.events),
            2 => while !b.0.is_empty() {
                if b.word()? != 67 { return None; }
                let misc = b.short()?;
                let n = b.short()? as usize;
                let mut build = Bytes(b.take(n.checked_sub(8)?)?);
                build.take(24)?; // pid and build id
                let size = build.word()? as u8;
                if misc & !0x8007 != 0 || misc & 0x8000 != 0 && !(1..=20).contains(&size) { return None; }
                build.cstr()?;
            }
            3..=6 | 8 | 9 => {
                let label = ["hostname","os release","perf version","arch","","cpudesc","cpuid"][key-3];
                let value = b.string()?;
                if key == 6 && value != "x86_64" { return None; }
                if show { writeln!(out,"# {label} : {value}").ok()?; }
            }
            7 => {
                let (count,online) = (b.word()?,b.word()?);
                if count > 4096 || online > count { return None; }
                if count > 0 { self.cpus = Some(count); }
                if show { writeln!(out,"# nrcpus online : {online}\n# nrcpus avail : {}",self.cpus.unwrap_or(4096)).ok()?; }
            }
            10 => { let n = b.long()?; if show { writeln!(out,"# total memory : {n} kB").ok()?; } }
            11 => {
                if show { out.push_str("# cmdline : "); }
                for _ in 0..b.word()? {
                    let arg = b.string()?;
                    if show { out.push_str(arg); out.push(' '); }
                }
                if show { out.push('\n'); }
            }
            12 => {
                if b.word()? as usize != self.events.len() { return None; }
                let n = b.word()? as usize;
                if !(64..=144).contains(&n) { return None; }
                for e in &mut self.events {
                    if n < e.attr[4] as usize || b.take(n)? != &e.attr[..n] || b.word()? as usize != e.ids.len() { return None; }
                    let value = b.string()?;
                    if value.is_empty() || value.len() > 512 { return None; }
                    e.name = value.to_owned();
                    if show { write!(out,"# event : name = {value}, , ").ok()?; }
                    for (j,&id) in e.ids.iter().enumerate() {
                        if b.long()? != id { return None; }
                        if show { write!(out,"{}{id}",if j == 0 { "id = { " } else { ", " }).ok()?; }
                    }
                    if show {
                        if !e.ids.is_empty() { out.push_str(" }, "); }
                        e.describe(out, " = ")?;
                        out.push('\n');
                    }
                }
            }
            13 | 14 | 20 | 22 | 30 | 32 => {
                topology(key, &mut b, self.cpus.unwrap_or(0) as usize, show && info, out)?;
                if show && !info { writeln!(out,"# {name} info available, use -I to display").ok()?; }
            }
            15 => if show { out.push_str("# contains samples with branch stack\n"); },
            16 => {
                if show { out.push_str("# pmu mappings: "); }
                for i in 0..b.word()? {
                    let (n,s) = (b.word()?,b.string()?);
                    if show { write!(out,"{}{s} = {n}",if i == 0 { "" } else { ", " }).ok()?; }
                }
                if show { out.push('\n'); }
            }
            17 => {
                let mut end = 0;
                for _ in 0..b.word()? {
                    let group = b.string()?;
                    let (start,n) = (b.word()? as usize,b.word()? as usize);
                    if n < 2 || start < end || start+n > self.events.len() { return None; }
                    end = start+n;
                    for ev in &mut self.events[start..end] { ev.set_name()?; }
                    self.events[start].group = Some((group.to_owned(),n));
                    if show { out.push_str("# group: "); self.group(out,start); out.push('\n'); }
                }
            }
            21 => {
                let (first,last) = (b.long()?,b.long()?);
                let duration = last.checked_sub(first)?;
                self.first = (first != 0).then_some(first);
                if show {
                    for (label,t) in [("first",first),("last",last)] {
                        writeln!(out,"# time of {label} sample : {}.{:06}",t/1_000_000_000,t/1000%1_000_000).ok()?;
                    }
                    let us = scaled(duration as f64/1e6,1000);
                    writeln!(out,"# sample duration : {:6}.{:03} ms",us/1000,us%1000).ok()?;
                }
            }
            23 => { let n = b.long()?.checked_mul(1000)?; if show { writeln!(out,"# clockid frequency: {n} MHz").ok()?; } }
            28 | 31 => {
                let count = if key == 28 { 1 } else { b.word()? };
                for _ in 0..count {
                    let mut caps = String::new();
                    for i in 0..b.word()? {
                        let (k,v) = (b.string()?,b.string()?);
                        if show { write!(caps,"{}{k}={v}",if i == 0 { "" } else { ", " }).ok()?; }
                    }
                    let pmu = if key == 28 { "cpu" } else { b.string()? };
                    if show { writeln!(out,"# {pmu} pmu capabilities: {caps}").ok()?; }
                }
            }
            29 => {
                if b.word()? != 1 { return None; }
                let (id,t,n) = (b.word()?,b.long()?,b.long()?);
                let clock = match id { 0 => "realtime", 1 => "monotonic", 4 => "monotonic_raw", 7 => "boottime", 11 => "tai", _ => return None };
                if show {
                    write!(out,"# clockid: {clock} ({id})\n# reference time: ").ok()?;
                    let (sec,us) = (t/1_000_000_000,t/1000%1_000_000);
                    date(out,sec as i64,b"%F %T")?;
                    writeln!(out,".{us:06} = {sec}.{us:06} (TOD) = {}.{:09} ({clock})",n/1_000_000_000,n%1_000_000_000).ok()?;
                }
            }
            33 => {
                let (machine,flags) = (b.word()?,b.word()?);
                if machine != 62 { return None; }
                if show { writeln!(out,"# e_machine : {machine}\n#   e_flags : {flags}").ok()?; }
            }
            34 => { let n = b.word()?; if show { writeln!(out,"# cacheline size: {n}").ok()?; } }
            _ => return None,
        }
        b.end()
    }
}

fn topology(key: usize, b: &mut Bytes, cpus: usize, show: bool, out: &mut String) -> Option<()> {
    match key {
        13 => {
            let siblings = |b: &mut Bytes, kind: &str, out: &mut String| {
                let n = b.word()?;
                if n > 4096 { return None; }
                for _ in 0..n {
                    let list = b.string()?;
                    if show { writeln!(out,"# sibling {kind:7} : {list}").ok()?; }
                }
                Some(n)
            };
            siblings(b,"sockets",out)?;
            let mut threads = String::new();
            siblings(b,"threads",&mut threads)?;
            if b.0.is_empty() {
                if show { out.push_str(&threads); out.push_str("# Core ID and Socket ID information is not available\n"); }
                return Some(());
            }
            let mut ids = Bytes(b.take(cpus*8)?);
            let dies = !b.0.is_empty() && siblings(b,"dies",out)? != 0;
            let mut die_ids = Bytes(b.take(if b.0.is_empty() && !dies { 0 } else { cpus*4 })?);
            if show {
                out.push_str(&threads);
                for cpu in 0..cpus {
                    let (core,socket) = (ids.word()? as i32,ids.word()? as i32);
                    write!(out,"# CPU {cpu}: Core ID {core}, ").ok()?;
                    if dies { write!(out,"Die ID {}, ",die_ids.word()? as i32).ok()?; }
                    writeln!(out,"Socket ID {socket}").ok()?;
                }
            }
        }
        14 => for _ in 0..b.word()? {
            let (id,total,free,list) = (b.word()?,b.long()?,b.long()?,b.string()?);
            if show {
                writeln!(out,"# node{id} meminfo  : total = {total} kB, free = {free} kB\n# node{id} cpu list : {list}").ok()?;
            }
        },
        20 => {
            if b.word()? != 1 { return None; }
            if show { out.push_str("# CPU cache info:\n"); }
            for _ in 0..b.word()? {
                let level = b.word()?;
                b.take(12)?;
                let (kind,size,cpus) = (b.string()?,b.string()?,b.string()?);
                if show { writeln!(out,"#  L{level} {kind:14}{size:>10} [{cpus}]").ok()?; }
            }
        }
        22 => {
            if b.long()? != 1 { return None; }
            let (block,nodes) = (b.long()?,b.long()?);
            if block == 0 || nodes > 4096 { return None; }
            if show { writeln!(out,"# memory nodes (nr {nodes}, block size {block:#x}):").ok()?; }
            for _ in 0..nodes {
                let id = b.long()?;
                b.long()?;
                let bits = b.long()?;
                if bits > 1 << 26 { return None; }
                let mask = b.take(bits.div_ceil(64) as usize * 8)?;
                if show { memory(out,id,block,mask)?; }
            }
        }
        30 => {
            if show { out.push_str("# hybrid cpu system:\n"); }
            for _ in 0..b.word()? {
                let (name,list) = (b.string()?,b.string()?);
                if show { writeln!(out,"# {name} cpu list : {list}").ok()?; }
            }
        }
        32 => {
            let (version,max) = (b.word()?,b.word()?);
            if show { writeln!(out,"# schedstat version\t: {version}\n# Maximum sched domains\t: {max}").ok()?; }
            let mut seen = vec![false;cpus];
            for _ in 0..cpus {
                let cpu = b.word()?;
                let v = seen.get_mut(cpu as usize)?;
                if *v { return None; }
                *v = true;
                let n = b.word()?;
                if n > max { return None; }
                if show { writeln!(out,"# cpu\t\t: {cpu}\n# nr_domains\t: {n}").ok()?; }
                for _ in 0..n {
                    let (id,map,list) = (b.word()?,b.string()?,b.string()?);
                    if id >= max || out.len() > 8 << 20 { return None; }
                    if show { writeln!(out,"# Domain\t\t: {id}\n# Domain cpu map   : {map}\n# Domain cpu list  : {list}").ok()?; }
                }
            }
        }
        _ => return None,
    }
    Some(())
}

fn memory(out: &mut String, id: u64, block: u64, mask: &[u8]) -> Option<()> {
    let mut size = block.checked_mul(mask.iter().map(|v| v.count_ones() as u64).sum())?;
    if size == 0 || mask.len() > 8192 { return None; }
    let mut unit = 'B';
    for c in ['K','M','G'] {
        if size <= 1024 || size % 1024 != 0 { break; }
        size /= 1024;
        unit = c;
    }
    write!(out,"# {id:4} [{size}{unit}]: ").ok()?;
    let mut sep = "";
    let mut bits = (0..mask.len()*8).filter(|i| mask[i/8] >> (i%8) & 1 != 0).peekable();
    while let Some(start) = bits.next() {
        let mut end = start;
        while bits.next_if_eq(&(end+1)).is_some() { end += 1; }
        write!(out,"{sep}{start}").ok()?;
        if end != start { write!(out,"-{end}").ok()?; }
        sep = ",";
        if out.len() > 8 << 20 { return None; }
    }
    out.push('\n');
    Some(())
}
