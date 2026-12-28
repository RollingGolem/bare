// listmount(2) returns stable IDs. One statmount(2) per ID supplies all fields.
use super::*;

struct Header {
    size: u32, options: u32, mask: u64, dev: [u32; 2], flags: u32, kind: u32, unique: u64,
    id: i32, parent: i32, attrs: u64, propagation: u64, root: u32, point: u32, source: u32,
}
impl Header {
    fn read(bytes: &[u8]) -> Option<Self> {
        // Fixed offsets in Linux struct statmount, before the variable string area.
        let b = bytes.first_chunk::<512>()?;
        let word = |i: usize| u32::from_ne_bytes(*b[i..].first_chunk().unwrap());
        let wide = |i: usize| u64::from_ne_bytes(*b[i..].first_chunk().unwrap());
        Some(Self {
            size: word(0), options: word(4), mask: wide(8), dev: [word(16), word(20)], flags: word(32),
            kind: word(36), unique: wide(40), id: word(56) as i32, parent: word(60) as i32,
            attrs: wide(64), propagation: wide(72), root: word(104), point: word(108), source: word(124),
        })
    }
}

pub(crate) struct Record { head: Header, strings: Vec<u8>, vfs: Vec<u8>, options: Vec<u8> }

fn string(strings: &[u8], offset: u32) -> &[u8] {
    let s = strings.get(offset as usize..).unwrap_or_default();
    &s[..rt::memchr(s, 0).unwrap_or(s.len())]
}

impl Record {
    pub(crate) fn mount(&self) -> Mount<'_> {
        let h = &self.head;
        let field = |mask, offset| if h.mask & mask != 0 { string(&self.strings, offset) } else { &[] };
        Mount { id: h.id, parent: h.parent, unique: h.unique, dev: h.dev, propagation: h.propagation, sb_flags: h.flags,
            root: field(8, h.root), point: field(16, h.point), source: field(512, h.source), kind: field(32, h.kind),
            vfs: &self.vfs, options: &self.options, kernel: true, ..Mount::default() }
    }

    fn read(id: u64, buf: &mut Vec<u8>, details: bool) -> Option<Self> {
        let mask = if details { 0x2bb } else { 0x23b };
        loop {
            let rc = sys::statmount(id, mask, buf);
            if rc == 0 { break; }
            if rc != -75 || buf.len() >= 16 << 20 { return None; }
            buf.resize(buf.len() * 2, 0);
        }
        let h = Header::read(buf)?;
        let strings = buf.get(512..h.size as usize)?.to_vec();
        let mut vfs = if h.attrs & 1 == 0 { b"rw" } else { b"ro" }.to_vec();
        for (bit, name) in [(2, b"nosuid".as_slice()), (4, b"nodev"), (8, b"noexec"), (128, b"nodiratime"), (1 << 21, b"nosymfollow")] {
            if h.attrs & bit != 0 { comma(&mut vfs, 0, name); }
        }
        comma(&mut vfs, 0, match h.attrs & 0x70 { 16 => b"noatime", 32 => b"strictatime", _ => b"relatime" });
        let mut options = vec![];
        if h.mask & 128 != 0 {
            options.extend_from_slice(string(&strings, h.options));
            let n = unescape(&mut options).len();
            options.truncate(n);
        }
        if options.is_empty() { options = basic(h.flags); }
        Some(Self { head: h, strings, vfs, options })
    }
}

pub(super) fn basic(flags: u32) -> Vec<u8> {
    let mut options = if flags & 1 == 0 { b"rw" } else { b"ro" }.to_vec();
    for (bit, name) in [(16, b"sync".as_slice()), (128, b"dirsync"), (1 << 25, b"lazytime")] {
        if flags & bit != 0 { comma(&mut options, 0, name); }
    }
    options
}

pub(crate) fn fetch(details: bool) -> Vec<Record> {
    let mut ids = [0u64; 512];
    let mut after = 0;
    let mut buf = vec![0; 4096];
    let mut records = vec![];
    loop {
        let n = sys::listmount(after, &mut ids);
        if n < 0 { die(1, &[b"failed to fetch mount nodes: ", &sys::strerr(-n as i32)]); }
        for &id in &ids[..n as usize] {
            if let Some(mount) = Record::read(id, &mut buf, details) { records.push(mount); }
        }
        if n as usize != ids.len() { return records; }
        after = ids[ids.len()-1];
    }
}
