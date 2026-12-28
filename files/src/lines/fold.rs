use super::*;

const LONG: &[Long] = &[
    Long("bytes", l(b'b'), 0), Long("characters", l(b'c'), 0),
    Long("spaces", l(b's'), 0), Long("width", l(b'w'), 1), HELP, VERSION,
];

const WINDOW: usize = 256 << 10;
const BLANK: u8 = 6;
const PRINT: u8 = 8;

pub(super) fn run(args: Args) -> i32 {
    let (mut mode, mut spaces, mut width) = (0, false, 80);
    let mut o = Options::new(args, b"w", DIGITS, LONG, usage1);
    while let Some((c, v)) = option(&mut o, args) {
        match c {
            b'b' | b'c' => mode = c,
            b's' => spaces = true,
            b'w' | b'0'..=b'9' => {
                let old;
                let s = if c == b'w' { v } else { old = [&[c][..], v].concat(); &old };
                let what = b"number of columns";
                let n = decimal(s).unwrap_or_else(|| invalid(what, s, if integer_syntax(s, false) { RANGE } else { b"" }));
                if n == 0 || n > u64::MAX - 9 { invalid(what, s, RANGE); }
                width = n as usize;
            }
            _ => o.invalid(c as u32),
        }
    }
    let utf8 = loc::cur(0).utf8;
    let (mut buf, mut out) = (Vec::<u8>::with_capacity(SIZE), Out::new());
    let st = inputs(o.free, |fd| {
        let (mut pos, mut col, mut blank, mut prev, mut retry) = (0, 0usize, 0usize, 0, 0usize);
        buf.clear();
        loop {
            let old = buf.len();
            buf.reserve(SIZE);
            let r = read(fd, unsafe { buf.as_mut_ptr().add(old) }, SIZE);
            if r < 0 { return Err(-r as i32); }
            unsafe { buf.set_len(old + r as usize) };
            let mut start = 0;
            while pos < buf.len() {
                // Stop at the first control or non-ASCII byte, keeping the
                // most recent space in the printable run for -s.
                if pos+16 <= buf.len() && pos-start+16 < WINDOW && col < width {
                    use core::arch::x86_64::*;
                    let (ctrl, blanks) = unsafe {
                        let v = _mm_loadu_si128(buf.as_ptr().add(pos).cast());
                        let space = _mm_set1_epi8(32);
                        (_mm_movemask_epi8(_mm_cmplt_epi8(v, space)), _mm_movemask_epi8(_mm_cmpeq_epi8(v, space)))
                    };
                    let k = (ctrl.trailing_zeros() as usize).min(16).min(width-col);
                    if k != 0 {
                        if spaces {
                            let hits = blanks & ((1 << k)-1);
                            if hits != 0 { blank = pos + 32 - hits.leading_zeros() as usize; }
                        }
                        col += k;
                        pos += k;
                        prev = 1;
                        continue;
                    }
                }
                let b = buf[pos];
                if b == b'\n' {
                    emit(&mut out, &buf[start..=pos]);
                    pos += 1;
                    start = pos;
                    col = 0;
                    blank = 0;
                    continue;
                }
                if b >= 0xc2 && utf8 && r != 0 && buf.len() - pos < 4 { break; }
                let (ch, n) = loc::decode(&buf, pos, utf8);
                let next = match b {
                    _ if mode == b'b' => col + n,
                    b'\t' => (col | 7) + 1,
                    b'\r' => 0,
                    8 => if col == 0 { 0 } else { col.wrapping_sub(prev) },
                    _ if mode == b'c' || b < 128 || !utf8 => col + (mode == b'c' || b != 0) as usize,
                    _ => {
                        let w = loc::width(ch);
                        col + if (0xdc80..0xdd00).contains(&ch) { (pos >= retry) as usize }
                            else if w == 0 && !loc::is(PRINT, ch) { 1 } else { w }
                    }
                };
                if next > width && pos != start {
                    if blank > start { retry = pos; pos = blank; }
                    emit(&mut out, &buf[start..pos]);
                    out.put(b"\n");
                    start = pos;
                    col = 0;
                    blank = 0;
                    continue;
                }
                if !matches!(b, 8 | b'\r' | b'\t') { prev = next - col; }
                col = next;
                // Zero-width text need not ever reach the requested width.
                if pos-start+n >= WINDOW {
                    emit(&mut out, &buf[start..pos]);
                    start = pos;
                    blank = 0;
                }
                pos += n;
                if spaces && (b == b' ' || b == b'\t' || b >= 128 && utf8 && loc::is(BLANK, ch)) { blank = pos; }
            }
            if r == 0 { emit(&mut out, &buf[start..]); return Ok(()); }
            buf.drain(..start);
            pos -= start;
            blank = blank.saturating_sub(start);
            retry = retry.saturating_sub(start);
        }
    });
    out.flush();
    st
}
