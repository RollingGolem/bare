use super::*;
use bare::quote::{quote, Style};

/// End of each component paired with its start, retaining the caller's spelling.
fn components(p: &[u8]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut i = 0;
    core::iter::from_fn(move || {
        while p.get(i) == Some(&b'/') { i += 1; }
        let start = i;
        while i < p.len() && p[i] != b'/' { i += 1; }
        (start < i).then_some((start, i))
    })
}

impl Run {
    pub fn install_dirs(&mut self, path: &[u8], final_mode: bool) -> Result<Fd, ()> {
        let mut fd = Fd(CWD);
        let mut parts = components(path).peekable();
        if parts.peek().is_none() {
            let p = Path::new(path);
            fd = p.open_dir().map_err(|e| say(&[b"cannot create directory ", &cli::quote(path), b": ", &sys::strerr(e)]))?;
            if final_mode { self.install_mode(&p, &fd)?; }
            return Ok(fd);
        }
        while let Some((start, end)) = parts.next() {
            let last = parts.peek().is_none();
            let apply = final_mode && last;
            let p = Path::new(&path[..if last { path.len() } else { end }]);
            let error = |e| {
                if !final_mode { return p.err(b"cannot create directory", e); }
                let mut name = vec![];
                quote(p.name(), Style::Locale, &mut name);
                say(&[b"cannot create directory ", &name, b": ", &sys::strerr(e)]);
            };
            let mut entry = Path::new(&path[if fd.0 == CWD { 0 } else { start }..end]);
            entry.dir = fd.0;
            let mode = if apply { self.f.mode } else { 0o755 };
            let fresh = match entry.mkdir(mode & 0o777) {
                Ok(()) => true,
                Err(17) => false,
                Err(e) => return Err(error(e)),
            };
            if fresh && self.f.verbose {
                self.out.put(cli::base(cli::name()));
                self.out.put(&[b": creating directory ", &p.q()[..], b"\n"].concat());
            }
            fd = entry.open(PATH | DIRECTORY | if fresh { NOFOLLOW } else { 0 }, 0)
                .map_err(|e| error(if !fresh && (apply || e == 2) { 17 } else { e }))?;
            if apply { self.install_mode(&p, &fd)?; }
        }
        Ok(fd)
    }

    /// A private, traversable directory until the last child has been copied.
    fn open_dest(&self, dst: &Path, s: &Stat, old: Option<&Stat>, parent: bool) -> Result<(Fd, Option<u32>), ()> {
        let create = |e| dst.err(b"cannot create directory", e);
        let delayed = s.mode & if self.f.has(OWNER) { 0o077 } else if parent && !self.f.has(MODE) { 0 } else { 0o022 };
        let mode = if parent && self.f.no_mode { 0o777 } else { s.mode & 0o1777 };
        if old.is_none() { dst.mkdir(mode & !delayed).map_err(create)?; }
        let flags = DIRECTORY | NOFOLLOW;
        let mut out = dst.open(PATH | flags, 0).map_err(create)?;
        let d = out.stat().map_err(create)?;
        if old.is_some_and(|v| id(v) != id(&d)) || old.is_none() && d.uid != unsafe { sys::geteuid() } { return Err(create(116)); }
        let mut restore = None;
        if old.is_none() {
            if d.mode & 0o700 != 0o700 { out.chmod(d.mode | 0o700).map_err(create)?; }
            if !self.f.has(MODE) && (parent || !self.f.no_mode) {
                let want = d.mode | delayed & !self.mask;
                if want != d.mode | 0o700 { restore = Some(want); }
            }
        }
        if self.f.has(MODE | XATTR | CONTEXT) || self.f.no_mode {
            let mut dot = Path::new(b".");
            dot.dir = out.0;
            if let Ok(fd) = dot.open(DIRECTORY, 0) { out = fd; }
        }
        Ok((out, restore))
    }

