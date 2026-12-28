// Keep both the input and its directory pinned while the script runs.
use alloc::borrow::Cow;
use bare::{cli, fs::{self, Fd, Io, CWD}, path, prelude::*, rt, sys};

pub fn follow(file: &'static [u8]) -> Cow<'static, [u8]> {
    let mut p = Cow::Borrowed(file);
    for n in 0..=40 {
        match path::readlink(&p) {
            Err(22) => return p, // EINVAL: not a symlink
            Err(e) => cli::die(4, &[b"couldn't readlink ", &p, b": ", &sys::strerr(e)]),
            Ok(_) if n == 40 => cli::die(4, &[b"couldn't follow symlink ", file, b": ", &sys::strerr(40)]),
            Ok(target) if target.starts_with(b"/") => p = Cow::Owned(target),
            Ok(target) => {
                let at = p.len() - cli::base(&p).len();
                let path = p.to_mut();
                path.truncate(at);
                path.extend(target);
            }
        }
    }
    unreachable!()
}

fn backup(f: &[u8], suffix: &[u8]) -> Option<Vec<u8>> {
    match suffix {
        b"" | b"*" => None,
        _ if suffix.contains(&b'*') => Some(suffix.split(|&c| c == b'*').collect::<Vec<_>>().join(f)),
        _ => Some([f, suffix].concat()),
    }
}

const NOREPLACE: usize = 1;
fn rename(dir: i32, from: &[u8], to_dir: i32, to: &[u8], flags: usize) -> Io<()> {
    fs::check(unsafe { rt::call(316, dir as usize, sys::cstr(from).as_ptr() as usize, to_dir as usize, sys::cstr(to).as_ptr() as usize, flags, 0) }).map(drop)
}

const EFTYPE: i32 = 134;
fn regular(dir: i32, path: &[u8], flags: i32) -> Io<Fd> {
    let mode = if flags & sys::O_CREAT == 0 { 0 } else { 0o666 };
    let name = sys::cstr(path);
    // OPENAT2_REGULAR rejects devices and FIFOs before opening them.
    let how = [(flags | sys::O_CLOEXEC) as u64 | 1 << 32, mode, 0];
    let fd = unsafe { rt::call(437, dir as usize, name.as_ptr() as usize, how.as_ptr() as usize, 24, 0, 0) };
    if !matches!(fd, -22 | -38) { return fs::check(fd).map(|n| Fd(n as i32)); }
    if let Ok(s) = sys::stat_at(dir, &name, true) {
        if fs::kind(&s) != sys::S_IFREG {
            return Err(if fs::kind(&s) == sys::S_IFDIR && mode != 0 { 21 } else { EFTYPE });
        }
    }
    fs::open(dir, path, flags | 0o4400, mode as u32) // O_NONBLOCK | O_NOCTTY
}

fn copy(src: &Fd, dir: i32, path: &[u8], expected: Option<fs::Id>) -> Io<()> {
    let input = src.stat()?;
    let flags = sys::O_WRONLY | if expected.is_none() { sys::O_CREAT } else { 0 };
    let out = regular(dir, path, flags).map_err(|e| if e == EFTYPE { 22 } else { e })?;
    let dest = out.stat()?;
    if fs::kind(&dest) != sys::S_IFREG { return Err(22); }
    if expected.is_some_and(|id| id != fs::id(&dest)) { return Err(116); }
    if fs::id(&dest) == fs::id(&input) { return Ok(()); }
    let size = input.size as usize;
    let mut at = fs::send(src.0, out.0, 0, size)?;
    if at < size {
        let mut buf = vec![0; (size - at).min(128 << 10)];
        while at < size {
            let n = buf.len().min(size - at);
            fs::pread(src.0, at, &mut buf[..n])?;
            sys::write_all(out.0, &buf[..n])?;
            at += n;
        }
    }
    // Leave the old tail intact until the entire replacement has been written.
    if input.size < dest.size || size == 0 { out.truncate(input.size)?; }
    out.finish()
}

fn attr(fd: i32, name: &[u8]) -> Io<Vec<u8>> {
    let mut v = Vec::<u8>::with_capacity(256);
    loop {
        let n = unsafe { rt::call(193, fd as usize, name.as_ptr() as usize, v.as_mut_ptr() as usize, v.capacity(), 0, 0) };
        if matches!(n, -61 | -95) { return Ok(vec![]); }
        if n == -34 && v.capacity() < 65536 { v.reserve(65536); continue; }
        unsafe { v.set_len(fs::check(n)?) };
        return Ok(v);
    }
}

fn permissions(src: &Fd, dst: &Fd, st: &sys::Stat, nonempty: bool) -> Io<()> {
    let owner = unsafe { rt::call(93, dst.0 as usize, st.uid as usize, st.gid as usize, 0, 0, 0) };
    if owner < 0 { unsafe { rt::call(93, dst.0 as usize, usize::MAX, st.gid as usize, 0, 0, 0); } }
    let mut mode = st.mode & 0o7777;
    if nonempty || owner < 0 { mode &= if mode & 0o010 != 0 { !0o6000 } else { !0o4000 }; }
    for name in [b"security.selinux\0".as_slice(), b"system.posix_acl_access\0"] {
        let v = attr(src.0, name)?;
        if v.is_empty() && name == b"security.selinux\0" { continue; }
        if attr(dst.0, name)? == v { continue; }
        if !v.is_empty() {
            fs::check(unsafe { rt::call(190, dst.0 as usize, name.as_ptr() as usize, v.as_ptr() as usize, v.len(), 0, 0) })?;
        } else if name.starts_with(b"system.") {
            fs::check(unsafe { rt::call(199, dst.0 as usize, name.as_ptr() as usize, 0, 0, 0, 0) })?;
        }
    }
    fs::check(unsafe { rt::call(91, dst.0 as usize, mode as usize, 0, 0, 0, 0) }).map(drop)
}

struct Temp { dir: Fd, path: Vec<u8>, linked: Option<fs::Id> }
impl Temp {
    fn leaf(&self) -> &[u8] { cli::base(&self.path) }
    fn unique<T>(&mut self, mut make: impl FnMut(&Fd, &[u8]) -> Io<T>) -> Io<T> {
        let mut bytes = [0u8; 6];
        for _ in 0..128 {
            if unsafe { sys::getrandom(bytes.as_mut_ptr(), 6, 0) } != 6 { return Err(5); }
            for c in &mut bytes { *c = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"[*c as usize % 62]; }
            let n = self.path.len();
            self.path[n-6..].copy_from_slice(&bytes);
            match make(&self.dir, self.leaf()) { Err(17) => continue, r => return r }
        }
        Err(17)
    }
    fn current(&self) -> bool {
        sys::stat_at(self.dir.0, &sys::cstr(self.leaf()), false).is_ok_and(|s| Some(fs::id(&s)) == self.linked)
    }
    fn remove(&mut self) -> Io<()> {
        if !self.current() { return Err(116); }
        fs::check(unsafe { rt::call(263, self.dir.0 as usize, sys::cstr(self.leaf()).as_ptr() as usize, 0, 0, 0, 0) })?;
        self.linked = None;
        Ok(())
    }
    fn stage(&mut self, by_copy: bool) -> Io<Fd> {
        // Anonymous files disappear even on an interrupted edit.
        if let Ok(fd) = fs::open(self.dir.0, b".", 0o20200000 | sys::O_RDWR, 0o600) { return Ok(fd); }
        let fd = self.unique(|d, p| fs::open(d.0, p, sys::O_RDWR | sys::O_CREAT | sys::O_EXCL, 0o600))?;
        let st = fd.stat().inspect_err(|_| {
            // Retry only for safe cleanup. An unidentified path must not be removed.
            self.linked = fd.stat().ok().map(|s| fs::id(&s));
        })?;
        self.linked = Some(fs::id(&st));
        if by_copy { self.remove()?; }
        Ok(fd)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if self.linked.is_some() { let _ = self.remove(); }
    }
}

fn revision(s: &sys::Stat) -> (i64, i64, i64) { (s.size, s.mtime, s.mtimensec) }

pub struct Edit { tmp: Temp, pub input: Fd, pub out: Fd, original: (i64, i64, i64), by_copy: bool }
impl Edit {
    pub fn path(&self) -> &[u8] { &self.tmp.path }
    pub fn start(name: &[u8], by_copy: bool) -> Io<Self> {
        let input = match regular(CWD, name, sys::O_RDONLY) {
            Err(EFTYPE) => cli::die(4, &[b"couldn't edit ", name, b": not a regular file"]),
            r => r?,
        };
        let st = input.stat().unwrap_or_else(|e| cli::die(4, &[b"couldn't stat ", name, b": ", &sys::strerr(e)]));
        if fs::kind(&st) != sys::S_IFREG { cli::die(4, &[b"couldn't edit ", name, b": not a regular file"]) }
        let parent = path::dir(name);
        let path = [parent, b"/sedXXXXXX"].concat();
        let dir = fs::open(CWD, parent, fs::PATH | fs::DIRECTORY, 0)
            .unwrap_or_else(|e| cli::die(4, &[b"couldn't open temporary file ", &path, b": ", &sys::strerr(e)]));
        let mut tmp = Temp { dir, path, linked: None };
        let out = match tmp.stage(by_copy) {
            Ok(fd) => fd,
            Err(e) => {
                let path = tmp.path.clone();
                drop(tmp);
                cli::die(4, &[b"couldn't open temporary file ", &path, b": ", &sys::strerr(e)])
            }
        };
        Ok(Self { tmp, input, out, original: revision(&st), by_copy })
    }
    pub fn finish(mut self, name: &[u8], suffix: &[u8]) -> Result<(), Vec<u8>> {
        let tmp = &mut self.tmp;
        let src = self.input;
        let dir = tmp.dir.0;
        let leaf = cli::base(name);
        let backup = backup(name, suffix);
        let (backup_dir, backup_leaf) = match backup.as_deref() {
            Some(b) if !b.ends_with(b"/") && path::dir(b) == path::dir(name) => (dir, cli::base(b)),
            _ => (CWD, backup.as_deref().unwrap_or_default()),
        };
        let err = |what: &[u8], e| [what, name, b": ", &sys::strerr(e)].concat();
        let st = src.stat().map_err(|e| err(b"couldn't stat ", e))?;
        let target = sys::stat_at(dir, &sys::cstr(leaf), true).map_err(|e| err(b"couldn't stat ", e))?;
        if fs::id(&target) != fs::id(&st) || revision(&target) != self.original { return Err(err(b"couldn't edit ", 116)); }
        let failed = |a: &[u8], b: &[u8], e| {
            let op: &[u8] = if self.by_copy { b"cannot copy " } else { b"cannot rename " };
            [op, a, b" to ", b, b": ", &sys::strerr(e)].concat()
        };
        if self.by_copy {
            if let Some(b) = &backup { copy(&src, backup_dir, backup_leaf, None).map_err(|e| failed(name, b, e))?; }
            src.finish().map_err(|e| err(b"couldn't close ", e))?;
            copy(&self.out, dir, leaf, Some(fs::id(&st))).map_err(|e| failed(&tmp.path, name, e))?;
            return self.out.finish().map_err(|e| err(b"couldn't close ", e));
        }
        let data = self.out.stat().map_err(|e| err(b"couldn't stat ", e))?;
        permissions(&src, &self.out, &st, data.size != 0).map_err(|e| err(b"couldn't set permissions on ", e))?;
        src.finish().map_err(|e| err(b"couldn't close ", e))?;
        if tmp.linked.is_none() {
            tmp.unique(|d, p| self.out.link(d, p)).map_err(|e| failed(&tmp.path, name, e))?;
            tmp.linked = Some(fs::id(&data));
        }
        self.out.finish().map_err(|e| err(b"couldn't close ", e))?;
        if !tmp.current() { return Err(failed(&tmp.path, name, 116)); }
        let install = |flags| rename(dir, tmp.leaf(), dir, leaf, flags);
        let result = if let Some(b) = &backup {
            rename(dir, leaf, backup_dir, backup_leaf, 0).map_err(|e| failed(name, b, e))?;
            // Don't replace a new arrival. A backup already hard-linked to the
            // input makes the first rename a no-op and leaves the original here.
            match install(NOREPLACE) {
                Err(17) if sys::stat_at(dir, &sys::cstr(leaf), true).is_ok_and(|s| fs::id(&s) == fs::id(&st)) => install(0),
                r => r,
            }
        } else { install(0) };
        if let Err(e) = result {
            if backup.is_some() { let _ = rename(backup_dir, backup_leaf, dir, leaf, NOREPLACE); }
            return Err(failed(&tmp.path, name, e));
        }
        tmp.linked = None;
        Ok(())
    }
}
