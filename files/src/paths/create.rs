use super::*;

const MKDIR: &[u8] = b"[OPTION]... DIRECTORY...
Create directories.
  -p, --parents       create missing parents, accept existing directories
  -m, --mode=MODE     set the final directory mode as in chmod
  -v, --verbose       name each directory created
  -Z, --context[=CTX] set the security context
";
const FIFO: &[u8] = b"[OPTION]... NAME...
Create named pipes.
  -m, --mode=MODE     set permissions as in chmod
  -Z, --context[=CTX] set the security context
";
const NODE: &[u8] = b"[OPTION]... NAME TYPE [MAJOR MINOR]
Create a FIFO (p), block device (b), or character device (c or u).
  -m, --mode=MODE     set permissions as in chmod
  -Z, --context[=CTX] set the security context
";

struct Mode { bits: u32, change: u32 }
fn octal(s: &[u8]) -> Option<u32> {
    let n = u32::from_str_radix(core::str::from_utf8(s).ok()?, 8).ok()?;
    (n <= 0o7777).then_some(n)
}
fn mode(s: &[u8], dir: bool, mask: u32) -> Option<Mode> {
    if s.first()?.is_ascii_digit() {
        let bits = octal(s)?;
        let change = if dir && s.len() < 5 { 0o1777 | bits } else { 0o7777 };
        return Some(Mode { bits, change });
    }
    let (mut bits, mut change) = (if dir { 0o777 } else { 0o666 }, 0);
    for clause in s.split(|&c| c == b',') {
        let k = clause.iter().take_while(|c| b"ugoa".contains(c)).count();
        let who = clause[..k].iter().fold(0, |m, c| m | match c { b'u' => 0o4700, b'g' => 0o2070, b'o' => 0o1007, _ => 0o7777 });
        let mut r = &clause[k..];
        if r.is_empty() { return None; }
        while let Some((&op, tail)) = r.split_first() {
            let n = tail.iter().take_while(|c| !b"+-=".contains(c)).count();
            let mut affected = if k == 0 { 0o7777 } else { who };
            let mut val = 0;
            if tail.first().is_some_and(u8::is_ascii_digit) {
                if k != 0 || n != tail.len() { return None; }
                val = octal(tail)?;
            } else {
                for &c in &tail[..n] {
                    val |= match c {
                        b'r' => 0o444, b'w' => 0o222, b'x' => 0o111, b's' => 0o6000, b't' => 0o1000,
                        b'X' => if dir || bits & 0o111 != 0 { 0o111 } else { 0 },
                        b'u' | b'g' | b'o' if n == 1 => (bits >> match c { b'u' => 6, b'g' => 3, _ => 0 } & 7) * 0o111,
                        _ => return None,
                    };
                }
                val &= if k == 0 { !mask } else { who };
                if dir { affected &= !0o6000 | val; }
            }
            match op {
                b'+' => bits |= val, b'-' => bits &= !val,
                b'=' => { bits = (bits & !affected) | val; change |= affected; }
                _ => return None,
            }
            change |= val;
            r = &tail[n..];
        }
    }
    Some(Mode { bits, change })
}

// fchmodat2 on a pinned descriptor also works on a directory with mode 000.
fn set_mode(fd: i32, bits: u32) -> Result<i32, i32> {
    result(unsafe { rt::call(452, fd as usize, c"".as_ptr() as usize, bits as usize, AT_EMPTY_PATH, 0, 0) })
}
impl Mode {
    fn initial(&self) -> u32 {
        // Avoid granting group/other write access before the special bits are set.
        if self.change & 0o6000 != 0 || self.bits & 0o1000 != 0 { self.bits & !0o022 } else { self.bits }
    }
    fn finish(&self, d: i32, p0: &[u8], kind: u32) -> Result<(), i32> {
        if self.change == 0 { return Ok(()); }
        let fd = openat(d, p0, O_PATH | O_NOFOLLOW, 0)?;
        let st = sys::do_fstat(fd.0).ok_or_else(sys::errno)?;
        if st.mode & sys::S_IFMT != kind { return Err(ESTALE); }
        if (st.mode ^ self.bits) & self.change == 0 { return Ok(()); }
        if st.uid != unsafe { sys::geteuid() } || st.mode & 0o777 & !self.initial() != 0 { return Err(ESTALE); }
        let bits = self.bits | (st.mode & 0o6000 & !self.change);
        set_mode(fd.0, bits)?;
        Ok(())
    }
}

