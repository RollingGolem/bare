use super::*;
use alloc::{collections::BTreeMap, rc::Rc};

pub const IP: u64 = 1;
pub const TID: u64 = 2;
pub const TIME: u64 = 4;
pub const ADDR: u64 = 8;
pub const CALLCHAIN: u64 = 32;
pub const CPU: u64 = 128;
pub const PERIOD: u64 = 256;
pub const RAW: u64 = 1024;
pub const STACK: u64 = 8192;
const IDENTIFIER: u64 = 65536;
const TRAILER: u64 = TID | TIME | 64 | 512 | CPU | IDENTIFIER;

#[derive(Default)]
pub struct Record<'a> {
    pub kind: u32, pub misc: u16, pub event: usize, pub time: u64, pub cpu: u32,
    pub pid: u32, pub tid: u32, pub ppid: u32, pub ptid: u32, pub source: Option<(u32,u32)>,
    pub ip: u64, pub period: u64, pub addr: u64, pub chain: &'a [u8], pub raw: &'a [u8],
    pub name: &'a str, pub mapping: Option<Mapping<'a>>, pub lost: u64,
}

pub struct Mapping<'a> {
    pub start: u64, pub len: u64, pub offset: u64, pub detail: &'a [u8],
}

impl File {
    fn event(&self, id: u64) -> Option<usize> {
        if id == 0 || self.events.len() == 1 { return Some(0); }
        Some(self.ids[self.ids.binary_search_by_key(&id, |p| p.0).ok()?].1)
    }

    fn record<'a>(&self, data: &'a [u8]) -> Option<Record<'a>> {
        let mut b = Bytes(data);
        let (kind,misc) = (b.word()?,b.short()?);
        b.short()?;
        let mut r = Record { kind, misc, ..Record::default() };
        let first = &self.events[0];
        if kind == 9 {
            let s = first.sample;
            if self.events.len() != 1 {
                let pos = if s & IDENTIFIER != 0 { 0 } else { (s & 15).count_ones() as usize * 8 };
                r.event = self.event(Bytes(b.0.get(pos..)?).long()?)?;
            }
            let e = &self.events[r.event];
            let s = e.sample;
            if s & IDENTIFIER != 0 { b.long()?; }
            if s & IP != 0 { r.ip = b.long()?; }
            if s & TID != 0 { r.pid = b.word()?; r.tid = b.word()?; }
            else { r.pid = u32::MAX; r.tid = u32::MAX; }
            if s & TID != 0 && (r.pid | r.tid) > i32::MAX as u32 || misc & !0x4007 != 0 || misc & 7 > 2 { return None; }
            if s & TIME != 0 { r.time = b.long()?; }
            if s & ADDR != 0 { r.addr = b.long()?; }
            if s & 64 != 0 { b.long()?; }
            if s & 512 != 0 { b.long()?; }
            if s & CPU != 0 { r.cpu = b.long()?.try_into().ok()?; }
            r.period = if s & PERIOD != 0 { b.long()? } else { e.period };
            if s & 16 != 0 { return None; } // PERF_SAMPLE_READ can synthesize more samples.
            if s & CALLCHAIN != 0 { r.chain = array(&mut b,8)?; }
            if s & RAW != 0 {
                let n = b.word()? as usize;
                r.raw = b.take(n)?;
                if e.kind == 2 && Bytes(r.raw).short()? as u64 != e.config { return None; }
            }
            if s & !(0x107ff) != 0 { sample_tail(e, &mut b)?; }
        } else {
            if kind < 64 && first.flags & (1<<18) != 0 {
                let s = first.sample & TRAILER;
                let n = b.0.len().checked_sub(s.count_ones() as usize * 8)?;
                let mut t = Bytes(&b.0[n..]);
                b = Bytes(&b.0[..n]);
                if s & TID != 0 { r.source = Some((t.word()?,t.word()?)); }
                if s & TIME != 0 { r.time = t.long()?; }
                if s & 64 != 0 { r.event = self.event(t.long()?)?; }
                if s & 512 != 0 { t.long()?; }
                if s & CPU != 0 { r.cpu = t.long()?.try_into().ok()?; }
                if s & IDENTIFIER != 0 { r.event = self.event(t.long()?)?; }
            }
            match kind {
                1 | 3 | 10 => {
                    r.pid = b.word()?;
                    r.tid = b.word()?;
                    if kind != 3 {
                        let (start,len,offset) = (b.long()?,b.long()?,b.long()?);
                        let detail = b.take(if kind == 10 { 32 } else { 0 })?;
                        if len == 0 || start.checked_add(len).is_none() { return None; }
                        r.mapping = Some(Mapping { start, len, offset, detail });
                    }
                    r.name = b.cstr()?;
                    if r.name.is_empty() || r.name.len() > if kind == 3 { 64 } else { 4096 } { return None; }
                    b = Bytes(&[]);
                }
                2 => { b.take(16)?; }
                4 | 7 => {
                    r.pid = b.word()?; r.ppid = b.word()?; r.tid = b.word()?; r.ptid = b.word()?;
                    b.long()?;
                }
                5 | 6 => { b.take(24)?; }
                13 => r.lost = b.long()?,
                14 | 68 | 82 => (),
                15 => { b.take(8)?; }
                16 => { b.take(8)?; if array(&mut b,16)?.len() != 7*16 { return None; } }
                19 => { b.long()?; b.cstr()?; b = Bytes(&[]); }
                69 => {
                    let n = b.long()? as usize;
                    if n > 2048 || b.0.len() != n*32 && b.0.len() != n*48 { return None; }
                    b = Bytes(&[]);
                }
                73 => { array(&mut b,24)?; }
                74 => cpu_map(&mut b)?,
                79 if matches!(b.0.len(),24|48) => b = Bytes(&[]),
                _ => return None,
            }
        }
        b.end()?;
        if r.cpu >= self.cpus.unwrap_or(4096) { return None; }
        Some(r)
    }

    pub fn timed(&self) -> bool {
        let first = &self.events[0];
        first.flags & (1<<18) != 0 && first.sample & TIME != 0
    }

    pub fn walk(&self, ordered: bool, mut visit: impl FnMut(&Record) -> Option<()>) -> Option<()> {
        let first = &self.events[0];
        let ordered = ordered && self.timed();
        let same = self.events.iter().all(|e| (e.sample ^ first.sample) & IP == 0);
        let time_pos = 8 + (first.sample & (IDENTIFIER|IP|TID)).count_ones() as usize * 8;
        let mut queue = Queue::default();
        let mut buf = vec![0;self.size.min(128 << 10)];
        let mut at = 0;
        while at < self.size {
            let n = (self.size - at).min(buf.len());
            fs::pread(self.fd, self.offset+at, &mut buf[..n]).ok()?;
            let mut chunk = &buf[..n];
            let start = at;
            while chunk.len() >= 8 {
                let size = u16::from_le_bytes([chunk[6],chunk[7]]) as usize;
                if size < 8 || size % 8 != 0 { return None; }
                let Some((raw,rest)) = chunk.split_at_checked(size) else { break };
                // Queued samples only need a sort key until their round is complete.
                let time = if ordered && same && raw[..4] == 9u32.to_le_bytes() {
                    Bytes(raw.get(time_pos..)?).long()?
                } else { 0 };
                if time != 0 { queue.push(time,raw)?; }
                else {
                    let r = self.record(raw)?;
                    if ordered && r.time != 0 { queue.push(r.time,raw)?; }
                    else {
                        visit(&r)?;
                        if ordered && r.kind == 68 { queue.round(self,false,&mut visit)?; }
                    }
                }
                at += size;
                chunk = rest;
            }
            if at == start { return None; }
        }
        queue.round(self,true,&mut visit)
    }
}

