use super::*;

pub(super) struct Archive {
    pub file: Fd, pub name: Vec<u8>, pub len: usize, pub count: usize, pub comment: Vec<u8>,
    start: usize, dir: Vec<u8>,
}

fn printable(s: &[u8]) -> bool {
    !s.iter().any(u8::is_ascii_control) && (s.is_ascii() || locale::cur(0).utf8 && core::str::from_utf8(s).is_ok())
}
fn comment(s: &[u8]) -> bool { s.iter().all(|b| matches!(b, b' '..=b'~' | b'\n' | b'\r' | b'\t')) }

impl Archive {
    pub fn open(path: &[u8]) -> Option<Self> {
        let mut name = path.to_vec();
        let mut st = sys::do_stat(path, true);
        if st.is_none() && sys::errno() == sys::ENOENT {
            name.extend(b".zip");
            st = sys::do_stat(&name, true);
            if st.is_none() && sys::errno() == sys::ENOENT {
                name.truncate(path.len()); name.extend(b".ZIP");
                st = sys::do_stat(&name, true);
            }
        }
        let (file, st) = fs::checked_regular(&name, &st?).ok()?;
        let len = st.size as usize;
        let mut end = [0; 22];
        fs::pread(file.0, len.checked_sub(22)?, &mut end).ok()?;
        let mut note = Vec::new();
        let sig = b"PK\x05\x06";
        if !end.starts_with(sig) || word(&end, 20) != 0 {
            let n = len.min(65535 + 22);
            let mut tail = vec![0; n];
            fs::pread(file.0, len - n, &mut tail).ok()?;
            let i = tail.windows(4).rposition(|b| b == sig)?;
            end.copy_from_slice(tail.get(i..i + 22)?);
            note.extend_from_slice(&tail[i + 22..]);
            if note.len() != word(&end, 20) || !comment(&note) { return None; }
        }
        let (count, size, start) = (word(&end, 10), long(&end, 12) as usize, long(&end, 16) as usize);
        if long(&end, 4) != 0 || word(&end, 8) != count || count == 65535 || size > 16 << 20
            || count * 46 > size || start + size + 22 + note.len() != len { return None; }
        let mut dir = vec![0; size];
        fs::pread(file.0, start, &mut dir).ok()?;
        Some(Self { file, name, len, count, comment: note, start, dir })
    }
    pub fn select(&self, opts: &mut Options, r: &mut Reader) -> Option<Vec<Entry<'_>>> {
        let mut dir = &self.dir[..];
        let mut files = Vec::with_capacity(if opts.all() { self.count } else { 0 });
        let data = !matches!(opts.action, List | Verbose | Info | Comment);
        let mut next = 0;
        for _ in 0..self.count {
            let mut e = Entry::parse(&mut dir)?;
            if data && e.local() < next { return None; }
            if !opts.selected(e.name()) { continue; }
            if data { next = e.check_local(r, self.start)?; }
            files.push(e);
        }
        dir.is_empty().then_some(files)
    }
}

#[derive(Default)]
struct Extra { mtime: Option<u32>, atime: Option<u32>, wide: Option<(u64, u64)> }
fn extra(mut data: &[u8], local: bool) -> Option<Extra> {
    let mut x = Extra::default();
    while !data.is_empty() {
        let h = data.get(..4)?;
        let n = word(h, 2);
        let field = data.get(4..4 + n)?;
        match word(h, 0) {
            0x5455 if n >= 5 && field[0] & 1 != 0 => {
                x.mtime = Some(long(field, 1));
                if local && field[0] & 2 != 0 {
                    x.atime = Some(long(field.get(..9)?, 5));
                }
                if x.mtime.max(x.atime)? > i32::MAX as u32 { return None; }
            }
            1 if local && n == 16 => {
                x.wide = Some((u64::from_le_bytes(field[..8].try_into().ok()?), u64::from_le_bytes(field[8..].try_into().ok()?)));
            }
            0x7875 | 0x7855 | 0xcafe | 0x000a | 0xd935 | 0xffff => {}
            _ => return None,
        }
        data = &data[4 + n..];
    }
    Some(x)
}

