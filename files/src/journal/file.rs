// https://systemd.io/JOURNAL_FILE_FORMAT/ — compact, keyed journals with a tail entry offset.
use super::*;
use alloc::borrow::Cow;
use bare::fs::{Fd, pread};
use sys::Stat;

const HEADER: usize = 272;
const PAGE: usize = 4096;
const PAGES: usize = 32;
const CACHE_BITS: u32 = 9;
const FIELD_MAX: usize = 1 << 20;
const DATA: u8 = 1;
const ENTRY: u8 = 3;
const DATA_HASH_TABLE: u8 = 4;
const FIELD_HASH_TABLE: u8 = 5;
const ENTRY_ARRAY: u8 = 6;

fn word(s: &[u8], i: usize) -> usize { u32::from_le_bytes(s[i..i+4].try_into().unwrap()) as usize }
fn long(s: &[u8], i: usize) -> usize { usize::from_le_bytes(s[i..i+8].try_into().unwrap()) }
fn uuid(s: &[u8], i: usize) -> u128 { u128::from_be_bytes(s[i..i+16].try_into().unwrap()) }

fn read_id(root: &Fd, path: &[u8], boot: bool) -> Option<u128> {
    let f = fs::regular(root.0, path, true).ok()?;
    let mut buf = [0; 40];
    let n = usize::try_from(unsafe { sys::read(f.0, buf.as_mut_ptr(), buf.len()) }).ok()?;
    let s = buf[..n].strip_suffix(b"\n")?;
    let value = if boot {
        if s.len() != 36 { return None; }
        for i in [23,18,13,8] {
            if buf[i] != b'-' { return None; }
            buf.copy_within(i+1..36, i);
        }
        id(&buf[..32])?
    } else { id(s)? };
    (value != 0).then_some(value)
}
pub(super) fn current_boot() -> Option<u128> {
    read_id(&fs::root(&[b"/"]).ok()?, b"proc/sys/kernel/random/boot_id", true)
}

// systemd also opens the system journal for accounts below the local UID boundary.
fn regular_user(root: &Fd, uid: u32) -> Option<()> {
    if !(1000..60000).contains(&uid) { return None; }
    let file = match fs::regular(root.0, b"etc/login.defs", true) {
        Ok(f) => f,
        Err(sys::ENOENT) => return Some(()),
        _ => return None,
    };
    let len = usize::try_from(file.stat().ok()?.size).ok()?;
    if len > 1 << 20 { return None; }
    let mut defs = vec![0; len];
    pread(file.0, 0, &mut defs).ok()?;
    for line in defs.split(|&c| c == b'\n') {
        if let Some(value) = line.trim_ascii_start().strip_prefix(b"SYS_UID_MAX") {
            if number(value.trim_ascii())? >= u64::from(uid) { return None; }
        }
    }
    Some(())
}

fn same(a: &Stat, b: &Stat) -> bool {
    fs::id(a) == fs::id(b) && a.mode == b.mode && a.size == b.size && a.nlink == b.nlink && a.blocks == b.blocks &&
        (a.mtime, a.mtimensec, a.ctime, a.ctimensec) == (b.mtime, b.mtimensec, b.ctime, b.ctimensec)
}

