use super::*;

fn ratio(out: &mut Vec<u8>, s: &Stats) {
    let size = s.size as u128;
    let gross = size + s.overhead as u128;
    let minus = size != 0 && s.packed as u128 > gross;
    let x = gross.abs_diff(s.packed as u128) * 1000;
    let r = x.checked_div(size).map_or(0, |q| {
        let twice = (x - q * size) * 2;
        q + (twice > size || twice == size && q & 1 != 0) as u128
    }) as usize;
    if r < 100 && !minus { out.push(b' '); }
    if r < 1000 && (!minus || r < 100) { out.push(b' '); }
    if minus { out.push(b'-'); }
    number(out, r / 10, 0);
    out.extend([b'.', b'0' + (r % 10) as u8, b'%']);
}
pub(super) fn start(o: &Options, src: &Source) {
    if o.verbose && !o.list && src.file.is_some() { say(&[src.name, b":\t"]); }
}
pub(super) fn done(o: &Options, src: &Source, s: &Stats) {
    if o.test { say(&[b" OK\n"]); return; }
    if o.decompress && src.file.is_none() { return; }
    let mut msg = Vec::new();
    ratio(&mut msg, s);
    if src.file.is_some() {
        msg.extend_from_slice(if o.keep { b" -- created " } else { b" -- replaced with " });
        msg.extend_from_slice(&src.dest);
    }
    msg.push(b'\n');
    say(&[&msg]);
}
pub(super) fn list(o: &Options, src: &Source, s: &Stats, total: &mut Stats) {
    if total.packed == 0 && !o.quiet {
        let mut header = Vec::new();
        if o.verbose { header.extend(b"method  crc     date  time  "); }
        header.extend(b"         compressed        uncompressed  ratio uncompressed_name\n");
        if let Err(e) = sys::write_all(1, &header) { error(&src.dest, &sys::strerr(e)); cli::exit(1); }
    }
    line(o, s, &s.name, false);
    total.packed += s.packed;
    total.size += s.size;
    total.overhead = s.overhead;
}
pub(super) fn subtotal(o: &Options, total: &mut Stats, overhead: usize) {
    total.overhead = overhead;
    if total.size != 0 { line(o, total, b"(totals)", true); }
}
pub(super) fn line(o: &Options, s: &Stats, name: &[u8], total: bool) {
    let mut out = Vec::new();
    if o.verbose {
        if total { out.resize(28, b' '); }
        else {
            out.extend(b"defla "); hex(&mut out, s.crc); out.push(b' ');
            let t = time::local(s.time);
            out.extend(month(t.mon as usize + 1)); out.push(b' '); number(&mut out, t.mday as usize, 2);
            out.push(b' '); out.extend(pair(t.hour as usize)); out.push(b':'); out.extend(pair(t.min as usize)); out.push(b' ');
        }
    }
    if !total || !o.quiet {
        number(&mut out, s.packed, 19); out.push(b' '); number(&mut out, s.size, 19);
        out.push(b' ');
    }
    ratio(&mut out, s); out.push(b' '); out.extend(name); out.push(b'\n');
    if let Err(e) = sys::write_all(1, &out) { error(name, &sys::strerr(e)); cli::exit(1); }
}