pub(super) struct Entry<'a> {
    h: &'a [u8], start: usize, mtime: Option<u32>, atime: Option<u32>,
    cache: Option<u32>, pub actual: u32,
}
impl<'a> Entry<'a> {
    fn parse(data: &mut &'a [u8]) -> Option<Self> {
        let h = data.get(..46)?;
        if !h.starts_with(b"PK\x01\x02") || word(h, 8) & !0x80e != 0 || word(h, 34) != 0
            || !matches!(word(h, 10), 0 | 8) || !matches!(h[5], 0 | 3 | 10 | 19) || word(h, 6) > 45 { return None; }
        let (n, x, c) = (word(h, 28), word(h, 30), word(h, 32));
        let len = 46 + n + x + c;
        let h = data.get(..len)?;
        *data = &data[len..];
        let x = extra(&h[46 + n..46 + n + x], false)?;
        let e = Self { h, start: 0, mtime: x.mtime, atime: None, cache: None, actual: 0 };
        if n == 0 || n > 1023 || !printable(e.name()) || !comment(e.comment()) || !e.name().is_ascii() && e.flags() & 0x800 == 0 && h[5] != 3
            || e.size() == u32::MAX as usize || e.packed() == u32::MAX as usize
            || !e.deflated() && e.size() != e.packed() { return None; }
        Some(e)
    }
    fn check_local(&mut self, r: &mut Reader, end: usize) -> Option<usize> {
        r.seek(self.local(), end);
        let h = r.take(30)?;
        if !h.starts_with(b"PK\x03\x04") || h[4..14] != self.h[6..16] || word(h, 26) != self.name().len() { return None; }
        let (crc, packed, size, n) = (long(h, 14), long(h, 18), long(h, 22), word(h, 28));
        if r.take(self.name().len())? != self.name() { return None; }
        let x = extra(r.take(n)?, true)?;
        self.mtime = x.mtime;
        self.atime = x.atime;
        self.start = r.pos;
        let stop = self.start + self.packed();
        if stop > end { return None; }
        if self.flags() & 8 != 0 {
            if x.wide.is_some() { return None; }
            r.seek(stop, end);
            if r.chunk(0, 4)?.starts_with(b"PK\x07\x08") { r.take(4)?; }
            if r.take(12)? != &self.h[16..28] { return None; }
            return Some(r.pos);
        }
        if crc != self.crc() { return None; }
        if let Some((s, p)) = x.wide {
            if (s, p) != (self.size() as u64, self.packed() as u64) || (size, packed) != (u32::MAX, u32::MAX) { return None; }
        } else if (size as usize, packed as usize) != (self.size(), self.packed()) { return None; }
        Some(stop)
    }
    pub fn name(&self) -> &'a [u8] { &self.h[46..46 + word(self.h, 28)] }
    pub fn comment(&self) -> &'a [u8] { &self.h[self.h.len() - word(self.h, 32)..] }
    pub fn flags(&self) -> usize { word(self.h, 8) }
    pub fn deflated(&self) -> bool { self.h[10] == 8 }
    pub fn label(&self) -> Arg { if self.deflated() { b"  inflating: " } else { b" extracting: " } }
    pub fn size(&self) -> usize { long(self.h, 24) as usize }
    pub fn packed(&self) -> usize { long(self.h, 20) as usize }
    pub fn crc(&self) -> u32 { long(self.h, 16) }
    pub fn mode(&self) -> u32 { word(self.h, 40) as u32 }
    // On FAT a Unix extension is recognized only if the owner's bits agree with DOS.
    pub fn unix(&self) -> bool {
        let dos = 6 - ((self.attr() as u32 & 1) << 1) + ((self.attr() as u32 >> 4) & 1);
        self.system() != 0 || self.mode() >> 6 & 7 == dos
    }
    pub fn permissions(&self) -> Option<u32> {
        (matches!(self.system(), 0 | 3) && self.unix()).then_some(self.mode() & 0o777)
    }
    pub fn attr(&self) -> u8 { self.h[38] }
    pub fn system(&self) -> u8 { self.h[5] }
    pub fn version(&self) -> u8 { self.h[4] }
    pub fn text(&self) -> bool { self.h[36] & 1 != 0 }
    pub fn extended(&self) -> bool { word(self.h, 30) != 0 }
    fn local(&self) -> usize { long(self.h, 42) as usize }
    pub fn date(&self) -> [usize; 6] {
        if let Some(t) = self.mtime {
            let d = time::local(t as i64);
            [d.year + 1900, d.mon + 1, d.mday, d.hour, d.min, d.sec].map(|x| x as usize)
        } else {
            let (d, t) = (word(self.h, 14), word(self.h, 12));
            [1980 + (d >> 9), d >> 5 & 15, d & 31, t >> 11, t >> 5 & 63, (t & 31) * 2]
        }
    }
    pub fn times(&self) -> [sys::Timespec; 2] {
        let m = self.mtime.map(i64::from).unwrap_or_else(|| {
            let [y, m, d, h, min, s] = self.date().map(|x| x as i64);
            time::epoch(y, m, d, (h * 60 + min) * 60 + s)
        });
        [self.atime.map(i64::from).unwrap_or(m), m].map(|sec| sys::Timespec { sec, nsec: 0 })
    }
    pub fn dated(&self) -> bool {
        if self.mtime.is_some() { return true; }
        let [_, m, d, h, min, s] = self.date();
        (1..=12).contains(&m) && d != 0 && h < 24 && min < 60 && s < 60
    }
    // Check each stream before any output. Reuse small files and stream large ones twice.
    pub fn check(&mut self, r: &mut Reader, bytes: Option<&mut Vec<u8>>) -> Option<()> {
        let mut save = bytes.filter(|b| b.len() + self.size() <= 256 << 10);
        self.cache = save.as_ref().map(|b| b.len() as u32);
        self.actual = self.unpack(r, &mut |s| {
            if let Some(b) = &mut save { b.extend_from_slice(s); }
            Some(())
        })?;
        Some(())
    }
    pub fn copy(&self, r: &mut Reader, bytes: &[u8], sink: &mut dyn FnMut(&[u8]) -> Option<()>) -> Option<()> {
        if let Some(i) = self.cache { return sink(&bytes[i as usize..i as usize + self.size()]); }
        (self.unpack(r, sink)? == self.actual).then_some(())
    }
    fn unpack(&self, r: &mut Reader, sink: &mut dyn FnMut(&[u8]) -> Option<()>) -> Option<u32> {
        r.seek(self.start, self.start + self.packed());
        let (len, crc) = r.decode(self.deflated(), self.size(), sink)?;
        (len == self.size() && r.pos == r.end).then_some(crc)
    }
}
