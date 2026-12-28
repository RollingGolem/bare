use super::*;
use data::Data;

impl Run {
    pub fn remember_skipped(&mut self, dst: &Path, s: &Stat, d: &Stat, follow: bool) -> Done {
        if let Some((name, inode)) = self.links.get(&id(s)) {
            let first = Path::new(name);
            if !first.stat(false).is_ok_and(|v| id(&v) == *inode) { return Err(first.err(b"cannot stat", 116)); }
            if !dst.stat(kind(d) != SYM).is_ok_and(|v| id(&v) == id(d)) { return Err(dst.err(b"cannot stat", 116)); }
            replace_link(dst, |to| first.link(to, follow)).map_err(|e| link_error(&first, dst, false, e))?;
            self.removed(dst);
        } else if s.nlink > 1 || follow || self.many {
            self.remember(dst, s)?;
        }
        Ok(())
    }

    fn remember(&mut self, dst: &Path, s: &Stat) -> Done {
        let d = dst.stat(false).map_err(|e| dst.err(b"cannot stat", e))?;
        self.links.insert(id(s), (dst.name().to_vec(), id(&d)));
        Ok(())
    }

    pub fn file(&mut self, src: &Path, dst: &Path, s: &Stat, mut old: Option<&Stat>, saved: Option<&Path>, opened: Option<Fd>) -> Done {
        let follow = self.f.follows(self.ancestors.is_empty());
        let plain = kind(s) == REG || !self.f.recurse && null_file(s);
        let link = self.f.hard || self.f.symbolic;
        let remember = self.f.has(LINKS) && !link && (s.nlink > 1 || follow);
        let prior = if remember { self.links.get(&id(s)).cloned() } else { None };
        let input = if !plain || link || prior.is_some() { None } else if opened.is_some() { opened } else {
            let fd = match src.open(NONBLOCK | if follow { 0 } else { NOFOLLOW }, 0) {
                Ok(fd) => fd,
                Err(e) => { self.show(src, dst, saved); return fail(&[b"cannot open ", &src.q(), b" for reading: ", &sys::strerr(e)]); }
            };
            if !fd.stat().is_ok_and(|v| id(&v) == id(s) && kind(&v) == kind(s)) { return Err(src.err(b"cannot open", 116)); }
            Some(fd)
        };
        let symlink = kind(s) == SYM && !link && prior.is_none();
        let target = if symlink { src.readlink(s.size).map_err(|e| src.err(b"cannot read symbolic link", e))? } else { vec![] };
        let special = if !plain && !link && !symlink && prior.is_none() && self.f.has(MODE | XATTR) {
            let fd = src.open(PATH | if follow { 0 } else { NOFOLLOW }, 0).map_err(|e| src.err(b"cannot stat", e))?;
            if !fd.stat().is_ok_and(|v| id(&v) == id(s)) { return Err(src.err(b"cannot stat", 116)); }
            Some(fd)
        } else { None };
        if !self.f.hard && prior.is_none() { self.label(src, follow, input.as_ref())?; }
        if let Some(d) = old.filter(|d| !isdir(d)) {
            if self.f.remove || !self.f.attrs_only && (!follow && kind(s) != REG || self.f.has(LINKS) && d.nlink > 1) {
                self.remove(dst, d)?;
                old = None;
            }
        }
        self.show(src, dst, saved);
        if link {
            if self.f.symbolic && !src.name().starts_with(b"/") && !dst.in_cwd() {
                return fail(&[&crate::prefix(dst.name()), b": can make relative symbolic links only in current directory"]);
            }
            self.link(src, dst, follow, old.is_some() && (self.f.force || self.f.ask && self.f.hard))?;
            if self.f.symbolic && self.f.has(OWNER | TIMES) {
                let out = dst.open(PATH | NOFOLLOW, 0).map_err(|e| dst.err(b"cannot stat", e))?;
                if !out.stat().is_ok_and(|v| kind(&v) == SYM) { return Err(dst.err(b"cannot stat", 116)); }
                let mut link = *s;
                link.mode = SYM | 0o777;
                self.metadata(&link, None, dst, &out, true)?;
            }
            return Ok(());
        }
        if let Some((name, inode)) = prior {
            let first = Path::new(&name);
            if !first.stat(false).is_ok_and(|v| id(&v) == inode) { return Err(first.err(b"cannot stat", 116)); }
            let replace = old.is_some() || dst.stat(false).is_ok_and(|v| kind(&v) == SYM);
            self.link(&first, dst, follow, replace)?;
            if replace { self.removed(dst); }
            return Ok(());
        }
        if let Some(input) = input {
            if let Some(d) = old.filter(|d| self.f.force && kind(d) == SYM) { self.remove(dst, d)?; old = None; }
            let mut data = Data::new(&self.f);
            let result = self.regular(src, dst, s, old, &input, &mut data, saved.is_some());
            if self.f.debug && !self.f.attrs_only { data.report(&mut self.out); }
            result?;
            input.finish().map_err(|e| src.err(b"failed to close", e))?;
        } else {
            if symlink {
                let r = if old.is_some() && self.f.force { replace_link(dst, |to| to.symlink(&target)) } else { dst.symlink(&target) };
                r.map_err(|e| dst.err(b"cannot create symbolic link", e))?;
            } else {
                let mode = s.mode & if self.f.has(OWNER) { !0o077 } else { !0 };
                dst.mknod(mode, s.rdev).map_err(|e| dst.err(if kind(s) == sys::S_IFIFO { b"cannot create fifo" } else { b"cannot create special file" }, e))?;
            }
            if self.f.has(OWNER | TIMES | MODE | XATTR) || self.f.no_mode {
                let out = dst.open(PATH | NOFOLLOW, 0).map_err(|e| dst.err(b"cannot stat", e))?;
                if !out.stat().is_ok_and(|v| kind(&v) == kind(s)) { return Err(dst.err(b"cannot stat", 116)); }
                self.metadata(s, special.as_ref(), dst, &out, true)?;
            }
        }
        if remember { self.remember(dst, s)?; }
        Ok(())
    }

