use super::*;
use bare::time;

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

// -z and -Z inspect compressed data before any soft magic or exclusions.
pub(super) fn compressed(b: &[u8]) -> bool {
    b[0] == 0x1f || b[0] & 0x8f == 8 && u16::from_be_bytes([b[0], b[1]]) % 31 == 0 ||
        [b"PK\x03\x04".as_slice(), b"BZh", b"LZIP", b"LRZI", b"\xfd7zXZ\0", b"\x04\"M\x18",
            b"\x28\xb5\x2f\xfd", b"]\0\0"].iter().any(|p| b.starts_with(p))
}

pub(super) fn identify(file: &Input, b: &[u8], size: usize, o: &Opt, d: &mut Vec<u8>) -> Option<Option<Kind>> {
    let (mime, ext) = if b.starts_with(b"\x1f\x8b") {
        if b.len() < 4 {
            if size == b.len() && (size == 2 || b[2] == 8) { d.extend(b"data"); return Some(Some(kind("application/octet-stream"))); }
            return None;
        }
        ("application/gzip", gzip(file, b, d)?)
    } else if b.starts_with(b"BZh") {
        d.extend(b"bzip2 compressed data");
        if let Some(&c) = b.get(3) { if !(b'1'..=b'9').contains(&c) { return None; } put!(d, ", block size = {}00k", c as char); }
        ("application/x-bzip2", "bz2")
    } else if b.starts_with(b"\xfd7zXZ\0") {
        d.extend(b"XZ compressed data, checksum");
        if let Some(c) = b.get(7) { d.extend(match c & 15 { 0 => " NONE", 1 => " CRC32", 4 => " CRC64", 10 => " SHA-256", _ => "" }.as_bytes()); }
        ("application/x-xz", "xz")
    } else if b.starts_with(b"\x28\xb5\x2f\xfd") {
        d.extend(b"Zstandard compressed data (v0.8+), Dictionary ID: ");
        let flags = b.get(4).copied().unwrap_or(0);
        let at = if flags & 32 != 0 { 5 } else { 6 };
        match flags & 3 {
            0 => d.extend(b"None"), 1 => put!(d, "{}", b.get(at)?),
            2 => put!(d, "{}", le16(b, at)?), _ => put!(d, "{}", le32(b, at)?),
        }
        ("application/zstd", "zst")
    } else if b.starts_with(b"\x04\x22\x4d\x18") {
        d.extend(b"LZ4 compressed data (v1.4+)"); ("application/x-lz4", "lz4")
    } else if b.starts_with(b"7z\xbc\xaf\x27\x1c") {
        put!(d, "7-zip archive data, version {}.{}", b.get(6)?, b.get(7)?);
        ("application/x-7z-compressed", "7z/cb7")
    } else if b.starts_with(b"Rar!\x1a\x07\x01\0") {
        d.extend(b"RAR archive data, v5"); ("application/vnd.rar", "rar")
    } else if b.starts_with(b"Rar!\x1a\x07\0") && (b.len() == 7 || o.format != HUMAN) {
        d.extend(b"RAR archive data"); ("application/vnd.rar", "rar/cbr")
    } else if b.starts_with(b"PK\x05\x06") {
        d.extend(b"Zip archive data (empty)"); ("application/zip", "zip/cbz")
    } else if b.starts_with(b"PK\x03\x04") {
        if b.len() <= 30 && b[4..].iter().all(|&c| c == 0) {
            d.extend(b"data"); return Some(Some(kind("application/octet-stream")));
        }
        zip(file, b, d)?; ("application/zip", "???")
    } else if b.starts_with(b"!<arch>\n") {
        if b.len() > 8 && !b[8..].starts_with(b"/ ") && !b[8..].starts_with(b"// ") { return None; }
        d.extend(b"current ar archive"); ("application/x-archive", "a/lib/ar")
    } else { return Some(None); };
    if size < file.size && o.bytes != BYTES { return None; }
    Some(Some(Kind(mime, ext, "UNKNUNKN")))
}

