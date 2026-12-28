use super::*;

#[derive(Default)]
struct Folder {
    children: BTreeMap<Box<[u8]>, usize>,
    fd: Option<Fd>, mode: u32, time: Option<i64>, prefix: u16, implicit: bool, delayed: bool,
}
enum Content {
    Directory(usize), Data { pos: usize, size: u32, pin: Option<u32> }, Link(u32), Symlink(Box<[u8]>), Fifo,
}
struct Entry {
    leaf: Box<[u8]>, parent: u16, mode: u16, time: u32, content: Content,
}
struct Tree {
    dirs: Vec<Folder>, entries: Vec<Entry>, pins: Vec<Option<Fd>>,
    messages: Vec<u8>, base: usize, regular: bool, first: Option<Fd>,
}
struct HardLink { name: Box<[u8]>, h: Header }
#[derive(Default)]
struct Group { source: Option<(HardLink, u32)>, pending: Vec<usize> }
pub(super) struct Plan {
    pub root: fs::Id, tree: Tree, groups: BTreeMap<(u32, u32, u32), Group>, pending: Vec<Option<HardLink>>,
}

impl Tree {
    fn fd(&self, i: usize) -> &Fd { self.dirs[i].fd.as_ref().unwrap() }

    // No destination except the root may already exist. Index implicit parents as well as members.
    fn reserve(&mut self, f: &Flags, mut path: &[u8], h: Header, content: Content, trailer: bool) -> Option<()> {
        let dir = h.kind() == DIR;
        if h.mode & 0o6000 != 0 { return None; }
        if dir && path == b"." { return Some(()); }
        if let Content::Data { size, .. } = &content { f.swap_warnings(&mut self.messages, path, *size as usize); }
        let len = path.len();
        while let Some(rest) = path.strip_prefix(b"./") { path = rest; }
        let prefix = (len - path.len()) as u16;
        let mut parent = self.base;
        let mut parts = path.split(|&c| c == b'/').peekable();
        while let Some(leaf) = parts.next() {
            if matches!(leaf, b"" | b"." | b"..") || leaf.len() > 255 { return None; }
            let last = parts.peek().is_none();
            if let Some(&i) = self.dirs[parent].children.get(leaf) {
                let Content::Directory(k) = self.entries[i].content else { return None };
                if last && (!dir || !self.dirs[k].implicit || self.dirs[k].prefix != prefix) { return None; }
                parent = k;
                continue;
            }
            if parent == 0 {
                if !matches!(sys::stat_at(self.fd(0).0, &sys::cstr(leaf), false), Err(sys::ENOENT)) { return None; }
            } else {
                let d = &mut self.dirs[parent];
                if d.mode & 0o100 == 0 || trailer && d.mode & 0o200 == 0 { return None; }
                // Writable explicit directories receive their timestamps before their children.
                if trailer || !d.delayed && d.mode & 0o200 != 0 { d.time = None; }
            }
            self.dirs[parent].children.insert(leaf.into(), self.entries.len());
            if last && !dir {
                self.regular |= h.kind() == REG;
                self.entries.push(Entry { leaf: Box::default(), parent: parent as u16, mode: h.mode as u16, time: h.mtime, content });
                return Some(());
            }
            if !last && !f.dirs || self.dirs.len() >= 8192 { return None; }
            let k = self.dirs.len();
            self.entries.push(Entry { leaf: Box::default(), parent: parent as u16, mode: 0, time: 0, content: Content::Directory(k) });
            self.dirs.push(Folder { mode: 0o700, time: (!trailer).then_some(0), prefix, implicit: true, delayed: !last, ..Folder::default() });
            parent = k;
        }
        let d = &mut self.dirs[parent];
        d.mode = h.mode & 0o1777;
        d.time = Some(h.mtime as i64);
        d.implicit = false;
        Some(())
    }

