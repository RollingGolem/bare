use super::*;

const LONG: &[Long] = &[
    Long("print-bytes", b'b' as u32, 0), Long("print-chars", b'c' as u32, 0),
    Long("ignore-initial", b'i' as u32, 1), Long("verbose", b'l' as u32, 0),
    Long("bytes", b'n' as u32, 1), Long("silent", b's' as u32, 0), Long("quiet", b's' as u32, 0),
    Long("version", b'v' as u32, 0), Long("help", 256, 0),
];
const HELP: &[u8] = b"Usage: cmp [OPTION]... FILE1 [FILE2 [SKIP1 [SKIP2]]]
Compare bytes. A missing FILE2 or - means standard input.

  -b, --print-bytes           show both differing bytes
  -i, --ignore-initial=N[:M]  skip N bytes in both files or N and M respectively
  -l, --verbose               list every differing position and octal byte pair
  -n, --bytes=N               compare at most N bytes
  -s, --quiet, --silent       only report the exit status
  -v, --version               show version
      --help                  show this help

Exit status is 0 for identical inputs, 1 for differences, 2 for trouble.
";

pub fn main(args: &[Arg]) -> i32 {
    let mut opt = Options::new(args, b"in", b"", LONG, usage);
    let (mut bytes, mut list, mut silent) = (false, false, false);
    let (mut skip, mut limit) = ([0; 2], usize::MAX);
    while let Some((c, a)) = opt.next() {
        if c == 256 { write(HELP); return 0; }
        match c as u8 {
            b'v' => return about(),
            b'b' | b'c' => bytes = true,
            b'l' => list = true,
            b's' => silent = true,
            b'n' => limit = limit.min(count(a.unwrap()).unwrap_or_else(|| bad(&[b"invalid --bytes value ", &q(a.unwrap())]))),
            b'i' => {
                let s = a.unwrap();
                let mut p = s.splitn(2, |&b| b == b':');
                let n = count(p.next().unwrap()).unwrap_or_else(|| invalid(s));
                skip[0] = skip[0].max(n);
                skip[1] = skip[1].max(p.next().map_or(skip[0], initial));
            }
            _ => opt.invalid(c),
        }
        if silent && list { bad(&[b"options -l and -s are incompatible"]); }
    }
    let f = opt.free;
    for (v, s) in skip.iter_mut().zip(f.iter().skip(2)) { *v = (*v).max(initial(s)); }
    operands(args, &f, 1, 4);
    let names = [f[0], *f.get(1).unwrap_or(&&b"-"[..])];
    let open = |name: &[u8]| {
        let file = Input::open(name)?;
        let info = sys::do_fstat(file.0).ok_or_else(sys::errno)?;
        Ok((file, info))
    };
    let fail = |name, e| { if !silent { error(name, e); } 2 };
    let (a, sa) = match open(names[0]) { Ok(x) => x, Err(e) => return fail(names[0], e) };
    if names[0] == names[1] && skip[0] == skip[1] { return 0; }
    let (b, sb) = match open(names[1]) { Ok(x) => x, Err(e) => return fail(names[1], e) };
    let files = [a, b];
    let stats = [sa, sb];
    let mut left = [limit; 2];
    let mut offset = [0; 2];
    for i in 0..2 {
        if skip[i] != 0 || files[i].0 == 0 {
            offset[i] = unsafe { sys::lseek(files[i].0, skip[i] as i64, 1) };
            if offset[i] >= 0 { skip[i] = 0; }
        }
        if stats[i].mode & sys::S_IFMT == sys::S_IFREG {
            left[i] = limit.min((stats[i].size as usize).saturating_sub(offset[i].max(0) as usize).saturating_sub(skip[i]));
        }
    }
    if (sa.dev, sa.ino, offset[0]) == (sb.dev, sb.ino, offset[1]) { return 0; }
    if !silent && sys::do_fstat(1).is_some_and(|s| s.mode & sys::S_IFMT == 0o020000 && s.rdev == 0x103) { silent = true; }
    if silent && left[0] != left[1] && offset.iter().all(|&x| x >= 0) && stats.iter().all(|s| s.mode & sys::S_IFMT == sys::S_IFREG) { return 1; }
    // Two differently positioned reads of redirected stdin share one fd.
    let shared = files[0].0 == files[1].0;
    let finish = |status| if shared { error(names[1], 9) } else { status };
    if shared && sa.mode & sys::S_IFMT == sys::S_IFREG && sa.size > 0 && offset[0].max(offset[1]) >= sa.size { return finish(0); }
    let mut buf = [vec![], vec![]];
    for i in 0..2 {
        if stats[i].mode & sys::S_IFMT == sys::S_IFDIR { return error(names[i], 21); }
        let mut n = skip[i];
        while n != 0 && n != i64::MAX as usize {
            let take = n.min(BLOCK);
            buf[i].clear();
            if let Err(e) = files[i].read(&mut buf[i], take) { return error(names[i], e); }
            if buf[i].len() < take { break; }
            n -= take;
        }
    }
    let width = left[0].min(left[1]).max(1).ilog10() as usize + 1;
    let mut out = Out::default();
    let quantum = sa.blksize.max(sb.blksize).clamp(1, BLOCK as i64) as usize;
    let stream = files.iter().any(|f| f.0 == 0) || stats.iter().any(|s| s.mode & sys::S_IFMT != sys::S_IFREG);
    let (mut pos, mut line, mut nl, mut last) = (0, 1, false, 0);
    while pos < limit {
        let want = (limit - pos).min(if stream || pos == 0 { quantum } else { BLOCK });
        for i in 0..2 {
            buf[i].clear();
            if skip[i] == i64::MAX as usize { continue; }
            let take = want.min((i64::MAX - offset[i].max(0)) as usize);
            if let Err(e) = files[i].read(&mut buf[i], take) { out.flush(); return error(names[i], e); }
        }
        let [a, b] = &buf;
        let n = a.len().min(b.len());
        let first = prefix(a, b);
        if !silent && !list { line += rt::count(&a[..first], b'\n'); }
        if first != n {
            if silent { return finish(1); }
            if !list {
                for name in names { out.put(name); out.put(b" "); }
                out.put(if bytes || locale::cur(0).utf8 { b"differ: byte " } else { b"differ: char " });
                out.num(pos + first + 1, 0); out.put(b", line "); out.num(line, 0);
                if bytes { out.put(b" is"); pair(&mut out, a[first], b[first], true, false); }
                out.put(b"\n"); out.flush(); return finish(1);
            }
            let mut j = first;
            while j < n {
                while j < n && a[j] != b[j] {
                    out.num(pos + j + 1, width);
                    pair(&mut out, a[j], b[j], bytes, true);
                    out.put(b"\n");
                    j += 1;
                }
                last = pos + j;
                j += prefix(&a[j..], &b[j..]);
            }
        }
        pos += n;
        if n != 0 { nl = a[n - 1] == b'\n'; }
        if n < want {
            if a.len() != b.len() {
                if silent { return finish(1); }
                let mut msg = [b"cmp: EOF on " as &[u8], &q(names[usize::from(b.len() == n)])].concat();
                if pos == 0 { msg.extend(b" which is empty"); }
                else {
                    msg.extend(format!(" after byte {pos}").bytes());
                    if !list { msg.extend(if nl { format!(", line {}", line - 1) } else { format!(", in line {line}") }.bytes()); }
                }
                msg.push(b'\n');
                let _ = sys::write_all(2, &msg);
                out.flush(); return finish(1);
            }
            break;
        }
    }
    out.flush();
    // GNU 3.12's -l status reflects only the final, short read.
    finish((last > pos - pos % quantum) as i32)
}

