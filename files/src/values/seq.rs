use super::{ext::Ext, format::{decimal, grouping, Format}, *};
use bare::num::Kind;

pub(super) fn run(args: &[Word]) -> i32 {
    const LONG: &[Long] = &[Long("equal-width", 119, 0), Long("format", 102, 1), Long("separator", 115, 1), Long("help", 256, 0), Long("version", 257, 0)];
    let mut opts = Options::new(args, b"fs", b"", LONG, usage1);
    opts.strict = true;
    let mut index = 0;
    let (mut wide, mut fmt, mut sep) = (false, None, &b"\n"[..]);
    while let Some((k, a)) = opts.next() {
        if opts.fresh { index += 1; }
        if opts.fresh && (k == 46 || (48..=57).contains(&k)) {
            opts.free.extend_from_slice(&args[index..]);
            break;
        }
        if let (Some(v), Some(&s)) = (a, args.get(index + 1)) { index += core::ptr::eq(v, s) as usize; }
        match k { 119 => wide = true, 102 => fmt = a, 115 => sep = a.unwrap(), 256 => return help(), 257 => return about(), _ => opts.invalid(k) }
    }
    let (first, step, last): (Word, Word, Word) = match opts.free[..] {
        [] => bad(1, &[b"missing operand"]),
        [z] => (b"1", b"1", z), [a, z] => (a, b"1", z), [a, d, z] => (a, d, z),
        [_, _, _, extra, ..] => bad(1, &[b"extra operand ", &q(extra)]),
    };
    let group = grouping();
    if fmt.is_none() && [first, step, last].iter().all(|s| !s.is_empty() && s.iter().all(u8::is_ascii_digit)) {
        let width = if wide { first.len().max(last.len()) } else { 0 };
        if integers(first, decimal(step, &mut 0), Some(last), width, sep) { return 0; }
    }
    let (pre, mut f, post) = fmt.map_or_else(|| (vec![], Format::default(), vec![]), parse_format);
    if wide && fmt.is_some() { bad(1, &[b"format string may not be specified when printing equal width strings"]) }
    let a = operand(first);
    let d = operand(step);
    if d.x.m == 0 { bad(1, &[b"invalid Zero increment value: ", &q(step)]) }
    let z = operand(last);
    if fmt.is_none() {
        if a.fixed && d.fixed && z.fixed {
            let p = a.prec.max(d.prec);
            f.conv = b'f';
            f.prec = Some(p);
            if wide {
                f.f.zero = true;
                f.width = a.width.max(z.width) + p + (p != 0) as usize;
            }
        } else { f.conv = b'g'; }
    }
    f.group &= group;
    let past = |v: Ext| if d.x.neg() { v.cmp(z.x).is_lt() } else { v.cmp(z.x).is_gt() };
    if past(a.x) { return 0; }
    // An integral hexadecimal, signed or exponential operand goes through long
    // double first, then GNU resumes exact integer stepping from that value.
    if fmt.is_none() && !wide && sep.len() == 1 && f.prec == Some(0) && z.prec == 0
        && !a.x.neg() && !d.x.neg() && !z.x.neg() && a.x.ld().kind == Kind::Num && d.x.cmp(Ext::int(200)).is_le() {
        let render = |x: Ext| { let mut b = Out::new(); f.float(&mut b, &x.ld()); b.buf };
        let first_rounded;
        let first = if first.iter().all(u8::is_ascii_digit) { first } else { first_rounded = render(a.x); &first_rounded };
        let last = (z.x.ld().kind != Kind::Inf).then(|| render(z.x));
        let step = format::scaled(&d.x.ld(), 0).unwrap() as usize;
        if integers(first, step, last.as_deref(), 0, sep) { return 0; }
    }
    if f.width > i32::MAX as usize || f.prec.is_some_and(|p| p > i32::MAX as usize) { die(1, &[b"write error: ", &sys::strerr(75)]) }
    if f.width > 100000 || f.prec.is_some_and(|p| p > 100000) { cli::original(args) }
    let mut out = Out::new();
    let emit = |out: &mut Out, v: Ext| {
        out.put(&pre);
        f.float(out, &v.ld());
        out.put(&post);
    };
    let mut x = a.x;
    let mut i = 1;
    loop {
        emit(&mut out, x);
        let next = a.x.add(d.x.mul(Ext::int(i)));
        if past(next) {
            // GNU checks the candidate in the C locale, then compares it to
            // the preceding value as printed in the user's locale.
            let mut end = Out::new();
            Format { group: false, ..f }.float(&mut end, &next.ld());
            let (n, used) = ext::parse(&end.buf);
            if used == end.buf.len() && used != 0 && Ext::new(n).cmp(z.x).is_eq() {
                let mut prev = Out::new();
                f.float(&mut prev, &x.ld());
                if prev.buf != end.buf { out.put(sep); emit(&mut out, next); }
            }
            break;
        }
        out.put(sep);
        x = next;
        i += 1;
    }
    out.put(b"\n");
    out.flush();
    0
}