    fn hard(&mut self, f: &Flags, group: &mut Group, m: HardLink, pos: usize, size: u32, trailer: bool) -> Option<()> {
        if let Some((src, slot)) = &group.source {
            if src.h.mode != m.h.mode || src.h.mtime != m.h.mtime || src.h.links != m.h.links { return None; }
            self.reserve(f, &m.name, m.h, Content::Link(*slot), trailer)?;
            if f.verbose {
                self.messages.extend(cli::name());
                self.messages.extend(b": ");
                f.path(&mut self.messages, &src.name);
                self.messages.extend(b" linked to ");
                f.path(&mut self.messages, &m.name);
                self.messages.push(b'\n');
                if self.messages.len() > MAX_PLAN { return None; }
            }
        } else {
            let slot = self.pins.len() as u32;
            self.pins.push(None);
            self.reserve(f, &m.name, m.h, Content::Data { pos, size, pin: Some(slot) }, trailer)?;
            group.source = Some((m, slot));
        }
        Some(())
    }

    fn write(&mut self, f: &Flags, copy: &mut dyn FnMut(i32, usize, usize) -> Io<()>, mask: u32) -> Io<usize> {
        let mut copied = 0;
        for entry in &self.entries {
            let parent = self.dirs[entry.parent as usize].fd.as_ref().unwrap();
            let leaf = &entry.leaf;
            let mode = entry.mode as u32 & 0o1777;
            match &entry.content {
                Content::Directory(k) => {
                    parent.mkdir(leaf, 0o700)?;
                    let fd = parent.dir(leaf)?;
                    let d = &mut self.dirs[*k];
                    d.fd = Some(fd);
                    if d.implicit {
                        d.mode = 0o777 & !mask;
                        if d.time.is_some() { d.time = Some(sys::now(0).sec); }
                    }
                }
                Content::Data { pos, size, pin } => {
                    let fd = match self.first.take() { Some(fd) => fd, None => fs::open(parent.0, b".", TMPFILE, 0o600)? };
                    copy(fd.0, *pos, *size as usize)?;
                    copied += *size as usize;
                    fd.chmod(mode)?;
                    if f.time { stamp(&fd, entry.time as i64)?; }
                    fd.link(parent, leaf)?;
                    if let Some(i) = pin { self.pins[*i as usize] = Some(fd); } else { fd.finish()?; }
                }
                Content::Link(i) => self.pins[*i as usize].as_ref().unwrap().link(parent, leaf)?,
                other => {
                    if let Content::Symlink(target) = other { parent.symlink(target, leaf)?; }
                    else { parent.fifo(leaf, mode)?; }
                    if f.time {
                        let fd = parent.beneath(leaf, PATH | 0o400000, 0)?; // O_NOFOLLOW
                        if fs::kind(&fd.stat()?) != entry.mode as u32 & sys::S_IFMT { return Err(116); }
                        stamp(&fd, entry.time as i64)?;
                    }
                }
            }
        }
        for d in self.dirs[1..].iter().rev() {
            let fd = d.fd.as_ref().unwrap();
            if d.mode != 0o700 { fd.chmod(d.mode)?; }
            if let Some(sec) = d.time.filter(|_| f.time) { stamp(fd, sec)?; }
        }
        Ok(copied)
    }
}

impl Plan {
    pub fn new(root: Fd) -> Option<Self> {
        root.plain()?;
        let s = root.stat().ok()?;
        if s.uid != unsafe { sys::geteuid() } || s.mode & 0o6002 != 0 { return None; }
        let base = Folder { fd: Some(root), ..Folder::default() };
        let tree = Tree { dirs: vec![base], entries: Vec::new(), pins: Vec::new(), messages: Vec::new(), base: 0, regular: false, first: None };
        Some(Self { root: fs::id(&s), tree, groups: BTreeMap::new(), pending: Vec::new() })
    }