pub(super) fn main(args: Args) -> i32 {
    let tool = cli::base(args[0]);
    let dir = tool == b"mkdir";
    let help = if dir { MKDIR } else if tool == b"mkfifo" { FIFO } else { NODE };
    let mut o = if dir { opts!(args, b"m", "context" b'Z' 2, "mode" b'm' 1, "parents" b'p' 0, "verbose" b'v' 0) }
                else { opts!(args, b"m", "context" b'Z' 2, "mode" b'm' 1) };
    let (mut raw, mut parents, mut verbose) = (None, false, None);
    while let Some((c, a)) = option(&mut o, help) {
        match c as u8 {
            b'Z' => cli::original(args),
            b'm' => raw = a,
            b'p' if dir => parents = true,
            b'v' if dir => verbose = Some(Verbose::new()),
            _ => o.invalid(c),
        }
    }
    if tool != b"mknod" { operands(&o.free); }
    if parents && !access_supported() || raw.is_some() && set_mode(-1, 0) != Err(EBADF) { cli::original(args); }
    let mask = if parents || raw.is_some() { unsafe { sys::umask(0) } } else { 0 };
    let m = match raw {
        None => Mode { bits: if dir { 0o777 } else { 0o666 }, change: 0 },
        Some(s) => match mode(s, dir, mask) {
            None if dir => die(1, &[b"invalid mode ", &quoted(s)]),
            None => die(1, &[b"invalid mode"]),
            Some(m) if !dir && m.bits > 0o777 => die(1, &[b"mode must specify only file permission bits"]),
            Some(m) if !dir => Mode { bits: m.bits, change: 0o777 },
            Some(m) => m,
        },
    };
    let mut failed = false;
    if dir {
        let leaf_mask = if raw.is_some() { 0 } else { mask };
        if leaf_mask != 0 { unsafe { sys::umask(leaf_mask) }; }
        let mut opts = Dirs { parents, verbose, mode: m, leaf_mask, parent_mask: mask & !0o300 };
        for path in o.free {
            if let Err((msg, name, e)) = opts.make(path) { say(&[msg, &quoted(name), b": ", &sys::strerr(e)]); failed = true; }
        }
    } else if tool == b"mknod" {
        let (kind, dev) = device(&o.free);
        if let Err(e) = node(o.free[0], &m, kind, dev) { die(1, &[&prefix(o.free[0]), b": ", &sys::strerr(e)]); }
    } else {
        for path in o.free {
            if let Err(e) = node(path, &m, sys::S_IFIFO, Some(0)) { say(&[b"cannot create fifo ", &named(path), b": ", &sys::strerr(e)]); failed = true; }
        }
    }
    failed as i32
}

