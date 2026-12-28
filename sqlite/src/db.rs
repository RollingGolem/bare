use bare::{fs::{self, Fd}, prelude::*, rt, sys};
use crate::{absent, value::{varint, Field, Row}};
use core::cell::OnceCell;

const PENDING: usize = 0x40000000;

// SQLite's unix VFS takes a temporary read lock on PENDING_BYTE while
// acquiring the shared range. Closing our only descriptor drops the locks.
fn shared(fd: i32) -> Option<()> {
    let lock = |kind: usize, start, len| {
        let flock = [kind, start, len, 0]; // x86-64 struct flock, SEEK_SET
        (unsafe { rt::call(72, fd as usize, 6, flock.as_ptr() as usize, 0, 0, 0) } == 0).then_some(())
    };
    lock(0, PENDING, 1)?;
    lock(0, PENDING + 2, 510)?;
    lock(2, PENDING, 1)
}

pub struct Database<'a> {
    fd: Fd, path: &'a [u8], stat: sys::Stat, header: [u8; 100], size: usize, pub pages: u32,
}
pub struct Overflow<'a> {
    db: &'a Database<'a>, local: &'a [u8], next: u32, len: usize, data: OnceCell<Option<Vec<u8>>>,
}
fn short(b: &[u8], at: usize) -> usize { u16::from_be_bytes([b[at], b[at+1]]) as usize }
fn long(b: &[u8]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }

impl<'d> Database<'d> {
    pub fn open(path: &'d [u8]) -> Option<Self> {
        if path.is_empty() || matches!(path[0], b'-' | b':') || path.starts_with(b"file:")
            || path.split(|&c| c == b'/').any(|c| c == b"..") { return None; }
        let absolute = if path[0] == b'/' { path.to_vec() } else { [sys::cwd()?.as_slice(), b"/", path].concat() };
        if absolute.len() > 490 || !matches!(sys::statfs(path).ok()?.kind,
            0xef53 | 0x9123683e | 0x58465342 | 0x01021994 | 0x794c7630 | 0xf2f52010) { return None; }
        let root = fs::root(&[b"/"]).ok()?;
        let fd = fs::regular(root.0, &absolute[1..], true).ok()?;
        let stat = fd.stat().ok()?;
        if root.0 < 3 || fd.0 < 3 || stat.nlink != 1 || stat.size < 512 || fs::kind(&stat) != sys::S_IFREG
            || fs::id(&stat) == fs::id(&sys::do_fstat(1)?) { return None; }
        shared(fd.0)?;
        let mut db = Self { fd, path, stat, header: [0; 100], size: 0, pages: 0 };
        db.header = db.snapshot()?;
        let h = &db.header;
        db.size = match short(h, 16) { 1 => 65536, n if n >= 512 && n.is_power_of_two() => n, _ => return None };
        db.pages = long(&h[28..]);
        if &h[..16] != b"SQLite format 3\0" || h[18..24] != [1,1,0,64,32,32]
            || h[24..28] != h[92..96] || db.pages == u32::MAX || db.pages as usize * db.size != stat.size as usize
            || long(&h[32..]) > db.pages || long(&h[36..]) >= db.pages || long(&h[44..]) != 4
            || long(&h[52..]) > db.pages || long(&h[56..]) != 1 || h[72..92] != [0; 20] { return None; }
        Some(db)
    }

    fn snapshot(&self) -> Option<[u8; 100]> {
        for suffix in [&b"-journal"[..], b"-wal", b"-shm"] {
            if !absent(&[self.path, suffix].concat()) { return None; }
        }
        let stamp = |s: &sys::Stat| (fs::id(s), s.nlink, s.size, s.mtime, s.mtimensec, s.ctime, s.ctimensec);
        if stamp(&sys::do_stat(self.path, false)?) != stamp(&self.stat) { return None; }
        let mut header = [0; 100];
        fs::pread(self.fd.0, 0, &mut header).ok()?;
        Some(header)
    }
    pub fn finish(self) -> Option<()> {
        if self.snapshot()? != self.header { return None; }
        self.fd.finish().ok()
    }
    fn read(&self, number: u32, buf: &mut [u8]) -> Option<()> {
        if number == 0 || number > self.pages || number as usize == PENDING / self.size + 1 { return None; }
        fs::pread(self.fd.0, (number as usize - 1) * self.size, buf).ok()
    }
    pub fn page(&self, number: u32, index: bool) -> Option<Page> {
        let mut data = vec![0; self.size];
        self.read(number, &mut data)?;
        let start = if number == 1 { 100 } else { 0 };
        let h = &data[start..];
        if h[0] & !8 != if index { 2 } else { 5 } || h[7] > 60 { return None; }
        let leaf = h[0] & 8 != 0;
        let pointers = start + if leaf { 8 } else { 12 };
        let n = short(h, 3);
        let top = match short(h, 5) { 0 => 65536, t => t };
        let free = short(h, 1);
        if top < pointers + 2*n || top + n*4 > data.len() || free != 0 && (free < top || free+4 > data.len())
            || n == 0 && (!leaf && number != 1 || top != data.len()) { return None; }
        Some(Page { data, pointers, top, n, leaf })
    }

