use super::*;

pub(super) fn comment(out: &mut Vec<u8>, s: &[u8]) {
    let start = out.len();
    out.extend(s.iter().copied().filter(|&b| b != b'\r'));
    if out.len() > start && !out.ends_with(b"\n") { out.push(b'\n'); }
}

// Info-ZIP first rounds to tenths, then to a percentage.
fn ratio(size: usize, packed: usize) -> isize {
    if size == 0 { return 0; }
    let r = ((size.abs_diff(packed) * 1000 + size / 2) / size) as isize;
    if packed > size { -r } else { r }
}
fn percent(out: &mut Vec<u8>, r: isize, info: bool) {
    let value = if info { (r + 5) / 10 } else {
        let v = (r.abs() + 5) / 10;
        if r < 0 && v != 100 { -v } else { v }
    };
    if value < 0 {
        if value > -10 { out.push(b' '); }
        out.push(b'-');
    }
    number(out, value.unsigned_abs(), if value < 0 { 0 } else { 3 });
    out.push(b'%');
}
fn date(out: &mut Vec<u8>, e: &Entry, info: bool, numeric: bool) {
    let [y, m, d, h, min, s] = e.date();
    if numeric {
        number(out, y, 0);
        out.extend(pair(m)); out.extend(pair(d)); out.push(b'.');
        out.extend(pair(h)); out.extend(pair(min)); out.extend(pair(s));
        return;
    }
    if info {
        out.extend(pair(y % 100)); out.push(b'-');
        if (1..=12).contains(&m) { out.extend(month(m)); }
        else { out.push(b'0'); out.extend(pair(m)); }
        out.push(b'-'); out.extend(pair(d));
    } else {
        out.extend(pair(m)); out.push(b'-'); out.extend(pair(d)); out.push(b'-'); number(out, y, 0);
    }
    out.push(b' '); out.extend(pair(h)); out.push(b':'); out.extend(pair(min));
}
fn method(out: &mut Vec<u8>, e: &Entry, info: bool) {
    if e.deflated() {
        out.extend_from_slice(if info { b"def" } else { b"Defl:" });
        out.push(b"NXFS"[e.flags() >> 1 & 3]);
    } else { out.extend_from_slice(if info { b"stor" } else { b"Stored" }); }
}
fn info_line(out: &mut Vec<u8>, e: &Entry, f: &InfoFlags) {
    let attr = e.attr();
    if e.unix() { sys::perms(e.mode(), true, out); }
    else {
        let mut perms = *b"-rw----   ";
        if attr & 1 != 0 { perms[2] = b'-'; }
        if attr & 8 != 0 { perms[0] = b'V'; }
        if attr & 16 != 0 { perms[0] = b'd'; perms[3] = b'x'; }
        if let Some(ext) = e.name().last_chunk::<4>() {
            if [b".exe", b".com", b".bat", b".cmd", b".btm"].iter().any(|s| ext.eq_ignore_ascii_case(*s)) { perms[3] = b'x'; }
        }
        if attr & 32 != 0 { perms[4] = b'a'; }
        if attr & 2 != 0 { perms[5] = b'h'; }
        if attr & 4 != 0 { perms[6] = b's'; }
        out.extend(perms);
    }
    out.push(b' '); number(out, (e.version() / 10) as usize, 2);
    out.extend([b'.', b'0' + e.version() % 10, b' ']);
    out.extend_from_slice(match e.system() { 0 => b"fat", 3 => b"unx", 10 => b"t20", _ => b"osx" });
    out.push(b' '); number(out, e.size(), 8); out.push(b' ');
    out.push(if e.text() { b't' } else { b'b' });
    out.push(b"-xlX"[e.extended() as usize + ((e.flags() & 8) >> 2)]);
    match f.format {
        b'l' => { out.push(b' '); number(out, e.packed(), 8); }
        b'm' => percent(out, ratio(e.size(), e.packed()), true),
        _ => {}
    }
    out.push(b' '); method(out, e, true);
    out.push(b' '); date(out, e, true, f.numeric); out.push(b' ');
}
fn row(out: &mut Vec<u8>, e: &Entry, action: Action) {
    if action == Verbose {
        number(out, e.size(), 8); out.extend(b"  "); method(out, e, false); out.extend(b"  ");
        number(out, e.packed(), 7); out.push(b' '); percent(out, ratio(e.size(), e.packed()), false);
        out.push(b' '); date(out, e, false, false); out.push(b' '); hex(out, e.crc()); out.extend(b"  ");
    } else {
        number(out, e.size(), 9); out.extend(b"  "); date(out, e, false, false); out.extend(b"   ");
    }
}
fn count(out: &mut Vec<u8>, n: usize) {
    number(out, n, 0);
    out.extend_from_slice(if n == 1 { b" file" } else { b" files" });
}
pub(super) fn run(opts: &Options, files: &[Entry], out: &mut cli::Out) -> i32 {
    let info = opts.action == Info;
    let f = &opts.info;
    if !info && opts.quiet < 2 {
        out.put(if opts.action == Verbose {
            b" Length   Method    Size  Cmpr    Date    Time   CRC-32   Name\n--------  ------  ------- ---- ---------- ----- --------  ----\n"
        } else { b"  Length      Date    Time    Name\n---------  ---------- -----   ----\n" });
    }
    let (mut size, mut packed) = (0, 0);
    for e in files {
        size += e.size();
        packed += e.packed();
        if info {
            if f.format == 0 { continue; }
            if !matches!(f.format, b'1' | b'2') { info_line(&mut out.buf, e, f); }
        } else { row(&mut out.buf, e, opts.action); }
        out.put(e.name()); out.put(b"\n");
        if !info && opts.quiet == 0 { comment(&mut out.buf, e.comment()); }
    }
    let n = files.len();
    if info {
        if f.total {
            count(&mut out.buf, n);
            out.put(b", "); number(&mut out.buf, size, 0);
            out.put(b" bytes uncompressed, "); number(&mut out.buf, packed, 0);
            out.put(b" bytes compressed:  ");
            let r = ratio(size, packed);
            if r < 0 { out.put(b"-"); }
            number(&mut out.buf, r.unsigned_abs() / 10, 0);
            out.buf.extend([b'.', b'0' + (r.unsigned_abs() % 10) as u8, b'%', b'\n']);
        }
        opts.warnings(out);
    } else if opts.quiet < 2 {
        if opts.action == Verbose {
            out.put(b"--------          -------  ---                            -------\n");
            number(&mut out.buf, size, 8); out.put(b"          ");
            number(&mut out.buf, packed, 7); out.put(b" ");
            percent(&mut out.buf, ratio(size, packed), false); out.put(b"                            ");
        } else {
            out.put(b"---------                     -------\n");
            number(&mut out.buf, size, 9); out.put(b"                     ");
        }
        count(&mut out.buf, n); out.put(b"\n");
    }
    if n == 0 { 11 } else { 0 }
}