struct Operand { x: Ext, width: usize, prec: usize, fixed: bool }
fn operand(s: Word) -> Operand {
    let (n, used) = ext::parse(s);
    let a = &s[s.iter().take_while(|&&c| space(c) || c == b'+' || c == b'-').count()..];
    if used == 0 || used != s.len() || n.kind == Kind::Inf && !a[0].eq_ignore_ascii_case(&b'i') {
        bad(1, &[b"invalid floating point argument: ", &q(s)])
    }
    if n.kind == Kind::Nan { bad(1, &[b"invalid ", &q(b"not-a-number"), b" argument: ", &q(s)]) }
    let x = Ext::new(n);
    if !a[0].is_ascii_digit() && a[0] != b'.' || matches!(a, [b'0', b'x' | b'X', ..]) {
        return Operand { x, width: 0, prec: 0, fixed: !a.iter().any(|c| matches!(c, b'.' | b'p' | b'P')) };
    }
    let mut i = a.iter().take_while(|c| c.is_ascii_digit()).count();
    let mut width = i.max(1) + n.neg as usize;
    let mut prec = 0;
    if a.get(i) == Some(&b'.') {
        i += 1;
        prec = a[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        i += prec;
    }
    if i < a.len() {
        let neg = a.get(i + 1) == Some(&b'-');
        i += 1 + matches!(a.get(i + 1), Some(b'-' | b'+')) as usize;
        let e = decimal(a, &mut i).min(1 << 32);
        if neg { prec += e; } else { width += e; prec = prec.saturating_sub(e); }
    }
    Operand { x, width, prec, fixed: true }
}

fn parse_format(s: Word) -> (Vec<u8>, Format, Vec<u8>) {
    let mut prefix = vec![];
    let mut suffix = vec![];
    let mut fmt = None;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        i += 1;
        if c != b'%' || s.get(i) == Some(&b'%') {
            i += (c == b'%') as usize;
            if fmt.is_some() { suffix.push(c); } else { prefix.push(c); }
            continue;
        }
        if fmt.is_some() { die(1, &[b"format ", &q(s), b" has too many % directives"]) }
        let mut f = Format::flags(s, &mut i, false);
        f.width = decimal(s, &mut i);
        if s.get(i) == Some(&b'.') { i += 1; f.prec = Some(decimal(s, &mut i)); }
        if s.get(i) == Some(&b'L') { i += 1; }
        let Some(&c) = s.get(i) else { die(1, &[b"format ", &q(s), b" ends in %"]) };
        if !b"aAeEfFgG".contains(&c) { die(1, &[b"format ", &q(s), b" has unknown %", &[c], b" directive"]) }
        f.conv = c;
        fmt = Some(f);
        i += 1;
    }
    (prefix, fmt.unwrap_or_else(|| die(1, &[b"format ", &q(s), b" has no % directive"])), suffix)
}