    #[inline(always)]
    pub fn index_payload<'a>(&self, cell: &'a [u8], len: usize, scratch: &'a mut Vec<u8>) -> Option<&'a [u8]> {
        let max = (self.size - 12)*64/255 - 23;
        if len <= max { return cell.get(..len); }
        self.overflow(cell, len, max)?.load(scratch)?;
        Some(scratch)
    }
    #[cold]
    fn overflow<'a>(&'a self, cell: &'a [u8], len: usize, max: usize) -> Option<Overflow<'a>> {
        if len > crate::MAX_BYTES || len > self.stat.size as usize { return None; }
        let min = (self.size - 12)*32/255 - 23;
        let local = min + (len-min) % (self.size-4);
        let local = if local <= max { local } else { min };
        let next = long(cell.get(local..local+4)?);
        if next < 2 || next > self.pages { return None; }
        Some(Overflow { db: self, local: &cell[..local], next, len, data: OnceCell::new() })
    }
    #[inline(always)]
    fn table_row(&self, id: i64, cell: &[u8], len: usize, fields: &mut Vec<Field>, visit: &mut Visitor) -> Option<bool> {
        let overflow;
        let row = if len <= self.size-35 {
            Row::read(id, cell.get(..len)?, fields)?
        } else {
            // Predicates and short projections may need only the first page.
            overflow = self.overflow(cell, len, self.size-35)?;
            let mut header = overflow.local;
            if varint(&mut header)? as usize > overflow.local.len() {
                Row::read(id, overflow.full()?, fields)?
            } else {
                Row::partial(id, overflow.local, len, fields, Some(&overflow))?
            }
        };
        visit(&row)
    }

    pub fn rows(&self, root: u32, bounds: Bounds, visit: &mut Visitor) -> Option<bool> {
        let mut scan = Scan { bounds, visit, remaining: self.pages, last: None, fields: vec![] };
        if bounds.lo > bounds.hi { return Some(true); }
        scan.walk(self, root, 0)
    }

    // COUNT(*) needs cell counts only. Index interior keys are records too.
    pub fn count(&self, root: u32, index: bool) -> Option<i64> {
        if self.pages > 1 << 26 { return None; }
        let mut seen = vec![0u64; self.pages as usize/64 + 1];
        self.count_page(root, index, &mut seen, 0)
    }
    fn count_page(&self, number: u32, index: bool, seen: &mut [u64], depth: usize) -> Option<i64> {
        let bits = seen.get_mut(number as usize/64)?;
        let bit = 1 << (number%64);
        if depth >= 20 || *bits & bit != 0 { return None; }
        *bits |= bit;
        let p = self.page(number, index)?;
        if p.n == 0 && depth != 0 { return None; }
        if p.leaf { return Some(p.n as i64); }
        let mut n = if index { p.n as i64 } else { 0 };
        for i in 0..=p.n { n += self.count_page(p.child(i)?, index, seen, depth+1)?; }
        Some(n)
    }
}

impl Overflow<'_> {
    fn load(&self, scratch: &mut Vec<u8>) -> Option<()> {
        let mut next = self.next;
        let mut pos = self.local.len();
        scratch.resize(self.len, 0);
        scratch[..pos].copy_from_slice(self.local);
        // Reuse the preceding four bytes for each overflow page's link.
        while pos < self.len {
            if next < 2 { return None; }
            let end = self.len.min(pos+self.db.size-4);
            let prev = long(&scratch[pos-4..]);
            self.db.read(next, &mut scratch[pos-4..end])?;
            next = long(&scratch[pos-4..]);
            scratch[pos-4..pos].copy_from_slice(&prev.to_be_bytes());
            pos = end;
        }
        (next == 0).then_some(())
    }
    #[cold]
    pub fn full(&self) -> Option<&[u8]> {
        self.data.get_or_init(|| {
            let mut buf = vec![];
            self.load(&mut buf)?;
            Some(buf)
        }).as_deref()
    }
    #[cold]
    pub fn body(&self, local_len: usize) -> Option<&[u8]> {
        self.full()?.get(self.local.len().checked_sub(local_len)?..)
    }
}

