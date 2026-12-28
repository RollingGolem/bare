use super::*;

const HELP: &[u8] = b"[OPTION]... [TEMPLATE]
Create and print a unique file name. Use at least three Xs in the last component.
The default is tmp.XXXXXXXXXX in $TMPDIR or /tmp.
  -d, --directory     create a directory
  -u, --dry-run       only print a name (unsafe for later creation)
  -q, --quiet         suppress creation errors
  -p DIR, --tmpdir[=DIR]  use DIR or the default temporary directory
  -t                  prefer $TMPDIR to -p, require a single file name
      --suffix=SUFF   append SUFF after the Xs
";

// Keep unused random bytes for the next link or collision retry.
pub(super) struct Random { bytes: [u8; 256], left: usize }
impl Random {
    pub fn new() -> Self { Self { bytes: [0; 256], left: 0 } }
    pub fn fill(&mut self, out: &mut [u8]) -> Result<(), i32> {
        const DIGITS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        for dest in out {
            loop {
                if self.left == 0 {
                    let n = unsafe { sys::getrandom(self.bytes.as_mut_ptr(), self.bytes.len(), 0) };
                    if n < 0 && sys::errno() == sys::EINTR { continue; }
                    if n <= 0 { return Err(if n == 0 { 5 } else { sys::errno() }); }
                    self.left = n as usize;
                }
                self.left -= 1;
                let c = self.bytes[self.left];
                if c < 248 { *dest = DIGITS[c as usize % 62]; break; }
            }
        }
        Ok(())
    }
}

pub(super) fn main(args: Args) -> i32 {
    let mut o = opts!(args, b"p", "directory" b'd' 0, "quiet" b'q' 0, "dry-run" b'u' 0, "suffix" 258 1, "tmpdir" b'p' 2);
    let (mut dir, mut dry, mut quiet, mut legacy, mut prefix, mut suffix) = (false, false, false, false, None, None);
    while let Some((c, a)) = option(&mut o, HELP) {
        if c == 258 { suffix = a; continue; }
        match c as u8 {
            b'd' => dir = true, b'u' => dry = true, b'q' => quiet = true, b't' => legacy = true,
            b'p' => prefix = Some(a.unwrap_or_default()),
            b'V' => return about(),
            _ => o.invalid(c),
        }
    }
    if o.free.len() > 1 { usage_error(&[b"too many templates"]); }
    let template = o.free.first().copied().unwrap_or(b"tmp.XXXXXXXXXX");
    if suffix.is_some() && !template.ends_with(b"X") { die(1, &[b"with --suffix, template ", &quoted(template), b" must end in X"]); }
    let end = rt::memrchr(template, b'X').map_or(0, |k| k + 1);
    let suf = suffix.unwrap_or(if end == 0 { b"" } else { &template[end..] });
    if suf.contains(&b'/') { die(1, &[b"invalid suffix ", &quoted(suf), b", contains directory separator"]); }
    let n = template[..end].iter().rev().take_while(|&&c| c == b'X').count();
    if n < 3 { die(1, &[b"too few X's in template ", &quoted(template)]); }
    let mut path = [&template[..end], suf].concat();
    if legacy || prefix.is_some() || o.free.is_empty() {
        if legacy && path.contains(&b'/') { die(1, &[b"invalid template, ", &quoted(&path), b", contains directory separator"]); }
        if path.starts_with(b"/") { die(1, &[b"invalid template, ", &quoted(&path), b"; with --tmpdir, it may not be absolute"]); }
        let env = rt::getenv(b"TMPDIR").filter(|s| !s.is_empty());
        let p = prefix.filter(|s| !s.is_empty());
        let base = if legacy { env.or(p) } else { p.or(env) }.unwrap_or(b"/tmp");
        path = join(trim(base), &path);
    }
    let end = path.len() - suf.len();
    let fail = |e| {
        if !quiet { say(&[b"failed to create ", if dir { b"directory" } else { b"file" }, b" via template ", &quoted(&path), b": ", &sys::strerr(e)]); }
        1
    };
    let mut p = sys::cstr(&path);
    let start = if dry { 0 } else { rt::memrchr(&path, b'/').map_or(0, |k| k + 1) };
    let parent = if start == 0 { Fd(CWD) } else {
        match openat(CWD, &sys::cstr(&path[..start]), O_PATH | O_DIRECTORY, 0) { Ok(fd) => fd, Err(e) => return fail(e) }
    };
    let mut random = Random::new();
    for _ in 0..238328 {
        if let Err(e) = random.fill(&mut p[end - n..end]) { return fail(e); }
        let name = &p[start..];
        let made = if dry {
            match sys::stat_at(CWD, name, false) { Ok(_) => Err(EEXIST), Err(sys::ENOENT) => Ok(None), Err(e) => Err(e) }
        } else if dir {
            mkdirat(parent.0, name, 0o700).map(|_| openat(parent.0, name, O_PATH | O_DIRECTORY | O_NOFOLLOW, 0).ok())
        } else {
            openat(parent.0, name, sys::O_RDWR | sys::O_CREAT | sys::O_EXCL, 0o600).map(Some)
        };
        let held = match made { Ok(fd) => fd, Err(EEXIST) => continue, Err(e) => return fail(e) };
        if let Err(e) = sys::write_all(1, &[&p[..path.len()], b"\n"].concat()) {
            if let Some(old) = held.as_ref().and_then(|fd| sys::do_fstat(fd.0)) {
                if sys::stat_at(parent.0, name, false).is_ok_and(|s| same(&old, &s)) { let _ = unlinkat(parent.0, name, dir); }
            }
            if !quiet { say(&[b"write error: ", &sys::strerr(e)]); }
            return 1;
        }
        return 0;
    }
    fail(EEXIST)
}
