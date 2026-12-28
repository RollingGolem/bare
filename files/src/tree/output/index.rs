use super::*;

pub(in crate::tree) const INDEX: Arg = b"00Tree.html";

#[derive(Default)]
pub(super) struct Scope { pub root: Vec<u8>, pub ancestors: Vec<Id> }

fn open(dir: i32, path: &[u8], flags: i32, beneath: bool) -> i32 {
    // openat2: RESOLVE_NO_SYMLINKS, optionally RESOLVE_BENEATH.
    let mode = if flags & sys::O_CREAT != 0 { 0o666 } else { 0 };
    let how = [(flags | sys::O_CLOEXEC) as u64, mode, if beneath { 4 | 8 } else { 4 }];
    unsafe { rt::call(437, dir as usize, sys::cstr(path).as_ptr() as usize,
        how.as_ptr() as usize, core::mem::size_of_val(&how), 0, 0) as i32 }
}

impl Output<'_> {
    // Confine implicit writes to the listed tree. Pin the parent and verify
    // the file before truncating, even if a directory entry changed meanwhile.
    fn create(&self, path: &[u8]) -> i32 {
        const DIRECTORY: i32 = (1 << 21) | (1 << 16); // O_PATH | O_DIRECTORY
        let bad = || {
            let mut file = path.to_vec();
            join(&mut file, INDEX);
            fail(&[b"invalid filename '", &file, b"'\n"])
        };
        let dir = if !self.scope.ancestors.is_empty() {
            let root = self.scope.root.as_slice();
            let Some(rel) = path.strip_prefix(root) else { bad() };
            if !root.ends_with(b"/") && !rel.starts_with(b"/") { bad(); }
            let base = open(-100, root, DIRECTORY, false);
            if base < 0 { bad(); }
            let dir = open(base, rel.strip_prefix(b"/").unwrap_or(rel), DIRECTORY, true);
            unsafe { sys::close(base); }
            if dir < 0 { bad(); }
            let Some(s) = sys::do_fstat(dir) else { bad() };
            if self.scope.ancestors.contains(&(s.dev, s.ino)) { bad(); }
            dir
        } else { open(-100, path, DIRECTORY, self.o.input != Input::Disk) };
        if dir < 0 { bad(); }
        let existing = sys::stat_at(dir, &sys::cstr(INDEX), false).ok();
        let flags = sys::O_WRONLY | 0o4000 | if existing.is_none() { sys::O_CREAT | sys::O_EXCL } else { 0 };
        if existing.is_some_and(|s| s.mode & sys::S_IFMT != FILE || s.nlink != 1) { bad(); }
        let fd = open(dir, INDEX, flags, true);
        unsafe { sys::close(dir); }
        if fd < 0 { bad(); }
        if let Some(mut st) = existing {
            let id = (st.dev, st.ino);
            if unsafe { sys::fstat(fd, &mut st) } != 0 || (st.dev, st.ino) != id || st.nlink != 1 ||
                unsafe { rt::call(77, fd as usize, 0, 0, 0, 0, 0) } != 0 { bad(); }
        }
        fd
    }
    pub(super) fn index(&mut self, path: &[u8]) {
        self.flush();
        let fd = self.create(path);
        let mut tree = Tree::new(self.o);
        let mut out = Output::new(self.o, fd);
        out.inherited = self.o.depth - 1;
        out.scope = core::mem::take(&mut self.scope);
        tree.root(&mut out, path, true);
        self.scope = core::mem::take(&mut out.scope);
        self.total = out.total;
        self.root_len = out.root_len;
        self.indexed = true;
        out.finish(tree.folded);
        unsafe { sys::close(fd); }
    }
}
