use crate::*;
use crate::sort::lines::{compare, record, Lines};
use bare::cli::{Long, Options, Out};
use core::cmp::Ordering;

const HELP: &[u8] = b"Usage: comm [OPTION]... FILE1 FILE2
Compare sorted files. A name of - reads standard input.

  -1  omit lines only in FILE1
  -2  omit lines only in FILE2
  -3  omit lines common to both
  -z, --zero-terminated   lines end in a 0 byte
      --check-order       stop at the first line out of order
      --nocheck-order     never check the order
      --output-delimiter=STR   separate columns with STR instead of a tab
      --total             add a summary of the three counts
";
const LONG: &[Long] = &[
    Long("check-order", 258, 0), Long("nocheck-order", 259, 0), Long("output-delimiter", 260, 1),
    Long("total", 261, 0), Long("zero-terminated", 122, 0), Long("help", 256, 0), Long("version", 257, 0),
];
fn bad(m: &[&[u8]]) -> ! { say(m); usage1() }
fn cmp(a: &[u8], b: &[u8]) -> Ordering {
    if a.is_empty() || b.is_empty() { return b.len().cmp(&a.len()); }
    compare(&a[..a.len() - 1], &b[..b.len() - 1])
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let (mut eol, mut delim, mut total, mut check) = (b'\n', None, false, None);
    let mut show = [true; 3];
    let mut p = Options::new(args, b"", b"", LONG, usage1);
    while let Some((c, a)) = p.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 | 259 => check = Some(c == 258),
            260 => {
                if delim.is_some() && delim != a { die(1, &[b"multiple output delimiters specified"]); }
                delim = a;
            }
            261 => total = true,
            49..=51 => show[c as usize - 49] = false,
            122 => eol = 0,
            _ => p.invalid(c),
        }
    }
    let names = match p.free.as_slice() {
        [] => bad(&[b"missing operand"]),
        [f] => bad(&[b"missing operand after ", &cli::quote(f)]),
        [f, g] => [*f, *g],
        files => bad(&[b"extra operand ", &cli::quote(files[2])]),
    };
    if !sort::supported(b"LC_COLLATE") { cli::original(args); }
    let delim = match delim { None => &b"\t"[..], Some(b"") => b"\0", Some(d) => d };
    let mut cols = [vec![], vec![], vec![]];
    for i in 1..3 { for &s in &show[..i] { if s { cols[i].extend_from_slice(delim); } } }
    let mut out = Out::new();
    let mut streams = [Lines::new(-1, 64 << 10), Lines::new(-1, 64 << 10)];
    let mut stdin = (names == [b"-", b"-"]).then(|| Lines::new(0, 64 << 10));
    let mut bad = [false; 2];
    let mut pending = [false; 2];
    let mut counts = [0u64; 3];
    let mut checking = check.unwrap_or(false);
    let mut col = 2;
    loop {
        for i in 0..2 {
            if col != 2 && i != col { continue; }
            let line = &mut streams[i];
            let error = |e| -> ! { die(1, &[&prefix(names[i]), b": ", &sys::strerr(e)]) };
            if line.fd < 0 { line.fd = open(names[i]).unwrap_or_else(|e| error(e)); }
            let next = if let Some(s) = &mut stdin {
                let ok = s.advance(eol);
                line.take(s.current());
                ok
            } else if check == Some(false) { line.advance(eol) } else { line.next(eol, false) };
            let more = next.unwrap_or_else(|e| { out.flush(); error(e) });
            let tail = core::mem::take(&mut pending[i]);
            if checking && !bad[i] && if more { !line.previous().is_empty() && cmp(line.previous(), line.current()).is_gt() } else { tail } {
                bad[i] = true;
                let failed = sys::write_all(1, &out.buf).is_err();
                out.buf.clear();
                say(&[b"file ", &[b'1' + i as u8], b" is not in sorted order"]);
                if failed { die(1, &[b"write error"]); }
                if check == Some(true) { return 1; }
            }
        }
        let (a, b) = (streams[0].current(), streams[1].current());
        if a.is_empty() && b.is_empty() { break; }
        col = match cmp(a, b) { Ordering::Less => 0, Ordering::Greater => 1, Ordering::Equal => 2 };
        if col != 2 && check.is_none() && !checking {
            // GNU checks the final pair at EOF, even when the last record was the first unpaired one.
            checking = true;
            for (i, line) in streams.iter().enumerate() {
                pending[i] = !line.previous().is_empty() && !line.current().is_empty() && cmp(line.previous(), line.current()).is_gt();
            }
        }
        counts[col] += 1;
        if show[col] {
            out.put(&cols[col]);
            record(&mut out, if col == 0 { a } else { b });
        }
    }
    for stream in streams { close(stream.fd); }
    if stdin.is_some() {
        out.flush();
        // GNU closes stdin twice. The locale lookup error survives until the first comparison.
        if (counts == [0; 3] || counts == [1, 0, 0] && check == Some(false)) && sort::locale_name(b"LC_CTYPE") == b"C.UTF-8" {
            die(1, &[b"-: ", &sys::strerr(sys::ENOENT)]);
        }
        die(1, &[b"-"]);
    }
    if total {
        for n in counts { out.put(n.to_string().as_bytes()); out.put(delim); }
        out.put(b"total");
        out.put(&[eol]);
    }
    out.flush();
    if bad[0] || bad[1] { say(&[b"input is not in sorted order"]); return 1; }
    0
}
