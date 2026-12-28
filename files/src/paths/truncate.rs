use super::*;

const HELP: &[u8] = b"OPTION... FILE...
Change each file's size, creating missing files and discarding any excess data.
  -c, --no-create         skip missing files
  -o, --io-blocks         count I/O blocks instead of bytes
  -r, --reference=RFILE   start from RFILE's size
  -s, --size=SIZE         set size, or use + - < > / % to extend, reduce, cap,
                          set a minimum, round down, or round up
K, M, G, ... and KiB, MiB, GiB, ... use 1024. KB, MB, GB, ... use 1000.
";
fn size(s: &[u8], op: &mut u8) -> i64 {
    let mut s = space(s);
    if let [c @ (b'<' | b'>' | b'/' | b'%'), rest @ ..] = s { *op = *c; s = space(rest); }
    let invalid = || -> ! { die(1, &[b"Invalid number: ", &quoted(s)]) };
    let mut digits = s;
    let neg = s.starts_with(b"-");
    if neg || s.starts_with(b"+") {
        if *op != 0 { usage_error(&[b"multiple relative modifiers specified"]); }
        *op = b'+';
        digits = &s[1..];
        if !digits.first().is_some_and(u8::is_ascii_digit) { invalid(); }
    }
    let k = digits.iter().take_while(|c| c.is_ascii_digit()).count();
    let mut n = if k == 0 { 1 } else { digits[..k].iter().fold(0u64, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as u64)) };
    if let [unit, rest @ ..] = &digits[k..] {
        if unit.is_ascii_lowercase() && !b"kmgt".contains(unit) { invalid(); }
        let power = b"KMGTPEZYRQ".iter().position(|c| *c == unit.to_ascii_uppercase()).unwrap_or_else(|| invalid());
        let factor = match rest { b"" | b"iB" => 1024, b"B" | b"D" => 1000, _ => invalid() };
        for _ in 0..=power { n = n.saturating_mul(factor); }
    } else if k == 0 { invalid(); }
    if n > i64::MAX as u64 + neg as u64 { die(1, &[b"Invalid number: ", &quoted(s), b": ", &sys::strerr(75)]); }
    if n == 0 && matches!(*op, b'/' | b'%') { die(1, &[b"division by zero"]); }
    if neg { (n as i64).wrapping_neg() } else { n as i64 }
}

fn end(fd: i32) -> Result<i64, i32> {
    let n = unsafe { sys::lseek(fd, 0, 2) };
    if n < 0 { Err(sys::errno()) } else { Ok(n) }
}
fn reference(f: &[u8]) -> i64 {
    let st = sys::do_stat(f, true).unwrap_or_else(|| die(1, &[b"cannot stat ", &named(f), b": ", &sys::strerr(sys::errno())]));
    if st.mode & sys::S_IFMT == sys::S_IFREG { return st.size; }
    openat(CWD, &sys::cstr(f), sys::O_RDONLY, 0).and_then(|fd| end(fd.0))
        .unwrap_or_else(|e| die(1, &[b"cannot get the size of ", &named(f), b": ", &sys::strerr(e)]))
}

struct Change { op: u8, size: i64, base: Option<i64>, blocks: bool }
impl Change {
    fn apply(&self, fd: i32, file: &[u8]) -> bool {
        let mut n = self.size;
        let mut base = self.base.unwrap_or(0);
        let measure = self.base.is_none() && self.op != 0;
        if self.blocks || measure {
            let Some(st) = sys::do_fstat(fd) else { say(&[b"cannot stat ", &named(file), b": ", &sys::strerr(sys::errno())]); return false; };
            if self.blocks {
                let Some(bytes) = n.checked_mul(st.blksize) else {
                    say(&[format!("overflow in {} * {} byte blocks for file ", n, st.blksize).as_bytes(), &named(file)]); return false;
                };
                n = bytes;
            }
            if measure {
                base = if st.mode & sys::S_IFMT == sys::S_IFREG { st.size } else {
                    match end(fd) {
                        Ok(n) => n,
                        Err(e) => { say(&[b"cannot get the size of ", &named(file), b": ", &sys::strerr(e)]); return false; }
                    }
                };
            }
        }
        let size = match self.op {
            b'+' => base.checked_add(n),
            b'<' => Some(n.min(base)),
            b'>' => Some(n.max(base)),
            b'/' => Some(base - base % n),
            b'%' => base.checked_add((n - base % n) % n),
            _ => Some(n),
        };
        let Some(size) = size else { say(&[b"overflow extending size of file ", &named(file)]); return false; };
        let size = size.max(0);
        if let Err(e) = result(unsafe { rt::call(77, fd as usize, size as usize, 0, 0, 0, 0) }) {
            say(&[b"failed to truncate ", &named(file), b" at ", size.to_string().as_bytes(), b" bytes: ", &sys::strerr(e)]); return false;
        }
        true
    }
}
pub(super) fn main(args: Args) -> i32 {
    let mut o = opts!(args, b"rs", "no-create" b'c' 0, "io-blocks" b'o' 0, "reference" b'r' 1, "size" b's' 1);
    let (mut create, mut blocks, mut from, mut op, mut n) = (true, false, None, 0, None);
    while let Some((c, a)) = option(&mut o, HELP) {
        match c as u8 {
            b'c' => create = false, b'o' => blocks = true, b'r' => from = a,
            b's' => n = Some(size(a.unwrap(), &mut op)),
            _ => o.invalid(c),
        }
    }
    if from.is_none() && n.is_none() { usage_error(&[b"you must specify either ", &quoted(b"--size"), b" or ", &quoted(b"--reference")]); }
    if from.is_some() && n.is_some() && op == 0 { usage_error(&[b"you must specify a relative ", &quoted(b"--size"), b" with ", &quoted(b"--reference")]); }
    if blocks && n.is_none() { usage_error(&[&quoted(b"--io-blocks"), b" was specified but ", &quoted(b"--size"), b" was not"]); }
    if o.free.is_empty() { usage_error(&[b"missing file operand"]); }
    let base = from.map(reference);
    let change = Change { op, size: n.or(base).unwrap(), base, blocks };
    let flags = sys::O_WRONLY | 0o4000 | if create { sys::O_CREAT } else { 0 }; // O_NONBLOCK
    let mut failed = false;
    for f in o.free {
        match openat(CWD, &sys::cstr(f), flags, 0o666) {
            Err(sys::ENOENT) if !create => (),
            Err(e) => { say(&[b"cannot open ", &named(f), b" for writing: ", &sys::strerr(e)]); failed = true; }
            Ok(fd) => {
                failed |= !change.apply(fd.0, f);
                if let Err(e) = fd.finish() { say(&[b"failed to close ", &named(f), b": ", &sys::strerr(e)]); failed = true; }
            }
        }
    }
    failed as i32
}
