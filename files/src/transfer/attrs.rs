use super::*;

const LABEL: &[u8] = b"security.selinux\0";
const ACL: &[u8] = b"system.posix_acl_access\0";
const DEFAULT_ACL: &[u8] = b"system.posix_acl_default\0";

#[derive(PartialEq)]
pub enum Target { New, Existing, Parent }

/// Linux bounds both the names list and each attribute at 64 KiB.
fn read_attr(buf: &mut Vec<u8>, read: impl Fn(*mut u8, usize) -> isize) -> Io<()> {
    buf.clear();
    loop {
        let r = read(buf.as_mut_ptr(), buf.capacity());
        if r == -34 && buf.capacity() < 65536 { buf.reserve(65536); continue; }
        check(r)?;
        if r as usize > buf.capacity() { return Err(34); }
        unsafe { buf.set_len(r as usize); }
        return Ok(());
    }
}
// Linux rejects O_PATH in f*xattr. Its proc entry still names the pinned inode.
fn proc_fd(fd: i32) -> Vec<u8> { format!("/proc/self/fd/{fd}\0").into_bytes() }
fn get(fd: i32, key: &[u8], buf: &mut Vec<u8>) -> Io<()> {
    read_attr(buf, |p, n| {
        let r = if key.is_empty() { call!(196, fd, p, n) } else { call!(193, fd, key.as_ptr(), p, n) };
        if r != -9 { return r; }
        if key.is_empty() { call!(194, proc_fd(fd).as_ptr(), p, n) } else { call!(191, proc_fd(fd).as_ptr(), key.as_ptr(), p, n) }
    })
}
pub type Policy = Vec<(bare::pattern::Pat, bool)>;
pub fn policy() -> Option<Policy> {
    let conf = sys::read_file(b"/etc/xattr.conf").ok()?;
    let mut rules = vec![];
    for line in conf.split(|&c| c == b'\n') {
        let data = line.split(|&c| c == b'#').next()?;
        let mut fields = data.split(|c| c.is_ascii_whitespace()).filter(|s| !s.is_empty());
        let Some(pattern) = fields.next() else { continue };
        let mode = match fields.next()? { b"skip" => false, b"permissions" => true, _ => return None };
        if fields.next().is_some() || pattern.contains(&0) || pattern.contains(&b'\\') { return None; }
        rules.push((bare::pattern::Pat::name(pattern, false), mode));
    }
    Some(rules)
}
fn set(fd: &Fd, key: &[u8], value: &[u8]) -> Io<()> {
    let r = call!(190, fd.0, key.as_ptr(), value.as_ptr(), value.len(), 0);
    check(if r == -9 { call!(188, proc_fd(fd.0).as_ptr(), key.as_ptr(), value.as_ptr(), value.len(), 0) } else { r })
}
fn clear_acl(fd: &Fd) -> Io<()> {
    let r = call!(199, fd.0, ACL.as_ptr());
    match check(if r == -9 { call!(197, proc_fd(fd.0).as_ptr(), ACL.as_ptr()) } else { r }) { Err(61 | 95) => Ok(()), r => r }
}
fn attributes(input: &Fd, output: &Fd, dst: &Path, f: &Flags, rules: &Policy) -> Done {
    let mut keys = Vec::with_capacity(512);
    let mut value = Vec::with_capacity(512);
    match get(input.0, b"", &mut keys) {
        Err(95) => return Ok(()),
        Err(e) => return Err(dst.err(b"listing attributes of", e)),
        Ok(()) => {}
    }
    let mut result = Ok(());
    // Ordinary attributes need write permission. An ACL can take it away.
    if f.has(XATTR) { for key in keys.split_inclusive(|c| *c == 0) {
        if matches!(key, ACL | DEFAULT_ACL) && f.has(MODE) || key == LABEL && f.has(CONTEXT) { continue; }
        let name = &key[..key.len()-1];
        if let Some((_, mode)) = rules.iter().find(|(pat, _)| pat.matches(name)) {
            if !mode || !f.has(MODE) { continue; }
        }
        if let Err(e) = get(input.0, key, &mut value).and_then(|_| set(output, key, &value)) {
            if f.require_xattr || (!f.archive || f.attrs_only) && e != 95 {
                // GNU libattr quotes both fields through the same buffer.
                let name = named(name);
                say(&[b"setting attribute ", &name, b" for ", &name, b": ", &sys::strerr(e)]);
            }
            if f.require_xattr { result = Err(()); }
        }
    } }
    if f.has(MODE) {
        for key in keys.split_inclusive(|c| *c == 0).filter(|k| *k == ACL || *k == DEFAULT_ACL) {
            if let Err(e) = get(input.0, key, &mut value).and_then(|_| set(output, key, &value)) {
                if e != 95 { return Err(dst.err(b"preserving permissions for", e)); }
            }
        }
    }
    result
}

