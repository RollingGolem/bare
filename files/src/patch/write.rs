use super::*;

pub(super) struct Staged<'a> {
    dir: &'a Fd, name: &'a [u8], tmp: Fd, old: Option<Stat>, key: Vec<u8>, watch: Fd,
    files: &'a [Patched<'a>], mode: Option<u32>, size: usize,
}

// Accept only ordinary files with no extra attributes except an identical SELinux label.
fn label(fd: i32, buf: &mut [u8; 512]) -> Option<&[u8]> {
    let n = fs::check(unsafe { rt::call(196, fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) }).ok()?;
    if n == 0 { return Some(&[]); }
    if &buf[..n] != b"security.selinux\0" { return None; }
    let n = fs::check(unsafe { rt::call(193, fd as usize, c"security.selinux".as_ptr() as usize,
        buf.as_mut_ptr() as usize, buf.len(), 0, 0) }).ok()?;
    Some(&buf[..n])
}

fn attributes(fd: i32) -> Option<(u64, [u32; 7])> {
    let mut flags = 0u64;
    let mut x = [0; 7];
    // FS_IOC_GETFLAGS and FS_IOC_FSGETXATTR, including the project ID.
    fs::check(unsafe { rt::call(16, fd as usize, 0x80086601, &mut flags as *mut _ as usize, 0, 0, 0) }).ok()?;
    fs::check(unsafe { rt::call(16, fd as usize, 0x801c581f, x.as_mut_ptr() as usize, 0, 0, 0) }).ok()?;
    x[2] = 0; // extent count
    Some((flags, x))
}

pub(super) fn stage<'a>(dir: &'a Fd, name: &'a [u8], files: &'a [Patched<'a>], output: bool) -> Option<Staged<'a>> {
    let st = dir.stat().ok()?;
    if st.uid != unsafe { sys::geteuid() } || st.mode & 0o7022 != 0 { return None; }
    dir.plain()?;
    let size = files.iter().map(|f| f.result.len).sum::<usize>();
    let mut limit = [0; 2];
    if unsafe { sys::getrlimit(1, &mut limit) } != 0 || limit[0] < size as u64 { return None; }
    let file = if output { None } else { files.first() };
    let src = file.and_then(|f| f.old.as_ref());
    let old = src.map(|s| s.stat);
    let mode = old.map(|s| s.mode & 0o777).or_else(|| file?.mode);
    let create = if output || old.is_some() { 0o600 } else { 0o666 };
    let mut key = Vec::new();
    let mut watch = Fd(-1);
    if let Some(s) = old {
        if s.nlink != 1 || s.mode & 0o7000 != 0 || s.uid != st.uid { return None; }
        let mut random = [0; 8];
        if unsafe { sys::getrandom(random.as_mut_ptr(), random.len(), 0) } != 8 { return None; }
        key.extend(b".patch-");
        key.extend(bare::num::digits(u64::from_ne_bytes(random), &mut [0; 20]));
    } else if output && exists(dir, name)? { return None; }
    let tmp = fs::open(dir.0, b".", 0o20200000 | sys::O_WRONLY, create).ok()?; // O_TMPFILE
    if let Some(src) = src {
        // Exchange resets ctime, so watch for a same-size edit that restores mtime.
        watch = Fd(fs::check(unsafe { rt::call(294, 0o2004000, 0, 0, 0, 0, 0) }).ok()? as i32);
        let fd = [&b"/proc/self/fd/"[..], bare::num::digits(src.fd.0 as u64, &mut [0; 20]), b"\0"].concat();
        fs::check(unsafe { rt::call(254, watch.0 as usize, fd.as_ptr() as usize, 0xe, 0, 0, 0) }).ok()?;
        let s = &src.stat;
        let t = tmp.stat().ok()?;
        if (s.uid, s.gid) != (t.uid, t.gid) || attributes(src.fd.0)? != attributes(tmp.0)?
            || label(src.fd.0, &mut [0; 512])? != label(tmp.0, &mut [0; 512])? { return None; }
    }
    Some(Staged { dir, name, tmp, old, key, watch, files, mode, size })
}

impl Staged<'_> {
    pub fn fill(&self) -> Option<()> {
        for file in self.files { file.result.write(self.tmp.0, file.old.as_ref()).ok()?; }
        if let Some(mode) = self.mode { self.tmp.chmod(mode).ok()?; }
        let s = self.tmp.stat().ok()?;
        (s.size as usize == self.size && self.mode.is_none_or(|mode| s.mode & 0o7777 == mode)).then_some(())
    }

    pub fn publish(self) -> Io<()> {
        let Self { dir, name, tmp, old, key, watch, files, .. } = self;
        let Some(old) = old else {
            tmp.link(dir, name)?;
            return tmp.finish();
        };
        // Exchange leaves the displaced inode available to verify before unlinking it.
        let (path, backup) = (sys::cstr(name), sys::cstr(&key));
        let mut new = tmp.stat()?;
        new.nlink = 1;
        let at = |p: &[u8]| sys::stat_at(dir.0, p, false);
        let version = |s: Stat| (fs::id(&s), s.nlink, s.mode, s.uid, s.gid, s.size, s.mtime, s.mtimensec);
        let matches = |p: &[u8], s: Stat| at(p).is_ok_and(|now| version(now) == version(s));
        let d = dir.0 as usize;
        let swap = || fs::check(unsafe { rt::call(316, d, backup.as_ptr() as usize, d, path.as_ptr() as usize, 2, 0) }).map(drop);
        let unlink = || fs::check(unsafe { rt::call(263, d, backup.as_ptr() as usize, 0, 0, 0, 0) }).map(drop);

        // Defer termination only while the scratch name is visible.
        let mut mask = 0u64;
        fs::check(unsafe { rt::call(14, 0, &!0u64 as *const _ as usize, &mut mask as *mut _ as usize, 8, 0, 0) })?;
        let result = (|| {
            tmp.link(dir, &key)?;
            let exchange = tmp.finish().and_then(|_| {
                let now = at(&path)?;
                if version(now) != version(old) || (now.ctime, now.ctimensec) != (old.ctime, old.ctimensec)
                    || !matches(&backup, new) { return Err(116); }
                swap()
            });
            if let Err(e) = exchange {
                if matches(&backup, new) { unlink()?; }
                return Err(e);
            }
            let mut event = sys::Pollfd { fd: watch.0, events: 1, revents: 0 };
            if !matches(&backup, old) || !matches(&path, new) || unsafe { sys::poll(&mut event, 1, 0) } != 0 {
                if matches(&path, new) {
                    swap()?;
                    if matches(&backup, new) { unlink()?; }
                }
                return Err(116);
            }
            unlink()
        })();
        unsafe { rt::call(14, 2, &mask as *const _ as usize, 0, 8, 0, 0); }
        if result.is_err() && !matches!(at(&backup), Err(sys::ENOENT)) {
            cli::say(&[b"check retained file ", path::dir(files[0].name), b"/", &key]);
        }
        result
    }
}