pub(super) struct Journal {
    root: Fd, machine: u128, dirs: Vec<(Vec<u8>, Option<Stat>)>,
    pub files: Vec<File>, pub persistent: bool,
}
impl Journal {
    pub fn open(q: &Query) -> Option<Self> {
        let root = fs::root(&[b"/"]).ok()?;
        if q.user_only() { regular_user(&root, q.uid)?; }
        let machine = read_id(&root, b"etc/machine-id", false)?;
        let mut j = Self { root, machine, dirs: vec![], files: vec![], persistent: false };
        j.scan(q, b"run/log/journal", false, true)?;
        j.scan(q, b"var/log/journal", true, true)?;
        if j.files.is_empty() { return None; }
        for f in &mut j.files { f.header(machine)?; }
        Some(j)
    }
    fn scan(&mut self, q: &Query, path: &[u8], persistent: bool, top: bool) -> Option<()> {
        let dir = match self.root.source_dir(path, 0) {
            Ok(d) => d,
            Err(sys::ENOENT) if top => { self.dirs.push((path.to_vec(), None)); return Some(()); }
            _ => return None,
        };
        let st = dir.stat().ok()?;
        if st.mode & 0o022 != 0 || self.dirs.len() >= 128 { return None; }
        self.dirs.push((path.to_vec(), Some(st)));
        for (_, kind, z) in sys::entries(&dir.entries(128 << 10)?) {
            let name = z.strip_suffix(&[0])?;
            if let Some(base) = name.strip_suffix(b".journal").or_else(|| name.strip_suffix(b".journal~")) {
                if !q.wants(base.split(|&c| c == b'@').next()?) { continue; }
                if kind != 8 || self.files.len() >= 256 { return None; }
                // No symlinks, devices or ACL emulation. Open as the caller, through this directory.
                let fd = fs::regular(dir.0, name, true).ok()?;
                let link = [b"/proc/self/fd/", digits(fd.0 as u64, &mut [0; 20])].concat();
                let actual = bare::path::readlink(&link).ok()?;
                if actual != [b"/", path, b"/", name].concat() { return None; }
                let stat = fd.stat().ok()?;
                if stat.nlink != 1 || stat.mode & 0o022 != 0 || stat.uid != 0 && stat.mode & 0o200 != 0
                    || !(HEADER as i64..=u32::MAX as i64).contains(&stat.size) { return None; }
                self.persistent |= persistent;
                self.files.push(File { fd, stat, h: [0; HEADER], slots: vec![], shared: vec![] });
            } else if top && !name.contains(&b'.') && matches!(kind, 0 | 4 | 10) {
                if let Some(mid) = id(name) {
                    if !persistent || mid == self.machine {
                        if kind != 4 { return None; }
                        self.scan(q, &[path, b"/", name].concat(), persistent, false)?;
                    }
                } else if matches!(name.len(), 36 | 45) { return None; }
            }
        }
        Some(())
    }
    pub fn unchanged(&self) -> Option<()> {
        for f in &self.files {
            let mut h = [0; HEADER];
            pread(f.fd.0, 0, &mut h).ok()?;
            if h != f.h || !same(&f.stat, &f.fd.stat().ok()?) { return None; }
        }
        for (path, expected) in &self.dirs {
            match (self.root.source_dir(path, fs::PATH), expected) {
                (Ok(d), Some(st)) if same(st, &d.stat().ok()?) => (),
                (Err(sys::ENOENT), None) => (),
                _ => return None,
            }
        }
        Some(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Entry {
    pub pos: usize, pub size: usize, pub seq: usize, pub realtime: u64, pub mono: u64,
    pub boot: u128, pub xor: usize,
}

pub(super) struct File {
    fd: Fd, pub stat: Stat, h: [u8; HEADER],
    slots: Vec<(usize, Vec<u8>)>,
    shared: Vec<(usize, Field, Vec<u8>)>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Field { Message, Host, Tag, Comm, Pid, SyslogPid, Source, #[default] Other }

impl File {
    fn header(&mut self, machine: u128) -> Option<()> {
        let h = &mut self.h;
        pread(self.fd.0, 0, h).ok()?;
        let (end, tail, objects, n) = (self.stat.size as usize, long(h, 136), long(h, 144), long(h, 152));
        let (array, last, used, entry) = (long(h, 176), word(h, 256), word(h, 260), long(h, 264));
        if &h[..8] != b"LPKSHHRH" || !matches!(word(h, 8), 2 | 3 | 7) || !matches!(word(h, 12), 20 | 28)
            || h[16] > 2 || uuid(h, 24) == 0 || uuid(h, 40) != machine || uuid(h, 72) == 0
            || long(h, 88) != HEADER || long(h, 96) != end - HEADER || tail > end - 16
            || objects > (end - HEADER)/16 || n > objects || n > end/72
            || [208,216,224,232].iter().any(|&i| long(h, i) > objects)
            || [tail, array, last, entry].iter().any(|&at| at != 0 && !valid(at, tail))
            || array > last || (array == 0) != (n == 0) || (last == 0) != (used == 0)
            || (entry == 0) != (n == 0) || used > n || last + 24 + used*4 > end { return None; }
        if n == 0 && (uuid(h, 56) != 0 || long(h, 184) | long(h, 192) | long(h, 200) != 0) { return None; }
        for (i, kind) in [(104, DATA_HASH_TABLE), (120, FIELD_HASH_TABLE)] {
            let (at, len) = (long(&self.h, i).checked_sub(16)?, long(&self.h, i+8));
            if len == 0 || len % 16 != 0 || long(self.object(at, kind, 16)?, 8)-16 != len { return None; }
        }
        if n > 0 {
            if used == 0 { return None; }
            let first = word(self.object(array, ENTRY_ARRAY, 28)?, 24);
            let a = self.entry(first)?;
            let b = self.entry(entry)?;
            if a.seq != long(&self.h, 168) || a.realtime != self.first() || b.seq != long(&self.h, 160)
                || b.realtime != self.last() || b.boot != self.boot() || b.mono != self.mono() { return None; }
            if a.boot != b.boot && self.boot_span(b.boot)?.1.pos != entry { return None; }
        }
        Some(())
    }
    pub fn seq_id(&self) -> u128 { uuid(&self.h, 72) }
    pub fn first(&self) -> u64 { long(&self.h, 184) as u64 }
    pub fn last(&self) -> u64 { long(&self.h, 192) as u64 }
    pub fn boot(&self) -> u128 { uuid(&self.h, 56) }
    pub fn mono(&self) -> u64 { long(&self.h, 200) as u64 }
    fn tail(&self) -> usize { long(&self.h, 136) }

    // Keep small reads local without mapping a file that can be truncated under us.
    fn bytes(&mut self, at: usize, n: usize) -> Option<&[u8]> {
        let base = at & !(PAGE-1);
        let start = at - base;
        if self.slots.is_empty() { self.slots.resize_with(PAGES, Default::default); }
        let (offset, buf) = &mut self.slots[base / PAGE % PAGES];
        if *offset != base || buf.len() < start + n {
            let avail = (self.stat.size as usize).checked_sub(base)?;
            if start + n > avail { return None; }
            *offset = base;
            buf.resize(PAGE.max(start+n).min(avail), 0);
            pread(self.fd.0, base, buf).ok()?;
        }
        Some(&buf[start..start+n])
    }
    fn object(&mut self, at: usize, kind: u8, min: usize) -> Option<&[u8]> {
        if !valid(at, self.tail()) { return None; }
        let end = self.stat.size as usize;
        let zstd = word(&self.h, 12) & 8 != 0;
        let o = self.bytes(at, min)?;
        if o[0] != kind || o[1] != 0 && !(kind == DATA && zstd && o[1] == 4)
            || !(min..=end - at).contains(&long(o, 8)) { return None; }
        Some(o)
    }
    pub fn entry(&mut self, pos: usize) -> Option<Entry> {
        let e = self.object(pos, ENTRY, 64)?;
        let (size, seq, realtime, mono, boot) = (long(e, 8), long(e, 16), long(e, 24) as u64, long(e, 32) as u64, uuid(e, 40));
        if !(68..=64+4*1024).contains(&size) || size % 4 != 0 || seq == 0 || boot == 0
            || !(1..1 << 55).contains(&realtime) || mono >= 1 << 55 { return None; }
        let xor = long(e, 56);
        if !(long(&self.h, 168)..=long(&self.h, 160)).contains(&seq)
            || !(self.first()..=self.last()).contains(&realtime)
            || boot == self.boot() && mono > self.mono() { return None; }
        Some(Entry { pos, size, seq, realtime, mono, boot, xor })
    }
    fn data(&mut self, at: usize) -> Option<&[u8]> {
        let end = self.tail();
        let n = long(&self.h, 152);
        let d = self.object(at, DATA, 72)?;
        if !(73..=72+FIELD_MAX).contains(&long(d, 8)) || !(1..=n).contains(&long(d, 56))
            || !valid(long(d, 40), end) || long(d, 40) <= at
            || long(d, 24) != 0 && (!valid(long(d, 24), end) || long(d, 24) <= at)
            || long(d, 32) != 0 && (!valid(long(d, 32), end) || long(d, 32) >= at)
            || long(d, 48) != 0 && !valid(long(d, 48), end) { return None; }
        Some(d)
    }
    fn payload(&mut self, at: usize) -> Option<(bool, Cow<'_, [u8]>)> {
        let d = self.data(at)?;
        let (compressed, size, shared) = (d[1] != 0, long(d, 8) - 72, long(d, 56) > 1);
        let bytes = if size <= PAGE {
            Cow::Borrowed(self.bytes(at+72, size)?)
        } else {
            let mut b = vec![0; size];
            pread(self.fd.0, at+72, &mut b).ok()?;
            Cow::Owned(b)
        };
        Some((shared, if compressed { Cow::Owned(zstd::from_slice(&bytes, FIELD_MAX)?) } else { bytes }))
    }
    pub fn fields(&mut self, e: &Entry, mut visit: impl FnMut(Field, &[u8]) -> Option<()>) -> Option<()> {
        if self.shared.is_empty() { self.shared.resize_with(1 << CACHE_BITS, Default::default); }
        let mut items = [0; 4*1024];
        let offsets = &mut items[..e.size-64];
        offsets.copy_from_slice(self.bytes(e.pos+64, offsets.len())?);
        let mut prev = 0;
        for b in offsets.as_chunks::<4>().0 {
            let at = u32::from_le_bytes(*b) as usize;
            if at <= prev || at >= e.pos { return None; }
            prev = at;
            // Repeated metadata often lives many megabytes behind the current entry.
            let slot = ((at as u32).wrapping_mul(0x9e3779b9) >> (32-CACHE_BITS)) as usize;
            let (pos, field, bytes) = &self.shared[slot];
            if *pos == at {
                if *field != Field::Other { visit(*field, bytes)?; }
            } else {
                let (shared, p) = self.payload(at)?;
                let k = sys::find_byte(&p, b'=')?;
                let field = match &p[..k] {
                    b"MESSAGE" => Field::Message, b"_HOSTNAME" => Field::Host,
                    b"SYSLOG_IDENTIFIER" => Field::Tag, b"_COMM" => Field::Comm,
                    b"_PID" => Field::Pid, b"SYSLOG_PID" => Field::SyslogPid,
                    b"_SOURCE_REALTIME_TIMESTAMP" => Field::Source, _ => Field::Other,
                };
                let bytes = if field == Field::Other { &[] } else { &p[k+1..] };
                if field != Field::Other { visit(field, bytes)?; }
                if shared && bytes.len() <= 256 {
                    let row = (at, field, bytes.to_vec());
                    self.shared[slot] = row;
                }
            }
        }
        Some(())
    }
}
fn valid(at: usize, tail: usize) -> bool { at >= HEADER && at <= tail && at % 8 == 0 }

// Entry arrays grow geometrically. Keep only their extents and seek in place.
struct Part { at: usize, first: usize, end: usize }
#[derive(Default)]
pub(super) struct Chain { parts: Vec<Part>, lo: usize, hi: usize }
impl File {
    pub fn entries(&mut self) -> Option<Chain> {
        let tail = (word(&self.h, 256), word(&self.h, 260));
        let a = self.chain(long(&self.h, 176), long(&self.h, 152), 0, tail)?;
        if a.hi > 0 && a.bounds(self)?.1.pos != long(&self.h, 264) { return None; }
        Some(a)
    }
    pub fn boot_span(&mut self, boot: u128) -> Option<(Entry, Entry)> {
        let a = self.lookup(&[b"_BOOT_ID=".as_slice(), &hex(boot)].concat())?;
        let (first, last) = a.bounds(self)?;
        (first.boot == boot && last.boot == boot).then_some((first, last))
    }
    fn chain(&mut self, mut at: usize, n: usize, inline: usize, tail: (usize, usize)) -> Option<Chain> {
        let mut parts = vec![];
        let mut first = 0;
        let mut last = (0,0);
        if inline > 0 {
            parts.push(Part { at: inline, first, end: 1 });
            first = 1;
        }
        while first < n {
            if parts.len() == 128 { return None; }
            let a = self.object(at, ENTRY_ARRAY, 24)?;
            let (size, next) = (long(a, 8), long(a, 16));
            if size < 28 || size % 4 != 0 || next != 0 && next <= at { return None; }
            let end = n.min(first + (size - 24)/4);
            last = (at, end-first);
            parts.push(Part { at: at+24, first, end });
            first = end;
            at = next;
        }
        if at != 0 || last != tail { return None; }
        Some(Chain { parts, lo: 0, hi: n })
    }
    // The format specifies SipHash-2-4, keyed by the file ID.
    #[allow(deprecated)]
    pub fn lookup(&mut self, field: &[u8]) -> Option<Chain> {
        use core::hash::{Hasher, SipHasher};
        let mut hash = SipHasher::new_with_keys(long(&self.h, 24) as u64, long(&self.h, 32) as u64);
        hash.write(field);
        let h = hash.finish() as usize;
        let slot = long(&self.h, 104) + h % (long(&self.h, 112) / 16) * 16;
        let b = self.bytes(slot, 16)?;
        let (mut at, last) = (long(b, 0), long(b, 8));
        if at == 0 { return (last == 0).then(Chain::default); }
        if !valid(last, self.tail()) || last < at { return None; }
        for _ in 0..128 {
            let d = self.data(at)?;
            let (next, array, n, matches) = (long(d, 24), long(d, 48), long(d, 56), long(d, 16) == h);
            let tail = (word(d, 64), word(d, 68));
            if next > last || (next == 0) != (at == last) { return None; }
            if matches && self.payload(at)?.1.as_ref() == field { return self.chain(array, n, at+40, tail); }
            if next == 0 { return Some(Chain::default()); }
            at = next;
        }
        None
    }
}
impl Part {
    fn read(&self, f: &mut File, i: usize) -> Option<usize> {
        let at = word(f.bytes(self.at + (i - self.first)*4, 4)?, 0);
        valid(at, f.tail()).then_some(at)
    }
}
impl Chain {
    pub fn len(&self) -> usize { self.hi - self.lo }
    // sd-journal tests array boundaries when seeking. A damaged boundary can
    // hide later entries, even for a query close to the tail.
    fn bounds(&self, f: &mut File) -> Option<(Entry, Entry)> {
        let (mut first, mut last) = (None, None::<Entry>);
        for part in &self.parts {
            let mut i = part.first;
            loop {
                let pos = part.read(f, i)?;
                let e = f.entry(pos)?;
                if last.is_some_and(|p| p.pos > pos || p.seq > e.seq || p.realtime > e.realtime
                    || p.boot == e.boot && p.mono > e.mono) { return None; }
                first.get_or_insert(e);
                last = Some(e);
                if i == part.end-1 { break; }
                i = part.end-1;
            }
        }
        Some((first?, last?))
    }
    fn get(&self, f: &mut File, i: usize) -> Option<usize> {
        let a = self.parts.get(self.parts.partition_point(|p| p.end <= i))?;
        a.read(f, i)
    }
    fn partition(&self, f: &mut File, mut before: impl FnMut(&mut File, usize) -> Option<bool>) -> Option<usize> {
        let (mut lo, mut hi) = (self.lo, self.hi);
        while lo < hi {
            let m = (lo + hi)/2;
            let p = self.get(f, m)?;
            if before(f, p)? { lo = m+1; } else { hi = m; }
        }
        Some(lo)
    }
    pub fn range(&mut self, f: &mut File, since: u64, until: u64) -> Option<()> {
        if since > f.first() { self.lo = self.partition(f, |f, p| Some(f.entry(p)?.realtime < since))?; }
        if until < f.last() { self.hi = self.partition(f, |f, p| Some(f.entry(p)?.realtime <= until))?; }
        Some(())
    }
    // Zero is the end sentinel in either direction.
    pub fn seek(&mut self, f: &mut File, target: usize, back: bool) -> Option<usize> {
        let before = |p| if back { p > target } else { p < target };
        let (mut skip, mut n) = (0, self.len());
        while skip < n {
            // Start at the cursor, then double the search window for sparse intersections.
            let i = ((skip+n)/2).min((skip*2).saturating_sub(1));
            let p = self.get(f, if back { self.hi-1-i } else { self.lo+i })?;
            if before(p) {
                skip = i+1;
            } else if i == skip {
                if back { self.hi -= i; } else { self.lo += i; }
                return Some(p);
            } else { n = i; }
        }
        if back { self.hi -= skip; } else { self.lo += skip; }
        if self.lo == self.hi { return Some(0); }
        self.get(f, if back { self.hi-1 } else { self.lo })
    }
}
