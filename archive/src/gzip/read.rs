use super::*;

const EOF: &[u8] = b"unexpected end of file";
const BAD: &[u8] = b"invalid compressed data--format violated";
const MAGIC: &[u8] = b"\x1f\x8b";

fn header(r: &mut Reader, src: &Source, o: &Options, stats: &mut Stats, first: bool) -> Result<(), Arg> {
    let bytes = r.take(10).ok_or(EOF)?;
    let flags = bytes[3];
    if bytes[2] != 8 || flags & 0xe0 != 0 { return Err(BAD); }
    if first && o.name == Some(true) && long(bytes, 4) != 0 { stats.time = long(bytes, 4) as i64; }
    let mode = Mode::new(false, true);
    let check = flags & 2 != 0;
    let mut crc = if check { mode.crc32b(0, bytes) } else { 0 };
    if flags & 4 != 0 {
        let n = r.take(2).ok_or(EOF)?;
        if check { crc = mode.crc32b(crc, n); }
        let len = word(n, 0);
        if o.verbose { say(&[b"gzip: ", src.name, b": extra field of ", len.to_string().as_bytes(), b" bytes ignored\n"]); }
        let field = r.take(len).ok_or(EOF)?;
        if check { crc = mode.crc32b(crc, field); }
    }
    for bit in [8, 16] {
        if flags & bit == 0 { continue; }
        let keep = first && bit == 8 && o.list && o.name == Some(true);
        let mut name = Vec::new();
        loop {
            let data = r.chunk(0, 1).ok_or(EOF)?;
            if data.is_empty() { return Err(EOF); }
            let zero = rt::memchr(data, 0);
            let n = zero.unwrap_or(data.len());
            if keep {
                if name.len() + n > 1023 { return Err(b"corrupted input -- file name too large"); }
                name.extend_from_slice(&data[..n]);
            }
            let used = n + zero.is_some() as usize;
            if check { crc = mode.crc32b(crc, &data[..used]); }
            r.pos += used;
            if zero.is_some() { break; }
        }
        if keep {
            stats.name.truncate(stats.name.len() - cli::base(&stats.name).len());
            stats.name.extend_from_slice(cli::base(&name));
        }
    }
    if check {
        let expected = word(r.take(2).ok_or(EOF)?, 0);
        if crc as u16 as usize != expected {
            say(&[b"gzip: ", src.name, format!(": header checksum 0x{expected:04x} != computed checksum 0x{:04x}\n", crc as u16).as_bytes()]);
            return Err(b"");
        }
    }
    stats.overhead = if first { r.pos + 8 } else { 0 };
    Ok(())
}

fn trailing(r: &mut Reader, src: &Source, o: &Options) -> Result<i32, Arg> {
    let seen = r.chunk(0, 2).ok_or(EOF)?;
    if seen.len() == 1 && seen[0] != 0 { return Err(EOF); }
    let mut zero = true;
    let mut used = 0;
    loop {
        let data = r.chunk(used, 1).ok_or(EOF)?;
        if data.is_empty() { break; }
        zero &= data.iter().all(|&b| b == 0);
        used = data.len();
    }
    if zero && !o.verbose { return Ok(0); }
    if !o.quiet {
        error(src.name, if zero { b"decompression OK, trailing zero bytes ignored" } else { b"decompression OK, trailing garbage ignored" });
    }
    Ok(2)
}

pub(super) fn decode(r: &mut Reader, src: &Source, o: &Options, dest: i32) -> Result<(Stats, i32), Failure> {
    let mut stats = Stats { name: src.dest.clone(), time: src.timestamp(), ..Stats::default() };
    let mut send = |s: &[u8]| {
        if !o.test && !o.list {
            if let Err(e) = sys::write_all(dest, s) { error(&src.dest, &sys::strerr(e)); cli::exit(1); }
        }
        Some(())
    };
    let fail = |text: &[u8]| {
        if !text.is_empty() { error(src.name, text); }
        if text == EOF { Failure::Stop } else { Failure::Skip }
    };
    let mut first = true;
    loop {
        let magic = r.chunk(0, 2).ok_or_else(|| fail(EOF))?;
        if !magic.starts_with(MAGIC) {
            if !first && magic.is_empty() { return Ok((stats, 0)); }
            stats.overhead = 0;
            if o.force && o.stdout && !o.list {
                if first { report::start(o, src); }
                stats.size += r.decode(false, usize::MAX, &mut send).ok_or_else(|| fail(EOF))?.0;
                stats.packed = r.pos;
                return Ok((stats, 0));
            }
            if first { return Err(fail(if magic.len() < 2 { EOF } else { b"not in gzip format" })); }
            let code = trailing(r, src, o).map_err(fail)?;
            stats.packed = if o.list || src.file.is_none() { 0 } else { r.pos };
            return Ok((stats, code));
        }
        header(r, src, o, &mut stats, first).map_err(fail)?;
        if first { report::start(o, src); }
        let Some((n, crc)) = r.decode(true, usize::MAX, &mut send) else {
            if r.error != 0 { return Err(if r.error > 0 { fail(&sys::strerr(r.error)) } else { fail(EOF) }); }
            error(src.name, BAD);
            return Err(Failure::Invalid(stats.overhead));
        };
        let end = r.take(8).ok_or_else(|| fail(EOF))?;
        let bad_crc = crc != long(end, 0);
        let bad_len = n as u32 != long(end, 4);
        if bad_crc { error(src.name, b"invalid compressed data--crc error"); }
        if bad_len { error(src.name, b"invalid compressed data--length error"); }
        if bad_crc || bad_len { return Err(Failure::Invalid(stats.overhead)); }
        first = false;
        stats.crc = crc;
        stats.size += n;
        stats.packed = r.pos;
    }
}
