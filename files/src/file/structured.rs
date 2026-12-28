use super::*;

fn tar(b: &[u8]) -> Option<&'static [u8]> {
    let b = b.get(..512)?;
    let field = b[148..156].trim_ascii_start();
    let end = field.iter().position(|&c| c == 0 || c.is_ascii_whitespace()).unwrap_or(field.len());
    if field.first() == Some(&b'+') { return None; }
    let sum = u32::from_str_radix(core::str::from_utf8(&field[..end]).ok()?, 8).ok()?;
    if sum != 256 + b[..148].iter().chain(&b[156..]).map(|&c| u32::from(c)).sum::<u32>() { return None; }
    if b[..100].split(|&c| c == 0).next()?.ends_with(b"/gpkg-1") { return None; }
    Some(if b[257..].starts_with(b"ustar  \0") { b"POSIX tar archive (GNU)" }
         else if b[257..].starts_with(b"ustar\0") { b"POSIX tar archive" } else { b"tar archive" })
}

// The detector counts complete rows only. At the ten-row cutoff it requires
// two commas per record, while shorter samples need just one.
fn csv(file: &Input, b: &[u8], size: usize) -> Option<bool> {
    let (mut rows, mut fields, mut commas, mut quote) = (0, 0, 0, false);
    let mut scratch = Vec::new();
    let mut off = 0;
    while off < size {
        let block = if off == 0 { b } else {
            file.read(off, SAMPLE.min(size - off), &mut scratch)?;
            &scratch
        };
        off += block.len();
        if block.len() > 512 && b"\n,\"".iter().all(|&c| rt::memchr(block, c).is_none()) { continue; }
        for &c in block {
            match c {
                b'"' => quote = !quote,
                b',' if !quote => commas += 1,
                b'\n' if !quote => {
                    if commas == 0 || rows != 0 && fields != commas { return Some(false); }
                    fields = commas;
                    commas = 0;
                    rows += 1;
                    if rows == 10 { return Some(fields > 1); }
                }
                _ => (),
            }
        }
    }
    Some(rows >= 2)
}

fn ws(mut b: &[u8]) -> &[u8] {
    while matches!(b.first(), Some(b' ' | b'\t' | b'\r' | b'\n')) { b = &b[1..]; }
    b
}
fn string(b: &[u8]) -> Option<&[u8]> {
    let mut s = b.strip_prefix(b"\"")?;
    loop {
        let (&c, rest) = s.split_first()?;
        s = rest;
        match c {
            0 => return None, b'"' => return Some(s),
            b'\\' => match s.split_first()? {
                (b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't', tail) => s = tail,
                (b'u', tail) if tail.get(..4)?.iter().all(u8::is_ascii_hexdigit) => s = &tail[4..],
                _ => return None,
            },
            _ => (),
        }
    }
}
fn digits(mut s: &[u8]) -> &[u8] {
    while s.first().is_some_and(u8::is_ascii_digit) { s = &s[1..]; }
    s
}
fn value(b: &[u8], depth: usize) -> Option<&[u8]> {
    if depth > 500 { return None; }
    let (&c, rest) = b.split_first()?;
    match c {
        b'"' => string(b),
        b't' => rest.strip_prefix(b"rue"), b'f' => rest.strip_prefix(b"alse"), b'n' => rest.strip_prefix(b"ull"),
        b'{' | b'[' => {
            let close = if c == b'{' { b'}' } else { b']' };
            let mut s = ws(rest);
            while s.first() != Some(&close) {
                if c == b'{' { s = ws(ws(string(s)?).strip_prefix(b":")?); }
                s = ws(value(s, depth + 2)?);
                if s.first() == Some(&close) { break; }
                s = ws(s.strip_prefix(b",")?);
            }
            Some(&s[1..])
        }
        _ => {
            let raw = b.strip_prefix(b"-").unwrap_or(b);
            let mut s = digits(raw);
            let mut got = raw.len() > s.len();
            if let Some(f) = s.strip_prefix(b".") { s = digits(f); got |= f.len() > s.len(); }
            if !got { return None; }
            if matches!(s.first(), Some(b'e' | b'E')) {
                s = &s[1..];
                if matches!(s.first(), Some(b'+' | b'-')) { s = &s[1..]; }
                if !s.first()?.is_ascii_digit() { return None; }
                s = digits(s);
            }
            Some(s)
        }
    }
}
fn json(b: &[u8]) -> Option<bool> {
    let s = ws(b);
    if !matches!(s.first(), Some(b'[' | b'{')) { return None; }
    let rest = ws(value(s, 0)?);
    if rest.is_empty() { return Some(false); }
    // file recognizes NDJSON from the first two consecutive like containers.
    if rest[0] == s[0] { value(rest, 1).map(|_| true) } else { None }
}

