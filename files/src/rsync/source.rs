use super::*;
use alloc::{collections::BTreeMap, rc::Rc};

pub(super) struct Root {
    pub parent: Rc<Fd>, pub name: Box<[u8]>, pub stat: Stat, pub pick: Pick,
}

#[derive(Default)]
pub(super) struct Pick {
    pub scan: bool,
    pub listed: u8,
    pub children: BTreeMap<Box<[u8]>, Pick>,
}

pub(super) fn roots(f: &Flags) -> Option<Vec<Root>> {
    let mut roots = vec![];
    if let Some(file) = f.files {
        if f.dest.is_none() { return None; }
        let base = Rc::new(directory(f.src[0])?);
        let (pick, dot) = files(f, &base, file)?;
        if dot {
            roots.push(Root { stat: base.stat().ok()?, parent: base, name: b".".as_slice().into(), pick });
        } else {
            for (name, pick) in pick.children {
                let stat = at(&base, &name)??;
                roots.push(Root { parent: base.clone(), name, stat, pick });
            }
        }
    } else {
        for &path in &f.src {
            let dot = path.ends_with(b"/") || path::base(path) == b".";
            if dot && f.src.len() > 1 { return None; }
            let (parent, name) = if dot { (directory(path)?, b".".as_slice()) }
                else { (directory(path::dir(path))?, path::base(path)) };
            let Some(stat) = at(&parent, name)? else {
                if f.ignore_missing && !dot { continue; }
                return None;
            };
            if !dot && !f.selected(name, kind(&stat) == DIR) { continue; }
            let pick = Pick { scan: f.recursive || dot, ..Pick::default() };
            roots.push(Root { parent: Rc::new(parent), name: name.into(), stat, pick });
        }
    }
    roots.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    if roots.windows(2).any(|p| p[0].name == p[1].name) { return None; }
    roots.sort_by_key(|x| kind(&x.stat) == DIR);
    Some(roots)
}

// Only regular named lists. Positional reads leave inherited input untouched.
fn files(f: &Flags, base: &Fd, file: &[u8]) -> Option<(Pick, bool)> {
    let dir = directory(path::dir(file))?;
    let list = fs::regular(dir.0, path::base(file), true).ok()?;
    let s = list.stat().ok()?;
    if s.size as u64 > 2 << 20 || file.ends_with(b"/") || s.dev != dir.stat().ok()?.dev { return None; }
    let mut data = vec![0; s.size as usize];
    fs::pread(list.0, 0, &mut data).ok()?;
    if !stable(&list, &s) { return None; }
    let mut root = Pick::default();
    let mut dot = false;
    let mut count = 0;
    for mut p in data.split(|&c| if f.null { c == 0 } else { matches!(c, b'\n' | b'\r') }) {
        if p.is_empty() || matches!(p[0], b';' | b'#') { continue; }
        if p.len() >= 4096 || p.contains(&0) { return None; }
        p = p.strip_prefix(b"/").unwrap_or(p);
        if let Some(rest) = p.strip_prefix(b"./") { dot |= f.selected(b".", true); p = rest; }
        if matches!(p, b"" | b".") {
            dot = true;
            root.scan = true;
            root.listed = root.listed.saturating_add(1);
            continue;
        }
        let slash = p.ends_with(b"/");
        if slash { p = &p[..p.len()-1]; }
        if p.split(|&c| c == b'/').any(|c| matches!(c, b"" | b"." | b"..") || c.len() > 255) { return None; }
        // Validate before indexing implied directories. A missing leaf adds none.
        let st = match base.beneath(p, PATH | NOFOLLOW, 0) {
            Ok(fd) => fd.stat().ok()?,
            Err(sys::ENOENT) if f.ignore_missing => continue,
            _ => return None,
        };
        let dir = kind(&st) == DIR;
        if slash && !dir { return None; }
        if !f.selected(p, dir) { continue; }
        let mut pick = &mut root;
        for (i, name) in p.split(|&c| c == b'/').enumerate() {
            count += 1;
            if i >= DEPTH || count > 131072 { return None; }
            pick = pick.children.entry(name.into()).or_default();
        }
        pick.scan |= dir && (slash || f.recursive);
        pick.listed = pick.listed.saturating_add(1);
    }
    Some((root, dot))
}

pub(super) fn entries(data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    sys::entries(data).filter_map(|(_, t, p)| {
        let name = &p[..p.len()-1];
        (!matches!(name, b"." | b"..")).then_some((t, name))
    })
}

pub(super) fn each(data: &[u8], sorted: bool, reverse: bool, visit: impl FnMut((u8, &[u8])) -> Option<()>) -> Option<()> {
    if !sorted { return entries(data).try_for_each(visit); }
    let mut names: Vec<_> = entries(data).collect();
    names.sort_unstable_by_key(|&(t, n)| (t == 4, n));
    if reverse { names.into_iter().rev().try_for_each(visit) } else { names.into_iter().try_for_each(visit) }
}

impl Root {
    // A lone empty directory can be renamed just like a lone file.
    pub fn many(&self, f: &Flags) -> Option<bool> {
        if self.pick.listed > 1 { return Some(true); }
        if kind(&self.stat) != DIR { return Some(false); }
        if !self.pick.children.is_empty() { return Some(true); }
        if !self.pick.scan { return Some(false); }
        let dir = self.parent.beneath(&self.name, fs::DIRECTORY, 0).ok()?;
        let data = dir.entries(MAX_DIR)?;
        let mut path = vec![];
        if &*self.name != b"." { path.extend(&self.name); path.push(b'/'); }
        let len = path.len();
        for (t, name) in entries(&data) {
            if t == 0 { return None; }
            path.truncate(len);
            path.extend(name);
            if f.selected(&path, t == 4) { return Some(true); }
        }
        Some(false)
    }
}