    pub fn directory(&mut self, src: &Path, dst: &Path, s: &Stat, old: Option<&Stat>, follow: bool) -> Done {
        if self.ancestors.contains(&id(s)) { return fail(&[b"cannot copy cyclic symbolic link ", &src.q()]); }
        if self.many && !follow {
            if let Some((first, _)) = self.links.get(&id(s)) { return fail(&[b"will not create hard link ", &dst.q(), b" to directory ", &named(first)]); }
        }
        if self.root.is_some_and(|(d, _)| d == id(s)) || old.is_some_and(|d| self.ancestors.contains(&id(d))) {
            return fail(&[b"cannot copy a directory, ", &src.q(), b", into itself, ", &dst.q()]);
        }
        let flags = DIRECTORY | if follow { 0 } else { NOFOLLOW };
        let (input, readable) = match src.open(flags | NONBLOCK, 0) {
            Ok(fd) => (fd, true),
            Err(13) => (src.open(flags | PATH, 0).map_err(|e| src.err(b"cannot access", e))?, false),
            Err(e) => return Err(src.err(b"cannot access", e)),
        };
        if !input.stat().is_ok_and(|v| id(&v) == id(s)) { return Err(src.err(b"cannot access", 116)); }
        let attrs = Some(&input);
        self.label(src, follow, attrs)?;
        let (output, restore) = self.open_dest(dst, s, old, false)?;
        if old.is_none() { self.show(src, dst, None); }
        if self.ancestors.is_empty() {
            let d = id(&output.stat().map_err(|e| dst.err(b"cannot stat", e))?);
            self.root = Some((d, s.dev));
            if self.many { self.links.insert(id(s), (dst.name().to_vec(), d)); }
        }
        let mut result = Ok(());
        if !readable { result = Err(src.err(b"cannot access", 13)); }
        else if !self.f.one_fs || self.root.is_none_or(|(_, dev)| dev == s.dev) {
            self.ancestors.insert(id(s));
            let list = match sys::list(input.0) {
                Ok(v) => v,
                Err((v, e)) => { result = Err(src.err(b"reading directory", e)); v }
            };
            let mut entries: Vec<_> = sys::entries(&list).collect();
            entries.sort_by_key(|e| e.0);
            for (ino, typ, entry) in entries {
                let name = &entry[..entry.len() - 1];
                if name == b"." || name == b".." { continue; }
                let a = src.child(input.0, name);
                let b = dst.child(output.0, name);
                if self.transfer(&a, &b, old.is_none().then_some((ino, typ))).is_err() { result = Err(()); }
            }
            self.ancestors.remove(&id(s));
        }
        if old.is_some() { self.label(src, follow, attrs)?; }
        // GNU copies a directory's extended attributes by name, without following a final link.
        let attrs = if follow && self.f.has(XATTR) && src.stat(false).is_ok_and(|v| kind(&v) == SYM) {
            let target = if old.is_none() { attrs::Target::New } else { attrs::Target::Existing };
            self.preserve(s, attrs, dst, &output, target, &Flags { keep: self.f.keep & !XATTR, ..self.f })
        } else { self.metadata(s, attrs, dst, &output, old.is_none()) };
        if let Some(mode) = restore { output.chmod(mode).map_err(|e| dst.err(b"preserving permissions for", e))?; }
        attrs?;
        result
    }

    pub fn parents(&mut self, src: &Path, target: &Path, mut dir: i32) -> Done {
        if src.name().is_empty() { return Err(src.err(b"cannot stat", 2)); }
        let mut dst = target.child(dir, relative(trim(src.name())));
        if let Ok(parent) = dst.parent().beneath() {
            dst.dir = parent.0;
            dst.set_leaf(leaf(src.name()).len());
            // A bare name keeps GNU's previous exclusive-create decision.
            if relative(trim(src.name())).contains(&b'/') { self.parent_new = false; }
            return self.transfer(src, &dst, self.parent_new.then_some((0, 0)));
        }
        let mut stack = vec![];
        let mut result = Ok(());
        for (start, end) in components(trim(src.name())) {
            let p = &src.name()[..end];
            let a = Path::new(p);
            let mut b = target.child(dir, relative(p));
            b.set_leaf(end - start);
            if end == trim(src.name()).len() {
                result = self.transfer(src, &b, self.parent_new.then_some((0, 0)));
                break;
            }
            let old = b.stat(false).ok();
            self.parent_new = old.is_none();
            if old.is_some_and(|v| !isdir(&v)) { return fail(&[&b.q(), b" exists but is not a directory"]); }
            let s = a.stat(true).map_err(|e| a.err(b"failed to get attributes of", e))?;
            if !isdir(&s) { return Err(a.err(b"failed to get attributes of", 20)); }
            let input = a.open(DIRECTORY, 0).or_else(|_| a.open_dir()).map_err(|e| a.err(b"failed to get attributes of", e))?;
            self.label(&a, true, Some(&input))?;
            let (output, restore) = self.open_dest(&b, &s, old.as_ref(), true)?;
            if old.is_none() && self.f.verbose { self.out.put(&[p, b" -> ", b.name(), b"\n"].concat()); }
            dir = output.0;
            stack.push((b, input, output, s, restore));
        }
        let parent = Flags { keep: self.f.keep & (MODE | OWNER | TIMES), ..self.f };
        for (b, input, output, s, restore) in stack.into_iter().rev() {
            self.preserve(&s, Some(&input), &b, &output, attrs::Target::Parent, &parent)?;
            if let Some(mode) = restore { output.chmod(mode).map_err(|e| b.err(b"preserving permissions for", e))?; }
        }
        result
    }
}
