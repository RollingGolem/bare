use super::*;
use bare::{quote, time};
use core::arch::x86_64::*;

pub const GNU_MAGIC: &[u8; 8] = b"ustar  \0";
pub const USTAR_MAGIC: &[u8; 8] = b"ustar\x0000";

pub struct Entry<'a> {
    pub name: &'a [u8], pub link: &'a [u8], pub user: &'a [u8], pub group: &'a [u8],
    pub uid: u32, pub gid: u32, pub mode: u32, pub kind: u8, pub size: usize, pub time: sys::Timespec,
}

// Sum unsigned bytes, counting the eight checksum positions as spaces.
pub fn checksum(b: &[u8; BLOCK]) -> u32 {
    unsafe {
        let mut sum = _mm_setzero_si128();
        for bytes in b.as_chunks::<16>().0 {
            sum = _mm_add_epi64(sum, _mm_sad_epu8(_mm_loadu_si128(bytes.as_ptr().cast()), _mm_setzero_si128()));
        }
        let n = _mm_cvtsi128_si32(_mm_add_epi64(sum, _mm_srli_si128::<8>(sum))) as u32;
        n + 8 * 32 - b[148..156].iter().map(|&x| x as u32).sum::<u32>()
    }
}

pub fn number(bytes: &[u8]) -> Option<i64> {
    let mut s = bytes;
    if matches!(s[0], 0x80 | 0xff) {
        let mut n = if s[0] == 0xff { -1i64 } else { 0 };
        for &c in &s[1..] { n = n.checked_mul(256)?.checked_add(c as i64)?; }
        return Some(n);
    }
    while s.first() == Some(&b' ') { s = &s[1..]; }
    let mut n = 0;
    for (i, &c) in s.iter().enumerate() {
        if !(b'0'..=b'7').contains(&c) {
            return (i > 0 && s[i..].iter().all(|c| matches!(c, b' ' | 0))).then_some(n);
        }
        n = (n << 3) | (c - b'0') as i64;
    }
    (!s.is_empty()).then_some(n)
}
fn field(s: &[u8]) -> &[u8] { &s[..rt::memchr(s, 0).unwrap_or(s.len())] }

pub fn stamp(s: &[u8]) -> Option<sys::Timespec> {
    let neg = s.starts_with(b"-");
    let mut p = s[neg as usize..].splitn(2, |&c| c == b'.');
    let mut sec = i64::try_from(decimal(p.next()?)?).ok()?;
    let mut nsec = 0;
    if let Some(frac) = p.next() {
        if frac.len() > 9 { return None; }
        nsec = decimal(frac)? as i64 * 10i64.pow(9 - frac.len() as u32);
    }
    if neg {
        sec = -sec;
        if nsec > 0 { sec -= 1; nsec = 1_000_000_000 - nsec; }
    }
    Some(sys::Timespec { sec, nsec })
}

// GNU L/K records and POSIX per-file overrides both apply only to the next member.
#[derive(Default)]
pub struct Extra {
    name: Vec<u8>, link: Vec<u8>, user: Vec<u8>, group: Vec<u8>,
    time: Option<sys::Timespec>, size: Option<usize>, uid: Option<u32>, gid: Option<u32>,
}
impl Extra {
    pub fn read(&mut self, typ: u8, mut data: &[u8]) -> Option<()> {
        if matches!(typ, b'L' | b'K') {
            let dst = if typ == b'L' { &mut self.name } else { &mut self.link };
            let path = data.strip_suffix(&[0])?;
            if path.is_empty() || !dst.is_empty() || path.contains(&0) { return None; }
            dst.extend_from_slice(path);
            return Some(());
        }
        while !data.is_empty() {
            let k = rt::memchr(data, b' ')?;
            let n = decimal(&data[..k])?;
            let item = data.get(k + 1..n)?.strip_suffix(b"\n")?;
            let eq = rt::memchr(item, b'=')?;
            let (key, val) = (&item[..eq], &item[eq + 1..]);
            if val.contains(&0) || val.is_empty() || typ == b'g' && key != b"comment" { return None; }
            match key {
                b"path" if self.name.is_empty() => self.name.extend_from_slice(val),
                b"linkpath" if self.link.is_empty() => self.link.extend_from_slice(val),
                b"uname" if self.user.is_empty() => self.user.extend_from_slice(val),
                b"gname" if self.group.is_empty() => self.group.extend_from_slice(val),
                b"uid" => self.uid = Some(decimal(val)?.try_into().ok()?),
                b"gid" => self.gid = Some(decimal(val)?.try_into().ok()?),
                b"size" => self.size = Some(decimal(val)?),
                b"mtime" => self.time = Some(stamp(val)?),
                b"atime" | b"ctime" => { stamp(val)?; }
                b"comment" => {}
                _ => return None,
            }
            data = &data[n..];
        }
        Some(())
    }
    pub fn entry<'a>(&'a mut self, b: &'a [u8; BLOCK], size: usize) -> Option<Entry<'a>> {
        let short = field(&b[..100]);
        if self.name.is_empty() && b[262] == 0 {
            let prefix = field(&b[345..500]);
            if !prefix.is_empty() {
                self.name.extend_from_slice(prefix);
                self.name.push(b'/');
                self.name.extend_from_slice(short);
            }
        }
        let name = if self.name.is_empty() { short } else { &self.name };
        let link = if self.link.is_empty() { field(&b[157..257]) } else { &self.link };
        if name.is_empty() || name.len() >= 4096 || link.len() >= 4096 { return None; }
        let kind = match b[156] {
            0 | b'0' if name.ends_with(b"/") => b'5',
            0 | b'0' => b'0',
            k @ (b'1' | b'2' | b'5' | b'6') => k,
            _ => return None,
        };
        let size = self.size.unwrap_or(size);
        if kind != b'5' && name.ends_with(b"/") || kind == b'1' && link.ends_with(b"/") { return None; }
        if size > i64::MAX as usize || kind != b'0' && size != 0 || matches!(kind, b'1' | b'2') == link.is_empty() { return None; }
        let mode = u32::try_from(number(&b[100..108])?).ok()?;
        if mode > 0o7777 { return None; }
        let time = self.time.unwrap_or(sys::Timespec { sec: number(&b[136..148])?, nsec: 0 });
        if !(-62135596800..253402300800).contains(&time.sec) { return None; }
        Some(Entry {
            name, link, mode, kind, size, time,
            uid: self.uid.unwrap_or(number(&b[108..116])?.try_into().ok()?),
            gid: self.gid.unwrap_or(number(&b[116..124])?.try_into().ok()?),
            user: if self.user.is_empty() { field(&b[265..297]) } else { &self.user },
            group: if self.group.is_empty() { field(&b[297..329]) } else { &self.group },
        })
    }
}