fn gzip(file: &Input, b: &[u8], d: &mut Vec<u8>) -> Option<&'static str> {
    if b[2] != 8 || b[3] & !31 != 0 || matches!(b.get(10..13), Some(b"GXD" | b"MCD")) { return None; }
    d.extend(b"gzip compressed data");
    if b.len() < 10 { return (b[3..].iter().all(|&c| c == 0)).then_some("???"); }
    if !matches!(b[8], 0 | 2 | 4) { return None; }
    if b[3] & 1 != 0 { d.extend(b", ASCII"); }
    if b[3] & 2 != 0 { d.extend(b", has CRC"); }
    if b[3] & 4 != 0 { d.extend(b", extra field"); }
    if b[3] & 12 == 8 {
        let name = &b[10..10 + rt::memchr(&b[10..], 0)?];
        if name.len() > 120 || !name.iter().all(|&c| matches!(c, 32..=126)) { return None; }
        d.extend(b", was \""); d.extend(name); d.push(b'"');
    }
    if b[3] & 16 != 0 { d.extend(b", has comment"); }
    let stamp = le32(b, 4)? as i32 as i64;
    if stamp > 0 {
        // gzip stores UTC seconds. Find the month without consulting the local timezone.
        let (mut lo, mut hi) = (1, 12 * (2039 - 1970));
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if time::utc(1970, mid, 1, 0) <= stamp { lo = mid; } else { hi = mid - 1; }
        }
        let day = (stamp - time::utc(1970, lo, 1, 0)) / 86400 + 1;
        let dow = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(stamp / 86400 % 7) as usize];
        let month = MONTHS[(lo as usize - 1) % 12];
        put!(d, ", last modified: {dow} {month} {day:2} {:02}:{:02}:{:02} {}",
            stamp / 3600 % 24, stamp / 60 % 60, stamp % 60, 1970 + (lo - 1) / 12);
    }
    match b[8] { 2 => d.extend(b", max compression"), 4 => d.extend(b", max speed"), _ => () }
    let os = ["FAT filesystem (MS-DOS, OS/2, NT)", "Amiga", "VMS", "Unix", "VM/CMS", "Atari", "HPFS filesystem (OS/2, NT)", "MacOS", "Z-System", "CP/M", "TOPS/20", "NTFS filesystem (NT)", "QDOS", "Acorn RISCOS"];
    if let Some(s) = os.get(b[9] as usize) { d.extend(b", from "); d.extend(s.as_bytes()); }
    let mut trailer = Vec::new();
    let len = if b.len() == file.size { le32(b, b.len() - 4)? } else { file.read(file.size - 4, 4, &mut trailer)?; le32(&trailer, 0)? };
    put!(d, ", original size modulo 2^32 {len}");
    Some(if b[3] & 24 == 0 { "gz/tgz/tpz/ipk/vbox-extpack/svgz/blend/dia/gnucash/rdata/xoj" } else { "gz/tgz/tpz/zabw/svgz/adz/kmy/xcfgz" })
}

// Only ordinary ZIPs. Packages and documents have stronger, member-specific magic.
fn zip(file: &Input, b: &[u8], d: &mut Vec<u8>) -> Option<()> {
    if file.size < 98 || le16(b, 6)? & !0x800 != 0 && !(le16(b, 8)? == 14 && le16(b, 6)? == 2) { return None; }
    let mut scratch = Vec::new();
    file.read(file.size - 22, 22, &mut scratch)?;
    if &scratch[..8] != b"PK\x05\x06\0\0\0\0" || le16(&scratch, 20)? != 0 { return None; }
    let (off, size) = (le32(&scratch, 16)?, le32(&scratch, 12)?);
    if off + size != file.size - 22 || off < 30 || size > 65536 { return None; }
    file.read(off, size, &mut scratch)?;
    let cd = scratch.as_slice();
    let mut rest = cd;
    while !rest.is_empty() {
        if rest.get(..4)? != b"PK\x01\x02" { return None; }
        let end = 46 + le16(rest, 28)?;
        let name = rest.get(46..end)?;
        if name.is_empty() || name.contains(&b'/') || !name.iter().all(|&c| c.is_ascii_alphanumeric() || b" -_.".contains(&c)) ||
            matches!(name, b"mimetype" | b"AndroidManifest.xml" | b"classes.dex" | b"kmp.json" | b"resources.arsc") { return None; }
        rest = rest.get(end + le16(rest, 30)? + le16(rest, 32)?..)?;
    }
    if le32(cd, 42)? != 0 || cd.get(46..46 + le16(cd, 28)?)? != b.get(30..30 + le16(b, 26)?)? { return None; }
    let method = match le16(cd, 10)? { 0 => "store", 8 => "deflate", 12 => "bzip2", 14 => "lzma", 93 => "Zstd", _ => return None };
    let host = match cd[5] { 0 => "", 3 => " UNIX", 10 => " Windows NTFS", 19 => " OS X", _ => return None };
    let (v, need, time, date, len) = (cd[4], cd[6], le16(cd, 12)?, le16(cd, 14)?, le32(cd, 24)?);
    let (mon, day, year) = ((date >> 5) & 15, date & 31, 1980 + (date >> 9));
    let month = MONTHS.get(mon.checked_sub(1)?)?;
    if day == 0 || len == u32::MAX as usize { return None; }
    put!(d, "Zip archive data, made by v{}.{}{host}, extract using at least v{}.{}, last modified {month} {day:02} {year} {:02}:{:02}:{:02}, uncompressed size {len}, method={method}",
        v / 10, v % 10, need / 10, need % 10, time >> 11, (time >> 5) & 63, (time & 31) * 2);
    Some(())
}