fn integers(a: &[u8], step: usize, last: Option<&[u8]>, width: usize, sep: &[u8]) -> bool {
    fn trim(s: &[u8]) -> &[u8] { &s[s.iter().position(|&c| c != b'0').unwrap_or(s.len() - 1)..] }
    if step == 0 || step > 1_000_000_000_000_000_000 { return false; }
    let a = trim(a);
    let b = last.map(trim).unwrap_or(b"999999999999999");
    // Other formats use long double even with plain arguments. Integers below
    // 10^18 are exact there, so the integer loop is interchangeable.
    if (width != 0 || sep.len() != 1 || step > 200) && a.len().max(b.len()) > 18 { return false; }
    if last.is_some() && (a.len(), a) > (b.len(), b) { return true; }
    let mut v = vec![b'0'; width.saturating_sub(a.len())];
    v.extend_from_slice(a);
    if a.len().max(b.len()).max(width) <= 15 && step <= 9 && sep.len() == 1 {
        let (x, y) = (decimal(a, &mut 0), decimal(b, &mut 0));
        if y - x >= 100 {
            packed(x, y, step, width, sep[0], last.is_some());
            if last.is_some() { return true; }
            v = (x + ((y - x) / step + 1) * step).to_string().into_bytes();
        }
    }
    let mut z = vec![b'0'; width.saturating_sub(b.len())];
    z.extend_from_slice(b);
    let mut out = Out::new();
    loop {
        out.put(&v);
        let mut carry = step;
        for c in v.iter_mut().rev() {
            carry += (*c - b'0') as usize;
            *c = b'0' + (carry % 10) as u8;
            carry /= 10;
            if carry == 0 { break; }
        }
        if carry > 0 { v.splice(..0, carry.to_string().bytes()); }
        if last.is_some() && (v.len(), &v) > (z.len(), &z) { break; }
        out.buf.extend_from_slice(sep);
    }
    out.buf.push(b'\n');
    out.flush();
    true
}

// All but the last two digits stay the same up to a hundred times. Write each
// line in a single overlapping store, leaving only the final separator to fix.
fn packed(mut x: usize, last: usize, step: usize, width: usize, sep: u8, end: bool) {
    const SIZE: usize = 128 << 10;
    let mut block = vec![0; SIZE + 16];
    let mut at = 0;
    if width < 2 {
        while x < 10 { block[at] = b'0' + x as u8; block[at + 1] = sep; at += 2; x += step; }
    }
    let mut row = [b'0'; 16];
    row[15] = sep;
    let mut hi = x / 100;
    let mut lo = x % 100;
    let mut left = (last - x) / step + 1;
    while left != 0 {
        let mut i = 13;
        let mut p = hi;
        while p != 0 { i -= 1; row[i] = b'0' + (p % 10) as u8; p /= 10; }
        let start = i.min(15 - width);
        let stride = 16 - start;
        let count = left.min((100 - lo).div_ceil(step));
        if at + count * stride > SIZE { cli::write(&block[..at]); at = 0; }
        left -= count;
        let shift = 8 * (stride - 3);
        let base = u128::from_le_bytes(row) >> (start * 8);
        if stride <= 8 && count == 100 {
            let mut tens = base as u64;
            let unit = 1u64 << shift;
            for _ in 0..10 {
                for j in 0..10 {
                    let v = tens + (j * (unit << 8));
                    block[at..at + 8].copy_from_slice(&v.to_le_bytes());
                    at += stride;
                }
                tens += unit;
            }
            hi += 1;
            continue;
        }
        for _ in 0..count {
            let pair = (lo / 10) | ((lo % 10) << 8);
            let v = base + ((pair as u128) << shift);
            if stride <= 8 { block[at..at + 8].copy_from_slice(&(v as u64).to_le_bytes()); }
            else { block[at..at + 16].copy_from_slice(&v.to_le_bytes()); }
            at += stride;
            lo += step;
        }
        hi += 1;
        lo = lo.wrapping_sub(100);
    }
    if end { block[at - 1] = b'\n'; }
    cli::write(&block[..at]);
}