pub fn stripped(mut s: &[u8], n: usize) -> &[u8] {
    for _ in 0..n {
        while let Some(rest) = s.strip_prefix(b"/") { s = rest; }
        let Some(i) = rt::memchr(s, b'/') else { return &[] };
        s = &s[i + 1..];
    }
    s
}
pub fn escaped(s: &[u8], dst: &mut Vec<u8>) {
    if s.iter().all(|&c| (32..127).contains(&c) && c != b'\\') { dst.extend_from_slice(s); return; }
    // Tar uses the shared escape style except that spaces are literal.
    for (i, part) in s.split(|&c| c == b' ').enumerate() {
        if i != 0 { dst.push(b' '); }
        quote::quote(part, quote::Style::Escape, dst);
    }
}
pub fn quote_name(f: &Flags, s: &[u8], dst: &mut Vec<u8>) {
    if let Some(style) = f.quote { quote::quote(s, style, dst); } else { escaped(s, dst); }
}

#[derive(Default)]
pub struct Listing {
    pub buf: Vec<u8>, width: usize, pub date_width: usize, last: Option<(i64, i64)>, date: Vec<u8>,
}
impl Listing {
    pub fn line(&mut self, f: &Flags, h: &Entry) {
        if f.verbose + (f.op == b't') as usize > 1 { self.details(f, h); }
        if f.show && f.op != b'c' {
            quote_name(f, stripped(trim(h.name), f.strip), &mut self.buf);
            if h.name.ends_with(b"/") { self.buf.push(b'/'); }
        } else { quote_name(f, h.name, &mut self.buf); }
        if f.verbose + (f.op == b't') as usize > 1 && !h.link.is_empty() {
            self.buf.extend(if h.kind == b'1' { &b" link to "[..] } else { b" -> " });
            quote_name(f, if h.kind == b'1' { stripped(h.link, f.strip) } else { h.link }, &mut self.buf);
        }
        self.buf.push(b'\n');
    }
    fn details(&mut self, f: &Flags, h: &Entry) {
        let o = &mut self.buf;
        let at = o.len();
        sys::perms(h.mode | REG, true, o);
        o[at] = match h.kind { b'5' => b'd', b'2' => b'l', b'1' => b'h', b'6' => b'p', _ => b'-' };
        o.push(b' ');
        let at = o.len();
        if f.numeric || h.user.is_empty() { o.extend(h.uid.to_string().bytes()); } else { o.extend(h.user); }
        o.push(b'/');
        if f.numeric || h.group.is_empty() { o.extend(h.gid.to_string().bytes()); } else { o.extend(h.group); }
        let digits = h.size.to_string();
        let fields = o.len() - at + 1 + digits.len();
        self.width = self.width.max(19).max(fields);
        o.resize(o.len() + 1 + self.width - fields, b' ');
        o.extend(digits.bytes());
        o.push(b' ');
        let key = (h.time.sec, h.time.nsec);
        if self.last != Some(key) {
            let tm = time::local(h.time.sec);
            self.date.clear();
            let fmt: &[u8] = if f.full { b"%Y-%m-%d %H:%M:%S" } else { b"%Y-%m-%d %H:%M" };
            time::strftime(fmt, &tm, false, &mut self.date);
            if f.full && h.time.nsec != 0 {
                self.date.extend(format!(".{:09}", h.time.nsec).trim_end_matches('0').bytes());
            }
            self.date_width = self.date_width.max(self.date.len());
            self.last = Some(key);
        }
        o.extend_from_slice(&self.date);
        o.resize(o.len() + self.date_width - self.date.len() + 1, b' ');
    }
    pub fn flush(&mut self, fd: i32) -> bool {
        let result = sys::write_all(fd, &self.buf);
        self.buf.clear();
        if result.is_err() {
            cli::say(&[b"stdout: write error"]);
            return false;
        }
        true
    }
}