impl Run {
    /// Set the creation label on this thread only. No later exec or unrelated file creation.
    pub fn label(&mut self, src: &Path, follow: bool, fd: Option<&Fd>) -> Done {
        if !self.f.has(CONTEXT) { return Ok(()); }
        let mut v = Vec::with_capacity(256);
        if let Some(fd) = fd.filter(|_| !follow) { let _ = get(fd.0, LABEL, &mut v); }
        else {
            let _ = read_attr(&mut v, |p, n| {
                let args = [p as u64, n as u64];
                call!(464, src.dir, src.ptr(), 0x100, LABEL.as_ptr(), args.as_ptr(), 16)
            });
        }
        if v == self.label { return Ok(()); }
        let attr = Path::new(b"/proc/thread-self/attr/fscreate");
        let r = attr.open(sys::O_WRONLY, 0).and_then(|out| check(call!(1, out.0, v.as_ptr(), v.len())));
        match r {
            Ok(()) => self.label = v,
            Err(e) if !self.label.is_empty() => return Err(src.err(b"cannot change creation context for", e)),
            Err(e) if !self.f.archive && e != 95 => src.err(b"cannot set creation context for", e),
            _ => {}
        }
        Ok(())
    }

    pub fn create_mode(&self, s: &Stat) -> u32 {
        if self.f.install { 0o600 }
        else {
            let m = s.mode & if self.f.has(OWNER | MODE) { 0o700 } else { 0o777 };
            if self.f.has(XATTR) { m | 0o200 } else { m }
        }
    }

    pub fn install_mode(&self, dst: &Path, out: &Fd) -> Done {
        if self.f.uid.is_some() || self.f.gid.is_some() {
            out.chown(self.f.uid.unwrap_or(!0), self.f.gid.unwrap_or(!0)).map_err(|e| dst.err(b"cannot change ownership of", e))?;
        }
        let mut mode = self.f.mode;
        if self.f.dirs && self.f.mode_bits != 0o7777 {
            let old = out.stat().map_err(|e| dst.err(b"cannot stat", e))?.mode & 0o7777;
            mode |= old & !self.f.mode_bits;
            if mode == old { return Ok(()); }
        }
        out.chmod(mode).map_err(|e| dst.err(b"cannot change permissions of", e))
    }

    pub fn metadata(&self, s: &Stat, input: Option<&Fd>, dst: &Path, out: &Fd, new: bool) -> Done {
        self.preserve(s, input, dst, out, if new { Target::New } else { Target::Existing }, &self.f)
    }

    pub fn preserve(&self, s: &Stat, input: Option<&Fd>, dst: &Path, out: &Fd, target: Target, f: &Flags) -> Done {
        let new = target == Target::New;
        if f.has(TIMES) { out.times(s).map_err(|e| dst.err(b"preserving times for", e))?; }
        if f.install {
            clear_acl(out).map_err(|e| dst.err(b"setting permissions for", e))?;
            return self.install_mode(dst, out);
        }
        let mut mode = s.mode & 0o7777;
        if f.has(OWNER) {
            let d = out.stat().map_err(|e| dst.err(b"cannot stat", e))?;
            if (s.uid, s.gid) != (d.uid, d.gid) {
                // Do not expose the old permissions to a new owning group.
                if target == Target::Existing && f.has(MODE) && kind(s) != SYM {
                    out.chmod(d.mode & mode & 0o700).and_then(|_| clear_acl(out))
                        .map_err(|e| dst.err(b"clearing permissions for", e))?;
                }
                match out.chown(s.uid, s.gid) {
                    Ok(()) => {}
                    Err(1 | 22) => {
                        mode &= if target == Target::Parent { !0o6000 } else { !0o7000 };
                        if s.gid != d.gid { let _ = out.chown(!0, s.gid); }
                    }
                    Err(e) => return Err(dst.err(b"preserving ownership for", e)),
                }
            }
        }
        if kind(s) == SYM { return Ok(()); }
        if !new && !self.label.is_empty() && f.has(CONTEXT) {
            if let Err(e) = set(out, LABEL, &self.label) { if !f.archive && e != 95 { dst.err(b"preserving context for", e); } }
        }
        let perms = |e| dst.err(b"preserving permissions for", e);
        let added_write = new && f.has(XATTR) && kind(s) == REG && mode & 0o200 == 0;
        if added_write && self.mask & 0o200 != 0 { out.chmod(0o200).map_err(perms)?; }
        let attrs = if let Some(input) = input.filter(|_| f.has(MODE | XATTR)) { attributes(input, out, dst, f, &self.rules) } else { Ok(()) };
        if f.has(MODE) { out.chmod(mode).map_err(perms)?; }
        else if new && f.no_mode {
            clear_acl(out).map_err(perms)?;
            let base = match kind(s) {
                DIR if out.stat().map_err(perms)?.mode & 0o2000 != 0 => 0o2777,
                DIR => 0o777 | mode & 0o1000,
                0o140000 => 0o777,
                _ => 0o666,
            };
            out.chmod(base & !self.mask).map_err(perms)?;
        } else if added_write || new && !isdir(s) && f.has(OWNER) && mode & !self.mask & 0o077 != 0 {
            out.chmod(mode & !self.mask & 0o777).map_err(perms)?;
        }
        attrs
    }
}
