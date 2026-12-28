use super::*;

const LONG: &[Long] = &[
    Long("header-numbering", l(b'h'), 1), Long("body-numbering", l(b'b'), 1), Long("footer-numbering", l(b'f'), 1),
    Long("starting-line-number", l(b'v'), 1), Long("line-increment", l(b'i'), 1), Long("no-renumber", l(b'p'), 0),
    Long("join-blank-lines", l(b'l'), 1), Long("number-separator", l(b's'), 1), Long("number-width", l(b'w'), 1),
    Long("number-format", l(b'n'), 1), Long("section-delimiter", l(b'd'), 1), HELP, VERSION,
];

fn value(s: &[u8], what: &[u8], min: i64, max: i64, cap: bool) -> i64 {
    use core::num::IntErrorKind::*;
    let s0 = core::str::from_utf8(s.trim_ascii_start()).unwrap_or_else(|_| invalid(what, s, b""));
    let n = s0.parse::<i64>().unwrap_or_else(|e| match e.kind() {
        _ if !integer_syntax(s, true) => invalid(what, s, b""),
        PosOverflow if cap => max,
        PosOverflow => invalid(what, s, LARGE),
        NegOverflow => invalid(what, s, if min < 0 { LARGE } else { RANGE }),
        _ => invalid(what, s, b""),
    });
    if n < min { invalid(what, s, RANGE); }
    if n > max { invalid(what, s, LARGE); }
    n
}

enum Style { All, Text, None, Match(Box<Regex>) }

pub(super) fn run(args: Args) -> i32 {
    let mut o = Options::new(args, b"hbdfilnswv", b"", LONG, usage1);
    let (mut start, mut step, mut width, mut group, mut reset) = (1i64, 1i64, 6, 1, true);
    let (mut fmt, mut sep, mut delim): (Arg, Arg, Arg) = (b"rn", b"\t", b"\\:");
    let mut styles = [Style::None, Style::Text, Style::None];
    while let Some((c, v)) = option(&mut o, args) {
        match c {
            b'f' | b'b' | b'h' => {
                let k = if c == b'f' { 0 } else if c == b'b' { 1 } else { 2 };
                styles[k] = match v.first() {
                    Some(b'a') => Style::All, Some(b't') => Style::Text, Some(b'n') => Style::None,
                    Some(b'p') => Style::Match(Box::new(basic(args, &v[1..]).unwrap_or_else(|e| die(1, &[e.as_bytes()])))),
                    _ => bad(&[b"invalid ", [&b"footer"[..], b"body", b"header"][k], b" numbering style: ", &quoted(v)]),
                };
            }
            b'd' => delim = v,
            b'i' => step = value(v, b"line number increment", i64::MIN, i64::MAX, false),
            b'l' => group = value(v, b"line number of blank lines", 0, i64::MAX, true),
            b'n' if matches!(v, b"ln" | b"rn" | b"rz") => fmt = v,
            b'n' => bad(&[b"invalid line numbering format: ", &quoted(v)]),
            b'p' => reset = false,
            b's' => sep = v,
            b'v' => start = value(v, b"starting line number", i64::MIN, i64::MAX, false),
            b'w' => width = value(v, b"line number field width", 1, i32::MAX as i64, false) as usize,
            _ => o.invalid(c as u32),
        }
    }
    if width > 1 << 20 { cli::original(args); }
    let mut page = delim.to_vec();
    if !delim.is_empty() && loc::decode(delim, 0, loc::cur(0).utf8).1 == delim.len() { page.push(b':'); }
    let len = page.len();
    page = page.repeat(3);
    let pad = vec![b' '; width + sep.len()];
    let zeros = if fmt == b"rz" { vec![b'0'; width] } else { vec![] };
    let (mut section, mut number, mut blanks) = (1, Some(start), 0);
    let (mut input, mut out) = (Records::new(), Out::new());
    // Only a regex needs to see the entire line after a section delimiter has been ruled out.
    let limit = if styles.iter().any(|s| matches!(s, Style::Match(_))) { usize::MAX } else { SIZE.max(page.len()+1) };
    let st = inputs(o.free, |fd| {
        let mut partial = false;
        while let Some(line) = input.limited(fd, b'\n', limit)? {
            if partial {
                emit(&mut out, line);
                partial = !line.ends_with(b"\n");
                continue;
            }
            let t = no_lf(line);
            if (t.len() == len || t.len() == 2 * len || t.len() == 3 * len) && page.starts_with(t) {
                section = if t.len() == 3 * len { 2 } else if t.len() == 2 * len { 1 } else { 0 };
                if reset { number = Some(start); }
                out.put(b"\n");
                continue;
            }
            let show = match &mut styles[section] {
                Style::All => {
                    if !t.is_empty() { blanks = 0; true }
                    else { blanks += 1; if blanks >= group { blanks = 0; true } else { false } }
                }
                Style::Text => !t.is_empty(),
                Style::None => false,
                Style::Match(re) => re.find(t, 0).is_some(),
            };
            if show {
                let Some(n) = number else { out.flush(); die(1, &[b"line number overflow"]); };
                number = n.checked_add(step);
                let mut d = [0; 20];
                let s = digits(n.unsigned_abs(), &mut d);
                let space = width.saturating_sub(s.len() + (n < 0) as usize);
                if fmt == b"rn" { out.put(&pad[..space]); }
                if n < 0 { out.put(b"-"); }
                if fmt == b"rz" { out.put(&zeros[..space]); }
                out.put(s);
                if fmt == b"ln" { out.put(&pad[..space]); }
                out.put(sep);
            } else { out.put(&pad); }
            emit(&mut out, line);
            partial = t.len() == line.len();
        }
        if partial { out.put(b"\n"); }
        Ok(())
    });
    out.flush();
    st
}
