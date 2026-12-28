use super::*;
use bare::fs::{self, Fd};

pub(in crate::tree) const INDEX: Arg = b"00Tree.html";

#[derive(Default)]
pub(super) struct Scope { pub root: Vec<u8>, pub ancestors: Vec<Id> }

impl Output<'_> {
    // Confine implicit writes to the listed tree. Pin the parent and verify
    // the file before truncating, even if a directory entry changed meanwhile.
    fn create(&self, path: &[u8]) -> Fd {
        let bad = || -> ! {
            let mut file = path.to_vec();
            join(&mut file, INDEX);
            fail(&[b"invalid filename '", &file, b"'\n"])
        };
        let folder = |dir, path: &[u8], beneath| {
            fs::open2(dir, path, (fs::PATH | fs::DIRECTORY) as u64, 0, if beneath { 12 } else { 4 })
                .unwrap_or_else(|_| bad())
        };
        let dir = if !self.scope.ancestors.is_empty() {
            let root = self.scope.root.as_slice();
            let Some(rel) = path.strip_prefix(root) else { bad() };
            if !root.ends_with(b"/") && !rel.starts_with(b"/") { bad(); }
            let base = folder(fs::CWD, root, false);
            let dir = folder(base.0, rel.strip_prefix(b"/").unwrap_or(rel), true);
            let s = dir.stat().unwrap_or_else(|_| bad());
            if self.scope.ancestors.contains(&fs::id(&s)) { bad(); }
            dir
        } else { folder(fs::CWD, path, self.o.input != Input::Disk) };
        let old = sys::stat_at(dir.0, INDEX, false).ok();
        if old.is_some_and(|s| fs::kind(&s) != FILE || s.nlink != 1) { bad(); }
        let fd = fs::write_regular(&dir, INDEX, old.is_none(), false).unwrap_or_else(|_| bad());
        if let Some(st) = old {
            let now = fd.stat().unwrap_or_else(|_| bad());
            if fs::id(&now) != fs::id(&st) || now.nlink != 1 || fd.truncate(0).is_err() { bad(); }
        }
        fd
    }
    pub(super) fn index(&mut self, path: &[u8]) {
        self.flush();
        let fd = self.create(path);
        let mut tree = Tree::new(self.o);
        let mut out = Output::new(self.o, fd.0);
        out.inherited = self.o.depth - 1;
        out.scope = core::mem::take(&mut self.scope);
        tree.root(&mut out, path, true);
        self.scope = core::mem::take(&mut out.scope);
        self.total = out.total;
        self.root_len = out.root_len;
        self.indexed = true;
        out.finish(tree.folded);
    }
}
