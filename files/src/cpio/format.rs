use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Format { Bin, Odc, Newc, Crc }

#[derive(Clone, Copy, Default)]
pub(super) struct Header {
    pub ino: u32, pub mode: u32, pub uid: u32, pub gid: u32, pub links: u32,
    pub mtime: u32, pub size: u32, pub dev: (u32, u32), pub rdev: (u32, u32), pub check: u32,
}
impl Header {
    pub fn kind(&self) -> u32 { self.mode & sys::S_IFMT }
    pub fn id(&self) -> (u32, u32, u32) { (self.dev.0, self.dev.1, self.ino) }
}

// Linux dev_t has 12:8 low major/minor bits, followed by the high minor and major bits.
pub(super) fn device(d: u64) -> (u32, u32) {
    (((d >> 8 & 0xfff) | (d >> 32 & !0xfff)) as u32, ((d & 255) | (d >> 12 & !255)) as u32)
}
fn packed((major, minor): (u32, u32)) -> u32 { (major << 8) | (minor & 255) | ((minor & !255) << 12) }

// Validate all eight ASCII digits in parallel. Each subtraction has its own high bit to borrow from.
fn hex(bytes: &[u8; 8]) -> Option<u32> {
    const ONE: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = ONE * 128;
    let x = u64::from_be_bytes(*bytes);
    if x & HIGH != 0 { return None; }
    let lower = x | ONE * 32;
    let number = ((x | HIGH) - ONE * 0x30) & (ONE * 0xb9 - x);
    let letter = ((lower | HIGH) - ONE * 0x61) & (ONE * 0xe6 - lower);
    if (number | letter) & HIGH != HIGH { return None; }
    let nibbles = (x & (ONE * 15)) + ((letter & HIGH) >> 7) * 9;
    let pairs = (nibbles | (nibbles >> 4)) & 0x00ff_00ff_00ff_00ff;
    let words = (pairs | (pairs >> 8)) & 0x0000_ffff_0000_ffff;
    Some((words | (words >> 16)) as u32)
}
fn octal(bytes: &[u8]) -> Option<u32> {
    let mut n = 0u64;
    for &c in bytes {
        if !(b'0'..=b'7').contains(&c) { return None; }
        n = n << 3 | (c - b'0') as u64;
    }
    n.try_into().ok()
}
fn digits(buf: &mut Vec<u8>, mut n: u32, width: usize, shift: u32) {
    let at = buf.len();
    buf.resize(at + width, b'0');
    for byte in buf[at..].iter_mut().rev() {
        *byte = b"0123456789ABCDEF"[(n & ((1 << shift) - 1)) as usize];
        n >>= shift;
    }
}

impl Format {
    pub fn parse(value: &[u8]) -> Option<Self> {
        [Self::Bin, Self::Odc, Self::Newc, Self::Crc].into_iter().find(|v| value.eq_ignore_ascii_case(match v {
            Self::Bin => b"bin", Self::Odc => b"odc", Self::Newc => b"newc", Self::Crc => b"crc",
        }))
    }
    pub fn detect(b: &[u8]) -> Option<Self> {
        Some(match b {
            [0xc7, 0x71, ..] => Self::Bin, b"070707" => Self::Odc,
            b"070701" => Self::Newc, b"070702" => Self::Crc, _ => return None,
        })
    }
    pub fn modern(self) -> bool { matches!(self, Self::Newc | Self::Crc) }
    pub fn length(self) -> usize { match self { Self::Bin => 26, Self::Odc => 76, _ => 110 } }
    pub fn align(self, n: usize) -> usize {
        match self { Self::Bin => n.next_multiple_of(2), Self::Odc => n, _ => n.next_multiple_of(4) }
    }
    pub fn read(self, b: &[u8]) -> Option<(Header, usize)> {
        if Self::detect(&b[..6])? != self { return None; }
        if self.modern() {
            let mut fields = [0u32; 13];
            for (n, s) in fields.iter_mut().zip(b[6..].as_chunks::<8>().0) { *n = hex(s)?; }
            let [ino, mode, uid, gid, links, mtime, size, maj, min, rmaj, rmin, len, check] = fields;
            return Some((Header { ino, mode, uid, gid, links, mtime, size, dev: (maj, min), rdev: (rmaj, rmin), check }, len as usize));
        }
        let [dev, ino, mode, uid, gid, links, rdev, mtime, len, size] = if self == Self::Odc {
            let mut fields = [0; 10];
            let mut at = 6;
            for (i, n) in fields.iter_mut().enumerate() {
                let end = at + if matches!(i, 7 | 9) { 11 } else { 6 };
                *n = octal(&b[at..end])?;
                at = end;
            }
            fields
        } else {
            let word = |i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]) as u32;
            [word(1), word(2), word(3), word(4), word(5), word(6), word(7),
                word(8) << 16 | word(9), word(10), word(11) << 16 | word(12)]
        };
        Some((Header { ino, mode, uid, gid, links, mtime, size, dev: device(dev as u64), rdev: device(rdev as u64), check: 0 }, len as usize))
    }
    pub fn write(self, h: &Header, name: &[u8], buf: &mut Vec<u8>) {
        let start = buf.len();
        let len = name.len() as u32 + 1;
        if self.modern() {
            buf.extend(if self == Self::Crc { b"070702" } else { b"070701" });
            for n in [h.ino, h.mode, h.uid, h.gid, h.links, h.mtime, h.size, h.dev.0, h.dev.1, h.rdev.0, h.rdev.1, len, h.check] {
                digits(buf, n, 8, 4);
            }
        } else {
            let fields = [0o70707, packed(h.dev), h.ino, h.mode, h.uid, h.gid, h.links, packed(h.rdev), h.mtime, len, h.size];
            for (i, n) in fields.into_iter().enumerate() {
                let wide = matches!(i, 8 | 10);
                if self == Self::Odc { digits(buf, n, if wide { 11 } else { 6 }, 3); }
                else {
                    if wide { buf.extend(((n >> 16) as u16).to_le_bytes()); }
                    buf.extend((n as u16).to_le_bytes());
                }
            }
        }
        buf.extend(name);
        buf.resize(start + self.align(self.length() + len as usize), 0);
    }
}
