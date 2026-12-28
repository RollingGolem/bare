use super::*;
use alloc::collections::BTreeMap;
use bare::path;
use crate::output::{directory, mkdir, metadata, temporary, publish, CWD};

struct Folder<'a> {
    parent: usize, name: &'a [u8], fd: Option<Fd>, restore: Option<usize>,
}
struct Target<'a> { parent: usize, name: &'a [u8] }
struct Plan<'a> {
    dirs: Vec<Folder<'a>>, targets: Vec<Option<Target<'a>>>, cache: Vec<u8>,
}

fn safe(name: &[u8]) -> bool {
    let p = name.strip_suffix(b"/").unwrap_or(name);
    !p.iter().any(|b| matches!(b, b'\\' | b':' | b';')) &&
        p.split(|&b| b == b'/').all(|s| !matches!(s, b"" | b"." | b"..") && s.len() <= 255)
}

fn valid(e: &Entry, dir: bool) -> bool {
    let kind = e.mode() & sys::S_IFMT;
    let expected = if dir { sys::S_IFDIR } else { sys::S_IFREG };
    safe(e.name()) && e.dated() && (kind == 0 || kind == expected) && e.mode() & 0o7000 == 0 &&
        (!dir || e.size() == 0) && e.attr() & 8 == 0 && (dir || e.attr() & 16 == 0)
}

impl<'a> Plan<'a> {
    // Hold existing folders open and validate the entire tree before creating anything.
    fn prepare(opts: &Options, files: &mut [Entry<'a>], r: &mut Reader) -> Option<Self> {
        let root = opts.dir.unwrap_or(b".");
        let (base, leaf) = match directory(CWD, root) {
            Ok(d) => (d, None),
            Err(sys::ENOENT) => (directory(CWD, path::dir(root)).ok()?, Some(path::base(root))),
            _ => return None,
        };
        let mut dirs = vec![Folder { parent: 0, name: b"", fd: Some(base), restore: None }];
        if let Some(name) = leaf {
            if !safe(name) { return None; }
            dirs.push(Folder { parent: 0, name, fd: None, restore: None });
        }
        let root_id = dirs.len() - 1;
        let mut known = BTreeMap::new();
        let mut targets = Vec::with_capacity(files.len());
        for (index, e) in files.iter().enumerate() {
            let dir = e.name().ends_with(b"/");
            if !valid(e, dir) || root.len() + e.name().len() + 1 > 1023 { return None; }
            let p = if opts.junk { cli::base(e.name()) } else { e.name() };
            let (mut parent, mut start) = (root_id, 0);
            for (i, &b) in p.iter().enumerate() {
                if b != b'/' { continue; }
                let name = &p[start..i];
                let full = &p[..i];
                let explicit = i + 1 == p.len();
                if let Some(&k) = known.get(full) {
                    if k == usize::MAX || explicit { return None; }
                    parent = k;
                } else {
                    if dirs.len() >= 8192 { return None; }
                    let fd = if let Some(d) = &dirs[parent].fd {
                        match directory(d.0, name) {
                            Ok(f) => Some(f), Err(sys::ENOENT) => None, _ => return None,
                        }
                    } else { None };
                    let restore = (explicit && fd.is_none()).then_some(index);
                    known.insert(full, dirs.len());
                    dirs.push(Folder { parent, name, fd, restore });
                    parent = dirs.len() - 1;
                }
                start = i + 1;
            }
            let name = &p[start..];
            if dir {
                targets.push((!opts.junk && dirs[parent].restore.is_some()).then_some(Target { parent, name }));
                continue;
            }
            if known.insert(p, usize::MAX).is_some() { return None; }
            if let Some(d) = &dirs[parent].fd {
                match sys::stat_at(d.0, &sys::cstr(name), false) {
                    Err(sys::ENOENT) => {}
                    Ok(s) if opts.overwrite == b'n' && s.mode & sys::S_IFMT == sys::S_IFREG => { targets.push(None); continue; }
                    _ => return None,
                }
            }
            targets.push(Some(Target { parent, name }));
        }
        let mut lim = [0; 2];
        if unsafe { sys::getrlimit(7, &mut lim) } < 0 || dirs.len() + 16 > lim[0] as usize { return None; }
        let mut cache = Vec::new();
        for (e, t) in files.iter_mut().zip(&targets) {
            if t.is_none() { continue; }
            e.check(r, Some(&mut cache))?;
            if e.actual != e.crc() { return None; }
        }
        // Verify unnamed file support and write access before making any directories.
        let mut needed = vec![false; dirs.len()];
        for t in targets.iter().flatten() { needed[t.parent] = true; }
        for (i, d) in dirs.iter().enumerate().rev() {
            if let Some(fd) = &d.fd {
                if needed[i] { temporary(fd.0, 0o600).ok()?; }
            } else { needed[d.parent] = true; }
        }
        Some(Self { dirs, targets, cache })
    }
    fn fd(&self, id: usize) -> i32 { self.dirs[id].fd.as_ref().unwrap().0 }
    fn write(&mut self, files: &[Entry], opts: &Options, r: &mut Reader, out: &mut cli::Out) -> Result<(), i32> {
        for i in 1..self.dirs.len() {
            let d = &self.dirs[i];
            if d.fd.is_none() {
                let parent = self.fd(d.parent);
                let mode = if d.restore.and_then(|i| files[i].permissions()).is_some() { 0o700 } else { 0o777 };
                self.dirs[i].fd = Some(mkdir(parent, d.name, mode)?);
            }
        }
        let mut path = opts.dir.unwrap_or_default().to_vec();
        if !path.is_empty() && !path.ends_with(b"/") { path.push(b'/'); }
        let prefix = path.len();
        for (e, target) in files.iter().zip(&self.targets) {
            let Some(t) = target else { continue };
            if opts.quiet == 0 {
                path.truncate(prefix);
                path.extend_from_slice(if opts.junk { t.name } else { e.name() });
                if t.name.is_empty() { out.put(b"   creating: "); out.put(&path); }
                else { progress(&mut out.buf, e.label(), &path); }
                out.put(b"\n");
            }
            if t.name.is_empty() { continue; }
            let d = self.fd(t.parent);
            let mode = e.permissions();
            let file = temporary(d, if mode.is_some() { 0o600 } else if e.attr() & 1 != 0 { 0o444 } else { 0o666 })?;
            let mut err = 5;
            e.copy(r, &self.cache, &mut |s| sys::write_all(file.0, s).map_err(|e| err = e).ok()).ok_or(err)?;
            metadata(&file, mode, e.times())?;
            publish(file, d, t.name)?;
        }
        for d in self.dirs.iter().rev() {
            if let Some(i) = d.restore {
                let e = &files[i];
                metadata(d.fd.as_ref().unwrap(), e.permissions(), e.times())?;
            }
        }
        Ok(())
    }
}

pub(super) fn run(zip: &Archive, opts: &Options, files: &mut [Entry], r: &mut Reader) -> Option<i32> {
    let mut plan = Plan::prepare(opts, files, r)?;
    let mut out = cli::Out::new();
    opts.heading(zip, &mut out);
    let result = plan.write(files, opts, r, &mut out);
    out.flush();
    if let Err(e) = result {
        cli::say(&[b"cannot extract ", &zip.name, b": ", &sys::strerr(e)]);
        return Some(if e == 28 { 50 } else { 2 });
    }
    Some(if opts.warnings(&mut out) || files.is_empty() { 11 } else { 0 })
}