fn array<'a>(b: &mut Bytes<'a>, width: usize) -> Option<&'a [u8]> {
    let n = b.long()? as usize;
    b.take(n.checked_mul(width)?)
}

fn cpu_map(b: &mut Bytes) -> Option<()> {
    match b.short()? {
        0 => { let n = b.short()? as usize; b.take(n*2)?; }
        1 => {
            let n = b.short()? as usize;
            let word = b.short()? as usize;
            if word == 8 { b.word()?; } else if word != 4 { return None; }
            b.take(n*word)?;
        }
        2 => { b.take(6)?; }
        _ => return None,
    }
    if b.0.len() > 7 { return None; }
    b.0 = &[];
    Some(())
}

fn regs(b: &mut Bytes, mask: u64) -> Option<()> {
    match b.long()? {
        0 => (),
        1 | 2 => { b.take(mask.count_ones() as usize * 8)?; }
        _ => return None,
    }
    Some(())
}

fn sample_tail(e: &Event, b: &mut Bytes) -> Option<()> {
    let s = e.sample;
    if s & 2048 != 0 {
        let flags = e.long(72);
        let count = b.long()? as usize;
        if flags & (1<<17) != 0 { b.long()?; }
        b.take(count.checked_mul(if flags & (1<<19) != 0 { 32 } else { 24 })?)?;
    }
    if s & 4096 != 0 { regs(b,e.long(80))?; }
    if s & STACK != 0 {
        let n = array(b,1)?.len();
        if n != 0 && b.long()? > n as u64 { return None; }
    }
    if s & ((1<<14) | (1<<24)) != 0 { b.long()?; }
    if s & (1<<15) != 0 { b.long()?; }
    if s & (1<<17) != 0 { b.long()?; }
    if s & (1<<18) != 0 { regs(b,e.long(96))?; }
    b.take((s & 0xe80000).count_ones() as usize * 8)?;
    if s & (1<<20) != 0 { array(b,1)?; }
    Some(())
}