    pub fn destination(dest: &[u8], create: bool, needed: bool) -> Option<Self> {
        if traverses(dest) { return None; }
        if let Some(root) = directory(dest) { return Self::new(root); }
        if !create { return None; }
        let mut root = directory(if dest.starts_with(b"/") { b"/" } else { b"." })?;
        let mut missing = Vec::new();
        for leaf in dest.split(|&b| b == b'/').filter(|&c| !matches!(c, b"" | b".")) {
            if leaf.len() > 255 { return None; }
            if missing.is_empty() {
                match root.source_dir(leaf, PATH) {
                    Ok(fd) => { root = fd; continue; }
                    Err(sys::ENOENT) => {}
                    _ => return None,
                }
            }
            missing.push(leaf);
        }
        let mut plan = Self::new(root)?;
        if needed {
            let t = &mut plan.tree;
            for leaf in missing {
                let parent = t.base as u16;
                t.base += 1;
                t.entries.push(Entry { leaf: leaf.into(), parent, mode: 0, time: 0, content: Content::Directory(t.base) });
                t.dirs.push(Folder { mode: 0o700, time: Some(0), implicit: true, delayed: true, ..Folder::default() });
            }
        }
        Some(plan)
    }

    pub fn add(&mut self, f: &Flags, fmt: Format, h: Header, mut name: &[u8], target: &[u8], pos: usize, selected: bool) -> Option<()> {
        let t = &mut self.tree;
        if h.kind() == DIR { while name.ends_with(b"/") { name = &name[..name.len() - 1]; } }
        if h.kind() == REG && h.links > 1 {
            let group = self.groups.entry(h.id()).or_default();
            let link = || HardLink { name: name.into(), h };
            if fmt.modern() && h.size == 0 {
                group.pending.push(self.pending.len());
                self.pending.push(Some(link()));
            } else if group.source.is_some() && fmt.modern() {
                return None;
            } else if selected || !group.pending.is_empty() {
                let src = if selected { link() } else { self.pending[group.pending.pop()?].take()? };
                t.hard(f, group, src, pos, h.size, false)?;
                while let Some(i) = group.pending.pop() {
                    t.hard(f, group, self.pending[i].take()?, 0, 0, false)?;
                }
            }
        } else {
            let content = match h.kind() {
                REG | DIR => Content::Data { pos, size: h.size, pin: None },
                SYM if h.links == 1 && !target.starts_with(b"/") && !traverses(target) => Content::Symlink(target.into()),
                FIFO if h.links == 1 => Content::Fifo,
                _ => return None,
            };
            t.reserve(f, name, h, content, false)?;
        }
        if selected { f.progress(&mut t.messages, name); }
        (t.messages.len() <= MAX_PLAN).then_some(())
    }

    pub fn check(&mut self, f: &Flags, sources: usize) -> Option<()> {
        let t = &mut self.tree;
        if f.dot { t.messages.push(b'\n'); }
        // The trailer resolves empty and incomplete hard-link sets in reverse archive order.
        for m in self.pending.drain(..).rev().flatten() {
            t.hard(f, self.groups.get_mut(&m.h.id())?, m, 0, 0, true)?;
        }
        // Keep archive order without storing a second copy of each name.
        for dir in &mut t.dirs {
            for (leaf, i) in core::mem::take(&mut dir.children) { t.entries[i].leaf = leaf; }
        }
        let mut limit = [0; 2];
        if unsafe { sys::getrlimit(7, &mut limit) } != 0 || t.dirs.len() + t.pins.len() + sources + 16 > limit[0] as usize { return None; }
        if t.regular { t.first = Some(fs::open(t.fd(0).0, b".", TMPFILE, 0o600).ok()?); }
        Some(())
    }

    pub fn run(mut self, f: &Flags, used: usize, copy: &mut dyn FnMut(i32, usize, usize) -> Io<()>) -> Io<()> {
        let mask = unsafe { sys::umask(0) };
        let result = self.tree.write(f, copy, mask);
        unsafe { sys::umask(mask); }
        let copied = result?;
        f.blocks(&mut self.tree.messages, if f.pass.is_some() { copied } else { used });
        Ok(())
    }
}

fn stamp(fd: &Fd, sec: i64) -> Io<()> { fd.set_times([sec, 0, sec, 0]) }
