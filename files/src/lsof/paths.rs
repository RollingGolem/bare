use super::*;

struct Target {
    name: Vec<u8>, original: Option<Arg>, filesystem: bool, found: bool,
}

#[derive(Default)]
pub(super) struct Paths {
    files: BTreeMap<Key, usize>, devices: BTreeMap<Device, usize>,
    sockets: BTreeMap<Vec<u8>, usize>,
    targets: Vec<Target>, found: usize, pub warnings: Vec<u8>, pub errors: Vec<u8>, pub failed: bool,
}

// lsof substitutes link targets but keeps the operand's relative spelling, including "." and "..".
fn expand(arg: &[u8], dir: bool) -> Option<Vec<u8>> {
    let mut p = arg.to_vec();
    let (mut start, mut links) = (0, 0);
    while start < p.len() {
        if p[start] == b'/' { start += 1; continue; }
        let end = rt::memchr(&p[start..], b'/').map_or(p.len(), |n| n + start);
        match path::readlink(&p[..end]) {
            Ok(target) => {
                links += 1;
                if links > 40 || p.len() + target.len() > 8192 { return None; }
                if target.starts_with(b"/") { start = 0; }
                p.splice(start..end, target);
            }
            Err(22) => start = end,
            Err(2 | 20 | 13) => break,
            Err(_) => return None,
        }
    }
    while !dir && p.len() > 1 && p.ends_with(b"/") { p.pop(); }
    Some(p)
}

impl Paths {
    pub fn new(opts: &Options, fmt: &Format, mounts: &[fs::Mount]) -> Option<Self> {
        let mut points = BTreeSet::new();
        let mut paths = Paths::default();
        for m in mounts {
            if m.kind == b"autofs" { continue; }
            // A namespace can hide a mount below a newer /dev or /tmp.
            if !fmt.silent && sys::do_stat(&m.point, true).is_none() {
                if !matches!(sys::errno(), sys::ENOENT | 20) { return None; }
                paths.warnings.extend(b"lsof: WARNING: can't stat() ");
                print::escape(&mut paths.warnings, m.kind);
                paths.warnings.extend(b" file system ");
                print::escape(&mut paths.warnings, &m.point);
                paths.warnings.extend(b"\n      Output information may be incomplete.\n");
                continue;
            }
            if !opts.operands.is_empty() && opts.filesystem != Some(false) { points.insert(m.point.as_ref()); }
        }
        for &(arg, recurse) in &opts.dirs { paths.tree(expand(arg, true)?, recurse)?; }
        let count = paths.targets.len();
        for &arg in &opts.operands {
            let name = expand(arg, false)?;
            let filesystem = points.contains(&*name);
            if opts.filesystem == Some(true) && !filesystem {
                if !opts.quiet {
                    paths.errors.extend(b"lsof: not a file system: ");
                    print::escape(&mut paths.errors, &name);
                    paths.errors.push(b'\n');
                }
                continue;
            }
            match metadata(&name, true) {
                Ok(st) => paths.add(name, &st, Some(arg), filesystem)?,
                Err(e) if !opts.quiet => {
                    paths.errors.extend(b"lsof: status error on ");
                    print::escape(&mut paths.errors, &name);
                    paths.errors.extend(b": ");
                    paths.errors.extend(sys::strerr(e));
                    paths.errors.push(b'\n');
                }
                Err(_) => (),
            }
        }
        paths.failed = !paths.errors.is_empty() && count == paths.targets.len();
        Some(paths)
    }

    fn add(&mut self, name: Vec<u8>, st: &fs::File, original: Option<Arg>, filesystem: bool) -> Option<()> {
        let i = self.targets.len();
        match st.mode as u32 & sys::S_IFMT {
            0o060000 => return None,
            0o140000 => { self.sockets.insert(original.unwrap_or(&name).to_vec(), i); }
            _ => (),
        }
        if filesystem { self.devices.insert(st.dev, i); } else { self.files.insert((st.dev, st.ino), i); }
        self.targets.push(Target { name, original, filesystem, found: false });
        Some(())
    }

    fn tree(&mut self, root: Vec<u8>, recurse: bool) -> Option<()> {
        // Leave recursive walks of kernel interfaces to the original.
        let kind = fs::type_name(sys::statfs(&root).ok()?.kind)?;
        if matches!(kind, b"proc" | b"sysfs" | b"cgroup2fs" | b"cgroupfs" | b"debugfs" | b"tracefs") { return None; }
        let st = metadata(&root, false).ok()?;
        if st.mode as u32 & sys::S_IFMT != sys::S_IFDIR { return None; }
        let mut stack = vec![self.targets.len()];
        self.add(root, &st, None, false)?;
        while let Some(i) = stack.pop() {
            let list = directory(&self.targets[i].name).ok()?;
            for (_, kind, entry) in sys::entries(&list) {
                if matches!(entry, b".\0" | b"..\0") || kind == 10 { continue; }
                let mut path = self.targets[i].name.clone();
                if !path.ends_with(b"/") { path.push(b'/'); }
                path.extend(&entry[..entry.len() - 1]);
                let s = metadata(&path, false).ok()?;
                let kind = s.mode as u32 & sys::S_IFMT;
                if kind == 0o120000 || s.dev != st.dev { continue; }
                if s.mount != st.mount { return None; }
                if recurse && kind == sys::S_IFDIR { stack.push(self.targets.len()); }
                self.add(path, &s, None, false)?;
            }
        }
        Some(())
    }

    pub fn empty(&self) -> bool { self.targets.is_empty() }
    pub fn complete(&self) -> bool { self.found == self.targets.len() }
    pub fn sockets(&self) -> bool { !self.sockets.is_empty() }
    pub fn select(&mut self, key: Key, socket: Option<&sockets::Socket>) -> Option<&[u8]> {
        // Only absolute UNIX bind names can be matched by their filesystem inode.
        let &i = if let Some(sockets::Socket::Unix { path, .. }) = socket {
            if self.sockets.is_empty() { return None; }
            if path.starts_with(b"/") {
                let st = metadata(path, true).ok()?;
                self.files.get(&(st.dev, st.ino))?
            } else { self.sockets.get(path)? }
        } else { self.files.get(&key).or_else(|| self.devices.get(&key.0))? };
        let target = &mut self.targets[i];
        if !target.found { self.found += 1; target.found = true; }
        let mut name = target.name.as_slice();
        while name.len() > 1 && name.ends_with(b"/") { name = &name[..name.len() - 1]; }
        Some(if target.filesystem { b"" } else { name })
    }
    pub fn missing(&self, out: &mut cli::Out) {
        for t in self.targets.iter().rev().filter(|t| !t.found) {
            out.put(b"lsof: no file ");
            if t.filesystem { out.put(b"system "); }
            out.put(b"use located: ");
            print::escape(&mut out.buf, t.original.unwrap_or(&t.name));
            out.put(b"\n");
        }
    }
}