// FINISHED_ROUND makes the previous round's high timestamp safe to print.
#[derive(Default)]
struct Queue {
    bytes: Vec<u8>, order: Vec<(u64, usize)>, high: u64, watermark: u64, last: u64,
}
impl Queue {
    fn push(&mut self, time: u64, raw: &[u8]) -> Option<()> {
        if time < self.last || self.bytes.len()+raw.len() > 16 << 20 || self.order.len() == 1 << 19 { return None; }
        self.order.push((time,self.bytes.len()));
        self.bytes.extend_from_slice(raw);
        self.high = self.high.max(time);
        Some(())
    }

    fn round(&mut self, f: &File, done: bool, visit: &mut dyn FnMut(&Record) -> Option<()>) -> Option<()> {
        let until = if done { u64::MAX } else { self.watermark };
        self.watermark = self.high;
        if until == 0 || self.order.is_empty() { return Some(()); }
        let mut n = 0;
        for i in 0..self.order.len() {
            if self.order[i].0 <= until {
                if i != n { self.order.swap(n,i); }
                n += 1;
            }
        }
        self.order[..n].sort_unstable();
        for &(t,i) in &self.order[..n] {
            let b = &self.bytes[i..];
            let len = u16::from_le_bytes([b[6],b[7]]) as usize;
            visit(&f.record(&b[..len])?)?;
            self.last = t;
        }
        if n == self.order.len() { self.bytes.clear(); self.order.clear(); }
        else if n != 0 {
            self.order.drain(..n);
            let start = self.order.iter().map(|e| e.1).min()?;
            self.bytes.drain(..start);
            for (_,i) in &mut self.order { *i -= start; }
        }
        Some(())
    }
}

pub struct Task {
    pub pid: u32, pub parent: u32, pub name: Rc<str>, named: bool, exited: bool,
}
#[derive(Clone)]
pub struct Map {
    pub name: Rc<str>, pub short: Rc<str>, pub start: u64, end: u64, pub offset: u64,
}
#[derive(Default)]
pub struct Tasks {
    pub threads: BTreeMap<u32,Task>, maps: BTreeMap<u32,BTreeMap<u64,Map>>, map_count: usize, names: usize,
}
impl Tasks {
    fn thread(&mut self, pid: u32, tid: u32) -> Option<&mut Task> {
        if self.threads.len() >= 65536 { return None; }
        let t = self.threads.entry(tid).or_insert_with(|| Task {
            pid, parent: u32::MAX, named: tid == 0, exited: false,
            name: if tid == 0 { "swapper".into() } else { format!(":{}",tid as i32).into() },
        });
        if t.pid != pid || t.exited { return None; }
        Some(t)
    }

    pub fn comm(&mut self, r: &Record) -> Option<&Rc<str>> { Some(&self.thread(r.pid,r.tid)?.name) }

    pub fn lookup(&self, pid: u32, ip: u64) -> Option<&Map> {
        let (_,m) = self.maps.get(&pid)?.range(..=ip).next_back()?;
        (ip < m.end).then_some(m)
    }

    pub fn update(&mut self, r: &Record, maps: bool) -> Option<()> {
        match r.kind {
            3 => {
                let t = self.thread(r.pid,r.tid)?;
                t.name = r.name.into();
                t.named = true;
                if r.misc & 8192 != 0 {
                    if let Some(old) = self.maps.remove(&r.pid) { self.map_count -= old.len(); }
                }
            }
            4 => self.thread(r.pid,r.tid)?.exited = true,
            7 => {
                let parent = self.thread(r.ppid,r.ptid)?;
                let name = parent.named.then(|| parent.name.clone());
                let child = self.thread(r.pid,r.tid)?;
                child.parent = r.ptid;
                if let Some(name) = name { child.name = name; child.named = true; }
                if maps && r.pid != r.ppid {
                    if let Some(old) = self.maps.get(&r.ppid) {
                        self.map_count += old.len();
                        if self.map_count > 65536 { return None; }
                        if self.maps.insert(r.pid,old.clone()).is_some() { return None; }
                    }
                }
            }
            1 | 10 if maps && r.misc & 7 == 2 && r.misc & 8192 == 0 => {
                let m = r.mapping.as_ref()?;
                let end = m.start + m.len;
                let space = self.maps.entry(r.pid).or_default();
                if space.range(..end).next_back().is_some_and(|(_,old)| old.end > m.start) { return None; }
                self.map_count += 1;
                self.names += r.name.len();
                if self.map_count > 65536 || self.names > 8 << 20 || m.offset.checked_add(m.len).is_none() { return None; }
                let name: Rc<str> = r.name.into();
                let short = r.name.rsplit_once('/').map_or_else(|| name.clone(),|(_,s)| s.into());
                space.insert(m.start, Map { name, short, start: m.start, end, offset: m.offset });
            }
            _ => (),
        }
        Some(())
    }
}

impl Map {
    // Never open a path from a capture, including JIT maps and the build-id cache.
    pub fn supported(&self, symbols: bool) -> bool {
        !matches!(&*self.name, "[stack]" | "[vdso]" | "[heap]" | "//anon" | "[vsyscall]")
            && (self.name.starts_with('[') && self.name.ends_with(']') || !symbols && self.name.starts_with('/'))
    }
}
