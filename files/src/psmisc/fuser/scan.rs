use super::*;

impl Search {
    pub(super) fn files(&mut self, args: Args, requests: &[Request], files: Vec<(usize, Option<sys::Stat>)>, f: &Flags, diag: &mut Vec<u8>) {
        let mut unix = false;
        let info = sys::read_file(b"/proc/self/mountinfo").unwrap_or_else(|_| cli::original(args));
        let mut mounts = vec![];
        let mut remote = vec![];
        for m in fs::mounts(&info) {
            match m.kind {
                b"nfsd" if f.verbose => cli::original(args),
                b"nfs" | b"nfs4" | b"cifs" | b"smb3" | b"9p" | b"ceph" | b"afs" | b"fuse.sshfs" => remote.push(m.dev),
                _ => (),
            }
            if f.point || f.verbose { mounts.push(m); }
        }
        remote.sort_unstable();
        let swaps = if f.verbose { sys::read_file(b"/proc/swaps").unwrap_or_default() } else { vec![] };
        let swaps: Vec<_> = swaps.split(|&c| c == b'\n').skip(1).filter_map(|line| {
            let path = words(line).next()?;
            let s = sys::do_stat(path, true)?;
            Some((path, s.dev, s.ino))
        }).collect();
        for (i, st) in files {
            let label = &self.targets[i].label;
            let point = mounts.iter().find(|m| m.point.as_ref() == label);
            if f.point && point.is_none() {
                let end = label.iter().rposition(|&c| c != b'/').map_or(0, |k| k + 1);
                diag.extend(b"Specified filename "); diag.extend(&label[..end]); diag.extend(b" is not a mountpoint.\n");
                self.targets[i].skip = true;
                continue;
            }
            let Some(st) = st else { continue; };
            if remote.binary_search(&st.dev).is_ok() { cli::original(args); }
            let kind = st.mode & sys::S_IFMT;
            let mount = requests[i].mount;
            let dev = if mount && kind == 0o060000 { st.rdev } else { st.dev };
            self.mounts |= mount;
            self.files = true;
            self.dirs |= mount || kind == sys::S_IFDIR;
            self.maps |= mount || matches!(kind, sys::S_IFREG | 0o020000);
            self.index.push(((st.dev, st.ino), i));
            if mount { self.index.push(((dev, 0), i)); }
            if f.verbose {
                if let Some(&(path, _, _)) = swaps.iter().find(|&&(_, d, ino)| d == dev && (mount || ino == st.ino)) {
                    self.kernel(i, SWAP, path);
                }
                let mounted = if mount { mounts.iter().find(|m| m.mounted_dev() == dev) } else { point };
                if let Some(m) = mounted { self.kernel(i, MOUNT, &m.point); }
            }
            unix |= kind == 0o140000;
        }
        if unix || self.mounts { net::unix(self); }
    }

    fn hit(&mut self, key: Key, mut access: u8, fd: Option<(i32, &[u8], bool)>) -> bool {
        let start = self.index.partition_point(|&(id, _)| id < key);
        if self.index.get(start).is_none_or(|&(id, _)| id != key) { return false; }
        if let Some((dir, name, true)) = fd {
            if sys::stat_at(dir, name, false).is_ok_and(|s| s.mode & 0o200 != 0) { access |= WRITE; }
        }
        // For a mount search PSmisc compares descriptor paths by prefix as well as exact inode.
        let mut buf;
        let prefix = if let (0, Some((dir, name, _))) = (key.1, fd) {
            buf = [0u8; 4096];
            let n = unsafe { rt::call(267, dir as usize, name.as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0) };
            Some(&buf[..n.max(0) as usize])
        } else { None };
        let owner = self.owners.len();
        let mut matched = false;
        for &(id, i) in &self.index[start..] {
            if id != key { break; }
            if prefix.is_some_and(|s| !s.starts_with(&self.targets[i].label)) { continue; }
            matched = true;
            let hits = &mut self.targets[i].hits;
            if let Some(hit) = hits.last_mut().filter(|h| h.owner == owner) { hit.access |= access; }
            else { hits.push(Hit { owner, access }); }
        }
        matched
    }

    fn file(&mut self, key: Key, access: u8, fd: Option<(i32, &[u8], bool)>) -> bool {
        let mounted = self.mounts && self.hit((key.0, 0), access, fd);
        self.hit(key, access, fd) || mounted
    }

    fn fds(&mut self, p: &mut Proc, f: &Flags) -> bool {
        let Some(dir) = open(p.path(b"fd"), 0o200000) else { return false; };
        let mut found = false;
        if let Ok(entries) = sys::list(dir) {
            for (_, _, name) in sys::entries(&entries) {
                if !name[0].is_ascii_digit() { continue; }
                let Ok(s) = sys::stat_at(dir, name, true) else { continue; };
                if self.sockets && s.mode & sys::S_IFMT == 0o140000 { found |= self.hit((SOCKET, s.ino), FILE | WRITE, None); }
                if self.files { found |= self.file((s.dev, s.ino), FILE, Some((dir, name, f.verbose))); }
                if found && f.silent { break; }
            }
        }
        close(dir);
        found
    }

    fn maps(&mut self, p: &mut Proc, silent: bool) -> bool {
        let Some(mut table) = Table::new(p.path(b"maps")) else { return false; };
        let (mut found, mut prev) = (false, (0, 0));
        while let Some(line) = table.row() {
            let mut fields = words(line);
            let Some(dev) = fields.nth(3) else { continue; };
            let Some(ino) = fields.next().and_then(number).filter(|&n| n != 0) else { continue; };
            if self.index.len() == 1 && self.index[0].0.1 != ino { continue; }
            let Some(k) = rt::memchr(dev, b':') else { continue; };
            let (Some(major), Some(minor)) = (net::hex(&dev[..k]), net::hex(&dev[k + 1..])) else { continue; };
            let key = (fs::device([major, minor]), ino);
            if key == prev { continue; }
            prev = key;
            found |= self.file(key, MAP, None);
            if found && silent { break; }
        }
        found
    }

    pub(super) fn scan(&mut self, args: Args, f: &Flags) {
        self.index.sort_unstable();
        let (mut p, mut buf) = (Proc::new(), Buf::new(1024));
        let me = unsafe { sys::getpid() as u32 };
        for pid in processes(args) {
            if pid == me { continue; }
            p.at(pid);
            let mut found = false;
            for (name, access, needed) in [(b"cwd".as_slice(), CWD, self.dirs), (b"root", ROOT, self.dirs), (b"exe", EXE, self.maps)] {
                if !needed { continue; }
                if let Some(s) = p.stat(name) { found |= self.file((s.dev, s.ino), access, None); }
                if found && f.silent { return; }
            }
            found |= self.fds(&mut p, f);
            if found && f.silent { return; }
            if self.maps { found |= self.maps(&mut p, f.silent); }
            if !found { continue; }
            if f.silent { return; }
            let uid = if f.user || f.verbose { p.stat(b"").map_or(0, |s| s.uid) } else { 0 };
            let comm = if f.verbose {
                p.read(b"stat", &mut buf, 1024).and_then(|s| {
                    let body = &s[rt::memchr(s, b'(')? + 1..];
                    Some(body[..rt::memchr(body, b')')?].to_vec())
                }).unwrap_or_default()
            } else { vec![] };
            self.owners.push(Owner { pid, uid, comm });
        }
    }
}