    fn removed(&mut self, dst: &Path) {
        if self.f.verbose { self.out.put(&[b"removed ", &dst.q()[..], b"\n"].concat()); }
    }

    fn remove(&mut self, dst: &Path, d: &Stat) -> Done {
        let fail = |e| dst.err(b"cannot remove", e);
        if !dst.stat(kind(d) != SYM).is_ok_and(|v| id(&v) == id(d)) { return Err(fail(116)); }
        dst.unlink().map_err(fail)?;
        self.removed(dst);
        Ok(())
    }

    fn link(&self, src: &Path, dst: &Path, follow: bool, replace: bool) -> Done {
        let make = |to: &Path| if self.f.symbolic { to.symlink(src.name()) } else { src.link(to, follow) };
        let r = if replace { replace_link(dst, make) } else { make(dst) };
        r.map_err(|e| link_error(src, dst, self.f.symbolic, e))
    }

    fn regular(&mut self, src: &Path, dst: &Path, s: &Stat, old: Option<&Stat>, input: &Fd, data: &mut Data, saved: bool) -> Done {
        let create = |e| dst.err(b"cannot create regular file", e);
        let mut existing = None;
        if let Some(d) = old {
            if kind(d) != REG {
                if self.f.force && isdir(d) { return Err(dst.err(b"cannot remove", 21)); }
                return Err(create(if isdir(d) { 21 } else { 22 }));
            }
            match dst.open(sys::O_WRONLY | NONBLOCK, 0) {
                Ok(fd) => {
                    // Opening must not truncate a source alias or a concurrently substituted file.
                    let v = fd.stat().map_err(create)?;
                    if id(&v) != id(d) || id(&v) == id(s) || kind(&v) != REG { return Err(create(116)); }
                    if !self.f.attrs_only { fd.truncate(0).map_err(create)?; }
                    existing = Some(fd);
                }
                Err(13 | 26 | 1) if self.f.force => self.remove(dst, d)?,
                Err(e) => return Err(create(e)),
            }
        }
        let new = existing.is_none();
        let out = if let Some(fd) = existing { fd } else {
            match dst.open(sys::O_WRONLY | sys::O_CREAT | sys::O_EXCL, self.create_mode(s)) {
                Ok(fd) => fd,
                Err(17) if dst.stat(false).is_ok_and(|d| kind(&d) == SYM) => return fail(&[b"not writing through dangling symlink ", &dst.q()]),
                Err(e) => return Err(create(if e == 21 && dst.name().ends_with(b"/") { 20 } else { e })),
            }
        };
        let mut r = if self.f.attrs_only { Ok(()) } else { data.copy(&self.f, src, dst, s, input, &out) };
        let failed_clone = r.is_err() && self.f.reflink == When::Always;
        if r.is_ok() { r = self.metadata(s, Some(input), dst, &out, new); }
        let cleanup = if new && (saved || failed_clone) { out.stat().ok().filter(|v| saved || v.size == 0) } else { None };
        if let Err(e) = out.finish() { r = Err(dst.err(b"failed to close", e)); }
        if r.is_err() && cleanup.is_some_and(|v| dst.stat(false).is_ok_and(|d| id(&d) == id(&v))) {
            if let Err(e) = dst.unlink() { if e != 2 { dst.err(b"cannot remove", e); } }
        }
        r
    }
}

fn link_error(src: &Path, dst: &Path, symbolic: bool, e: i32) {
    say(&[if symbolic { b"cannot create symbolic link " } else { b"cannot create hard link " },
        &dst.q(), b" to ", &src.q(), b": ", &sys::strerr(e)]);
}

/// Make a replacement link alongside the old name, then install it atomically.
fn replace_link(dst: &Path, make: impl Fn(&Path) -> Io<()>) -> Io<()> {
    let mut bytes = [0; 8];
    if sys::getrandom(&mut bytes) != 8 { return Err(5); }
    let n = u64::from_ne_bytes(bytes);
    let mut tmp = Path::new(parent(dst.rel())).child(CWD, format!(".cp-{n:x}").as_bytes());
    tmp.dir = dst.dir;
    make(&tmp)?;
    let inode = tmp.stat(false).map(|v| id(&v))?;
    let r = tmp.rename(dst, 0);
    // rename succeeds without removing either name when both already link to one inode.
    if tmp.stat(false).is_ok_and(|v| id(&v) == inode) { let _ = tmp.unlink(); }
    r
}