// A tape record has matching, word-aligned leading and trailing lengths.
fn simh(file: &Input, b: &[u8], size: usize) -> Option<bool> {
    let (mut off, mut marks, mut record) = (0, 0, false);
    let len = |n: usize| (n & 0x0fffffff).next_multiple_of(2);
    while off + 4 <= size && marks < 10 {
        let n = le32(b, off)?;
        if n == 0xffffffff { break; }
        if n & 0x0f000000 != 0 { return Some(false); }
        off += 4;
        if len(n) == 0 { marks += 1; continue; }
        off += len(n);
        if off + 4 > size { break; }
        let end = if let Some(n) = le32(b, off) { n } else {
            let mut tail = Vec::new();
            file.read(off, 4, &mut tail)?;
            le32(&tail, 0)?
        };
        if end & 0x0f000000 != 0 || len(end) != len(n) { return Some(false); }
        record = true;
        off += 4;
    }
    Some(record)
}

pub(super) fn identify(file: &Input, b: &[u8], size: usize, o: &Opt, enc: text::Encoding, d: &mut Vec<u8>) -> Option<Option<Kind>> {
    let silent = matches!(o.format, EXT | APPLE);
    if !o.no_tar {
        if let Some(desc) = tar(b) {
            if o.keep { return None; }
            if silent {
                if o.no_soft || b[156] != b'0' || b[..100].contains(&b'/') { return None; }
                let ext = match &b[257..265] { b"ustar  \0" => "tar/gtar", b"ustar\x0000" => "tar/ustar", _ => return None };
                return Some(Some(Kind("application/x-tar", ext, "UNKNUNKN")));
            }
            d.extend(desc);
            return Some(Some(kind("application/x-tar")));
        }
    }
    if silent { return Some(None); }
    if !o.no_json {
        if b.len() != size && ws(b).is_empty() { return None; }
        if let Some(lines) = json(b) {
            if o.keep || b.len() != size { return None; }
            if lines { d.extend(b"New Line Delimited "); }
            d.extend(b"JSON text data");
            return Some(Some(kind(if lines { "application/x-ndjson" } else { "application/json" })));
        }
    }
    if !o.no_csv && !o.no_encoding && enc.is_text() && csv(file, b, size)? {
        if o.keep { return None; }
        d.extend(b"CSV "); d.extend(enc.name.as_bytes()); d.extend(b" text");
        return Some(Some(kind("text/csv")));
    }
    if !o.no_simh && simh(file, b, size)? {
        if o.keep { return None; }
        d.extend(b"SIMH tape data");
        return Some(Some(kind("application/SIMH-tape-data")));
    }
    Some(None)
}

pub(super) fn sqlite(b: &[u8], d: &mut Vec<u8>) -> Option<Kind> {
    let page = be16(b, 16)?;
    if page == 0 || be32(b, 68)? != 0 || b.get(72..92)?.iter().any(|&c| c != 0) { return None; }
    if [b"s3api_per_key_metadata".as_slice(), b"CREATE TABLE version_table", b"CREATE TABLE IPMMessage", b"A\0C\0T\0I\0O\0N\0R\0E\0C\0O\0R\0D\0S"]
        .iter().any(|s| rt::memmem(b, s).is_some()) { return None; }
    let version = be32(b, 60)?;
    if version == 0x5f4d544e { return None; }
    d.extend(b"SQLite 3.x database");
    if version != 0 { put!(d, ", user version {} ({version:#x})", version as i32); }
    put!(d, ", last written using SQLite version {}", be32(b, 96)? as i32);
    if page != 4096 { put!(d, ", page size {}", if page == 1 { 65536 } else { page }); }
    for (i, (field, default)) in [("writer version", 1), ("read version", 1), ("unused bytes", 0),
        ("maximum payload", 64), ("minimum payload", 32), ("leaf payload", 32)].iter().enumerate() {
        if b[18 + i] != *default { put!(d, ", {field} {}", b[18 + i]); }
    }
    for (i, name) in ["file counter", "database pages", "1st free page", "free pages", "cookie",
        "schema", "cache page size", "largest root page"].iter().enumerate() {
        let n = be32(b, 24 + i * 4)?;
        if i == 4 { put!(d, ", cookie {n:#x}"); }
        else if n != 0 || matches!(i, 0 | 1 | 5) { put!(d, ", {name} {n}"); }
    }
    d.extend(match be32(b, 56)? {
        1 => ", UTF-8", 2 => ", UTF-16 little endian", 3 => ", UTF-16 big endian", _ => return None,
    }.as_bytes());
    let vacuum = be32(b, 64)?;
    if vacuum != 0 { put!(d, ", vacuum mode {vacuum}"); }
    put!(d, ", version-valid-for {}", be32(b, 92)?);
    Some(Kind("application/vnd.sqlite3", "/sqlite/sqlite3/db/db3/dbe/sdb/help/ide/localstorage/sqlar/xowa/mbtiles", "UNKNUNKN"))
}
