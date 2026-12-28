use super::*;

fn stamp(s: &Stat) -> sys::Timespec { sys::Timespec { sec: s.mtime, nsec: s.mtimensec } }

impl Walk<'_> {
    fn read_dir(&mut self, fd: &Fd) -> Option<Vec<u8>> {
        let data = fd.entries(self.remaining.min(MAX_DIR))?;
        self.remaining -= data.len();
        Some(data)
    }

    pub fn visit(&mut self, src: &Fd, name: &[u8], s: &Stat, pick: &Pick, parent: &mut Folder, leaf: &[u8], depth: usize) -> Option<()> {
        let f = self.f;
        let k = kind(s);
        self.count += 1;
        if self.count > 262144 || depth > DEPTH || self.path.len() + self.max_path + 2 >= 4096 || self.out.items.len() > 32 << 20
            || !matches!(k, REG | DIR | SYM) || k == DIR && !f.dirs || k == SYM && !f.links && !f.list
            || s.size < 0 || !f.dry && (s.uid != self.uid || s.mode & 0o7000 != 0)
            || !f.list && f.group && s.gid != self.gid { return None; }
        let dst = match &parent.fd { Some(fd) => at(fd, leaf)?, None => None };
        let mut c = Change { new: dst.is_none(), ..Change::default() };
        let mut time_diff = false;
        if let Some(d) = &dst {
            if kind(d) != k || fs::id(d) == fs::id(s) || f.group && d.gid != s.gid
                || !f.dry && (d.uid != self.uid || d.mode & 0o7000 != 0) { return None; }
            if f.ignore_existing && k != DIR { return Some(()); }
            time_diff = s.mtime != d.mtime || f.nanos && s.mtimensec != d.mtimensec;
            c.time = f.times && time_diff && !(k == DIR && f.omit_dirs);
            c.mode = f.perms && s.mode != d.mode;
            c.size = k == REG && s.size != d.size;
            if !f.dry && (c.mode || k != DIR && (c.time || c.size)
                || k == REG && f.checksum && f.times && s.mtimensec != d.mtimensec) { return None; }
        }

        let mut link = vec![];
        let mut file = None;
        if k == SYM {
            link = src.readlink(name).ok()?;
            if !f.dry && (link.starts_with(b"/") || link.split(|&c| c == b'/').any(|p| p == b"..")) { return None; }
            if dst.is_some() { c.content = parent.fd.as_ref()?.readlink(leaf).ok()? != link; }
            c.transfer = c.content;
        } else if k == REG {
            if f.checksum || !f.dry && c.new {
                if s.dev != src.stat().ok()?.dev { return None; }
                file = Some(write::regular(src, name, s)?);
            }
            if let Some(d) = &dst {
                if f.checksum {
                    c.content = c.size;
                    if !c.size {
                        let base = parent.fd.as_ref()?;
                        if d.dev != base.stat().ok()?.dev { return None; }
                        let other = write::regular(base, leaf, d)?;
                        c.content = !write::equal(file.as_ref()?, &other, s.size as usize).ok()?;
                        if !stable(file.as_ref()?, s) || !stable(&other, d) { return None; }
                    }
                }
                c.transfer = c.size || c.content || f.force || !f.checksum && !f.size_only && time_diff;
            }
        }
        if c.transfer && !f.dry { return None; }
        self.out.item(f, &self.path, s, &link, &c);
        let mut time = (f.times && (c.new || c.time)).then(|| stamp(s));
        let action = if k == DIR {
            let mut dir = Folder::default();
            if let Some(d) = &dst {
                let fd = parent.fd.as_ref()?.dir(leaf).ok()?;
                if !stable(&fd, d) { return None; }
                dir.fd = Some(fd);
            }
            if pick.scan || !pick.children.is_empty() {
                let inner = src.beneath(name, fs::DIRECTORY, 0).ok()?;
                if !stable(&inner, s) { return None; }
                self.children(&inner, pick, &mut dir, depth + 1)?;
                if !stable(&inner, s) { return None; }
                if let Some(d) = &dst {
                    if !stable(dir.fd.as_ref()?, d) { return None; }
                }
            }
            if f.omit_dirs { time = None; }
            else if f.times && dir.dirty { time = Some(stamp(s)); }
            Action::Folder(dir)
        } else if !c.new || f.dry { return Some(()); }
        else if k == SYM { Action::Link(link.into()) }
        else {
            if s.size as u64 > self.limit { return None; }
            self.files += 1;
            self.bytes = self.bytes.checked_add(s.size as u64)?;
            Action::File { src: file?, size: s.size as usize, changed: (s.ctime, s.ctimensec) }
        };
        if !f.dry {
            let mode = if c.new { self.mode(s.mode)? } else { 0 };
            self.depth = self.depth.max(depth);
            parent.add(leaf, mode, time, action)?;
        }
        Some(())
    }

    fn children(&mut self, src: &Fd, pick: &Pick, dst: &mut Folder, depth: usize) -> Option<()> {
        let start = self.path.len();
        if start > 0 { self.path.push(b'/'); }
        let prefix = self.path.len();
        if pick.scan {
            if self.f.delete {
                if let Some(dir) = &dst.fd { self.extras(Some(src), dir, prefix, depth)?; }
            }
            let data = self.read_dir(src)?;
            let normal = Pick { scan: self.f.recursive, ..Pick::default() };
            source::each(&data, self.f.names, false, |(t, name)| {
                if t == 0 { return None; }
                self.path.truncate(prefix);
                self.path.extend(name);
                if !self.f.selected(&self.path, t == 4) { return (!pick.children.contains_key(name)).then_some(()); }
                let s = at(src, name)??;
                if kind(&s) >> 12 != t as u32 { return None; }
                let next = if normal.scan { &normal } else { pick.children.get(name).unwrap_or(&normal) };
                self.visit(src, name, &s, next, dst, name, depth)
            })?;
        } else {
            let mut names = Vec::with_capacity(pick.children.len());
            for (name, next) in &pick.children { names.push((name, next, at(src, name)??)); }
            if self.f.names { names.sort_by_key(|e| kind(&e.2) == DIR); }
            for (name, next, s) in names {
                self.path.truncate(prefix);
                self.path.extend(name);
                self.visit(src, name, &s, next, dst, name, depth)?;
            }
        }
        self.path.truncate(start);
        Some(())
    }

    // A live mirror with even one unprotected extra belongs to rsync. In a
    // dry run rsync reports removals in reverse file-list order, children first.
    fn extras(&mut self, src: Option<&Fd>, dst: &Fd, prefix: usize, depth: usize) -> Option<()> {
        if depth > DEPTH { return None; }
        let reader = dst.beneath(b".", fs::DIRECTORY, 0).ok()?;
        let data = self.read_dir(&reader)?;
        source::each(&data, self.f.dry && self.f.names, true, |(t, name)| {
            if t == 0 || self.out.deletes.len() > 16 << 20 || prefix + name.len() + self.max_path + 2 >= 4096 { return None; }
            self.path.truncate(prefix);
            self.path.extend(name);
            let dir = t == 4;
            if !self.f.selected(&self.path, dir) {
                if src.is_none() { return None; } // protected child of an extraneous directory
                return Some(());
            }
            if let Some(src) = src {
                if let Some(s) = at(src, name)? {
                    if kind(&s) >> 12 != t as u32 { return None; }
                    return Some(());
                }
            }
            // Nested removals can interleave with updates from the sender.
            if !self.f.dry || self.f.names && src.is_some() && (depth > 1 || self.f.src.len() > 1 || self.f.files.is_some()) { return None; }
            if dir {
                let len = self.path.len();
                self.path.push(b'/');
                self.extras(None, &dst.dir(name).ok()?, len+1, depth+1)?;
                self.path.truncate(len);
            }
            self.out.deletion(self.f, &self.path, dir);
            Some(())
        })?;
        self.path.truncate(prefix);
        Some(())
    }
}