struct Dirs { parents: bool, verbose: Option<Verbose>, mode: Mode, leaf_mask: u32, parent_mask: u32 }
const CREATE: &[u8] = b"cannot create directory ";
impl Dirs {
    fn created(&mut self, path: &[u8]) {
        if let Some(v) = &mut self.verbose { v.notice(b": created directory ", path); }
    }
    fn make<'a>(&mut self, path: &'a [u8]) -> Result<(), (&'static [u8], &'a [u8], i32)> {
        if self.parents && sys::is_dir(path) { return Ok(()); }
        let p = trim(path);
        let mut d = Fd(CWD);
        let mut at = 0;
        if self.parents {
            if self.mode.change == 0 && p.contains(&b'/') && mkdirat(CWD, &sys::cstr(p), 0o777).is_ok() {
                self.created(path);
                return Ok(());
            }
            while let Some(k) = sys::find_byte(&p[at..], b'/') {
                let end = at + k;
                if end == 0 && p.len() == 1 { break; }
                if end != 0 && p[at..end] != *b"." {
                    let part = sys::cstr(&p[at..end]);
                    if self.parent_mask != self.leaf_mask { unsafe { sys::umask(self.parent_mask) }; }
                    let made = mkdirat(d.0, &part, 0o777);
                    if self.parent_mask != self.leaf_mask { unsafe { sys::umask(self.leaf_mask) }; }
                    if made.is_ok() { self.created(&p[..end]); }
                    let flags = O_PATH | O_DIRECTORY | if made.is_ok() { O_NOFOLLOW } else { 0 };
                    d = openat(d.0, &part, flags, 0).map_err(|e| (CREATE, &p[..end], if e == sys::ENOENT { made.err().unwrap_or(e) } else { e }))?;
                    if unsafe { sys::faccessat(d.0, c"".as_ptr().cast(), 1, AT_EMPTY_PATH as i32 | 0x200) } < 0 { return Err((CREATE, &p[..end], sys::errno())); }
                } else if end == 0 {
                    d = openat(CWD, b"/\0", O_PATH | O_DIRECTORY, 0).map_err(|e| (CREATE, path, e))?;
                }
                at = end + 1;
                while p.get(at) == Some(&b'/') { at += 1; }
            }
        } else if self.mode.change != 0 {
            let (parent, base) = parent(p).map_err(|e| (CREATE, path, e))?;
            d = parent;
            at = p.len() - base.len();
        }
        let leaf = sys::cstr(&p[at..]);
        match mkdirat(d.0, &leaf, self.mode.initial()) {
            Ok(_) => {
                let result = self.mode.finish(d.0, &leaf, sys::S_IFDIR);
                self.created(path);
                result.map_err(|e| (&b"cannot change permissions of "[..], path, e))
            }
            Err(e) => {
                if self.parents {
                    match sys::stat_at(d.0, &leaf, true) {
                        Ok(s) if s.mode & sys::S_IFMT == sys::S_IFDIR => return Ok(()),
                        Err(n) if n != e && n != sys::ENOENT && n != ENOTDIR => return Err((b"cannot stat ", path, n)),
                        _ => (),
                    }
                }
                Err((CREATE, path, e))
            }
        }
    }
}

fn device(a: &[&[u8]]) -> (u32, Option<u32>) {
    operands(a);
    let fifo = a.get(1).is_some_and(|s| s.starts_with(b"p"));
    let n = if fifo { 2 } else { 4 };
    if a.len() != n {
        if a.len() < n { say(&[b"missing operand after ", &quoted(a.last().unwrap())]); }
        else { say(&[b"extra operand ", &quoted(a[n])]); }
        if a.len() == 2 { let _ = sys::write_all(2, b"Special files require major and minor device numbers.\n"); }
        if a.len() == 4 { let _ = sys::write_all(2, b"Fifos do not have major and minor device numbers.\n"); }
        usage1()
    }
    let kind = match a[1].first() {
        Some(b'p') => return (sys::S_IFIFO, Some(0)),
        Some(b'b') => 0o60000, Some(b'c' | b'u') => 0o20000,
        _ => usage_error(&[b"invalid device type ", &quoted(a[1])]),
    };
    let parse = |s: &[u8], which: &[u8]| {
        let t = space(s);
        let t = t.strip_prefix(b"+").unwrap_or(t);
        let (radix, digits) = match t {
            [b'0', b'x' | b'X', d @ ..] => (16, d),
            [b'0', b'b' | b'B', d @ ..] => (2, d),
            [b'0', ..] => (8, t),
            _ => (10, t),
        };
        core::str::from_utf8(digits).ok().filter(|s| !s.starts_with('+')).and_then(|s| u32::from_str_radix(s, radix).ok())
            .unwrap_or_else(|| die(1, &[b"invalid ", which, b" device number ", &quoted(s)]))
    };
    let (major, minor) = (parse(a[2], b"major"), parse(a[3], b"minor"));
    (kind, (major < 4096 && minor < 1 << 20).then_some((major << 8) | (minor & 255) | ((minor & !255) << 12)))
}
fn node(p: &[u8], mode: &Mode, kind: u32, dev: Option<u32>) -> Result<(), i32> {
    let dev = dev.ok_or(22)?;
    let (d, leaf) = if mode.change != 0 { parent(p)? } else { (Fd(CWD), p) };
    let name = sys::cstr(leaf);
    result(unsafe { rt::call(259, d.0 as usize, name.as_ptr() as usize, (kind | mode.bits) as usize, dev as usize, 0, 0) })?;
    mode.finish(d.0, &name, kind)
}
