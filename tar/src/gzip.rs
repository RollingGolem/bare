// One bounded RFC 1952 member, including optional fields and both checksums.
use super::*;
use bare::crc::Mode;
use read::Archive;
use zip::Input;

pub const MAGIC: &[u8] = b"\x1f\x8b\x08";

struct Compressed<'a> { archive: &'a mut Archive, pos: usize, end: usize }
impl Input for Compressed<'_> {
    fn chunk(&mut self, used: usize, want: usize) -> Option<&[u8]> {
        self.pos += used;
        self.archive.window(self.pos, self.end.checked_sub(self.pos)?.min(want))
    }
}

pub fn decode(src: &mut Archive, len: usize, mut emit: impl FnMut(usize, &[u8]) -> Option<()>) -> Option<()> {
    if !(18..=MAX_FRAME + (1 << 20)).contains(&len) { return None; }
    let crc = Mode::new(false, true);
    let tail = src.trailer()?;
    let expected = u32::from_le_bytes(tail[..4].try_into().ok()?);
    let size = u32::from_le_bytes(tail[4..].try_into().ok()?) as usize;
    if size > MAX_FRAME { return None; }
    let header = src.window(0, 18)?;
    let flags = header[3];
    if !header.starts_with(MAGIC) || flags & 0xe0 != 0 { return None; }
    let mut pos = 10;
    if flags & 4 != 0 { pos += 2 + u16::from_le_bytes([header[10], header[11]]) as usize; }
    for flag in [8, 16] {
        if flags & flag != 0 { pos += rt::memchr(header.get(pos..)?, 0)? + 1; }
    }
    if flags & 2 != 0 {
        let sum = crc.crc32b(0, header.get(..pos)?) as u16;
        if header.get(pos..pos + 2)? != sum.to_le_bytes() { return None; }
        pos += 2;
    }
    let mut input = Compressed { archive: src, pos, end: len };
    let mut offset = 0;
    let mut sum = 0;
    zip::raw(&mut input, size, &mut |bytes| {
        if offset + bytes.len() > size { return None; }
        sum = crc.crc32b(sum, bytes);
        emit(offset, bytes)?;
        offset += bytes.len();
        Some(())
    })?;
    (input.pos == len - 8 && offset == size && sum == expected).then_some(())
}