pub struct Page {
    data: Vec<u8>, pointers: usize, top: usize, pub n: usize, pub leaf: bool,
}
impl Page {
    #[inline(always)]
    pub fn cell(&self, i: usize) -> Option<&[u8]> {
        let offset = short(&self.data, self.pointers+2*i);
        if offset < self.top { return None; }
        self.data.get(offset..)
    }
    pub fn child(&self, i: usize) -> Option<u32> {
        let n = if i == self.n { long(&self.data[self.pointers-4..]) } else { long(self.cell(i)?.get(..4)?) };
        (n > 1).then_some(n)
    }
    fn key(&self, i: usize) -> Option<i64> {
        let mut s = self.cell(i)?;
        if self.leaf { varint(&mut s)?; } else { s = s.get(4..)?; }
        Some(varint(&mut s)? as i64)
    }
    fn seek(&self, key: i64) -> Option<usize> {
        let (mut left, mut right) = (0, self.n);
        while left < right {
            let mid = (left+right)/2;
            if self.key(mid)? < key { left = mid+1; } else { right = mid; }
        }
        Some(left)
    }
}

#[derive(Clone, Copy)]
pub struct Bounds { pub lo: i64, pub hi: i64, pub reverse: bool }
pub const ALL: Bounds = Bounds { lo: i64::MIN, hi: i64::MAX, reverse: false };
pub type Visitor<'a> = dyn FnMut(&Row) -> Option<bool> + 'a;
struct Scan<'a> {
    bounds: Bounds, visit: &'a mut Visitor<'a>, remaining: u32, last: Option<i64>, fields: Vec<Field>,
}
impl Scan<'_> {
    fn walk(&mut self, db: &Database, number: u32, depth: usize) -> Option<bool> {
        if depth >= 20 { return None; }
        self.remaining = self.remaining.checked_sub(1)?;
        let p = db.page(number, false)?;
        if p.n == 0 && depth != 0 { return None; }
        let Bounds { lo, hi, reverse } = self.bounds;
        let start = if lo == i64::MIN { 0 } else { p.seek(lo)? };
        let end = if hi == i64::MAX { p.n + !p.leaf as usize }
            else if lo == hi { (start+1).min(p.n + !p.leaf as usize) }
            else if p.leaf { p.seek(hi+1)? } else { p.seek(hi)? + 1 };
        for step in start..end {
            let i = if reverse { end-1-(step-start) } else { step };
            if !p.leaf {
                if !self.walk(db, p.child(i)?, depth+1)? { return Some(false); }
                continue;
            }
            let mut cell = p.cell(i)?;
            let len = varint(&mut cell)? as usize;
            let id = varint(&mut cell)? as i64;
            if id < lo || id > hi { if lo == hi { continue; } return None; }
            if self.last.is_some_and(|prev| if reverse { prev <= id } else { prev >= id }) { return None; }
            self.last = Some(id);
            if !db.table_row(id, cell, len, &mut self.fields, self.visit)? { return Some(false); }
        }
        Some(true)
    }
}

/// Retain the search path across successive rowids from a secondary index.
#[derive(Default)]
pub struct Lookup { path: Vec<(u32, Page)>, fields: Vec<Field> }
impl Lookup {
    pub fn seek(&mut self, db: &Database, mut number: u32, id: i64, visit: &mut Visitor) -> Option<bool> {
        let mut depth = 0;
        let i = loop {
            if depth >= 20 { return None; }
            if self.path.get(depth).is_none_or(|(n, _)| *n != number) {
                self.path.truncate(depth);
                self.path.push((number, db.page(number, false)?));
            }
            let p = &self.path[depth].1;
            let i = p.seek(id)?;
            if p.leaf { if i == p.n { return None; } break i; }
            number = p.child(i)?;
            depth += 1;
        };
        let mut cell = self.path[depth].1.cell(i)?;
        let len = varint(&mut cell)? as usize;
        if varint(&mut cell)? as i64 != id { return None; }
        db.table_row(id, cell, len, &mut self.fields, visit)
    }
}