fn pair(o: &mut Out, x: u8, y: u8, show: bool, list: bool) {
    for (i, c) in [x, y].into_iter().enumerate() {
        o.put(&[b' ', if c >= 64 { b'0' + (c >> 6) } else { b' ' }, if c >= 8 { b'0' + (c >> 3 & 7) } else { b' ' }, b'0' + (c & 7)]);
        if show {
            let mut s = [b' '; 5];
            let mut k = 1;
            if c >= 128 { s[1..3].copy_from_slice(b"M-"); k += 2; }
            let c = c & 127;
            if c < 32 || c == 127 { s[k] = b'^'; k += 1; s[k] = c ^ 64; } else { s[k] = c; }
            o.put(&s[..if list && i == 0 { 5 } else { k + 1 }]);
        }
    }
}

fn invalid(s: &[u8]) -> ! { bad(&[b"invalid --ignore-initial value ", &q(s)]) }
fn initial(s: &[u8]) -> usize { count(s).unwrap_or_else(|| invalid(s)) }
fn count(s: &[u8]) -> Option<usize> {
    let mut t = s.trim_ascii_start();
    let neg = t.starts_with(b"-");
    if matches!(t.first(), Some(b'+' | b'-')) { t = &t[1..]; }
    let base = match t {
        [b'0', b'x' | b'X', ..] => { t = &t[2..]; 16 }
        [b'0', b'b' | b'B', ..] => { t = &t[2..]; 2 }
        [b'0', ..] => 8, _ => 10,
    };
    let mut n = 0usize;
    let start = t.len();
    while let Some(x) = t.first().and_then(|&x| (x as char).to_digit(base)) {
        n = n.saturating_mul(base as usize).saturating_add(x as usize);
        t = &t[1..];
    }
    if start == t.len() {
        if s.len() != t.len() || t.is_empty() { return None; }
        n = 1;
    }
    if neg && n != 0 { return None; }
    if !t.is_empty() {
        let power = b"KMGTPEZY".iter().position(|&x| x == if t[0] == b'k' { b'K' } else { t[0] })?;
        let unit = match &t[1..] { b"" | b"iB" => 1024, b"B" | b"D" => 1000, _ => return None };
        for _ in 0..=power { n = n.saturating_mul(unit); }
    }
    Some(n.min(i64::MAX as usize))
}
