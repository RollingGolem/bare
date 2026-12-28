use super::*;
use alloc::collections::BTreeMap;

#[derive(Default)]
struct Node { parent: usize, entry: Entry, children: Vec<Entry>, matched: bool, skip: bool }

#[derive(Default)]
struct Paths<'a> {
    ids: BTreeMap<(usize, &'a [u8]), usize>,
    nodes: Vec<Node>,
}

impl<'a> Paths<'a> {
    fn add(&mut self, parent: usize, name: &'a [u8], dir: bool, link: Option<&[u8]>) -> usize {
        let id = *self.ids.entry((parent, name)).or_insert_with(|| {
            self.nodes.push(Node { parent, entry: Entry::new(name, FILE), ..Node::default() });
            self.nodes.len() - 1
        });
        let e = &mut self.nodes[id].entry;
        e.mode = if link.is_some() { LINK } else if dir { DIR } else { FILE };
        if dir { e.target = DIR; }
        else if link.is_some() { e.target = FILE; }
        if let Some(to) = link {
            e.linked = true;
            e.meta.get_or_insert_default().link = to.to_vec();
        }
        id
    }

    fn assemble(mut self, tree: &mut Tree, root: &mut Entry) {
        drop(self.ids);
        let o = tree.o;
        let (mut path, mut ancestors, mut cached) = (vec![b'/'], vec![], 0);
        // Parent ids are assigned first. Select forwards, then fold backwards.
        for id in 1..self.nodes.len() {
            let p = self.nodes[id].parent;
            self.nodes[p].entry.target = DIR;
        }
        for id in 1..self.nodes.len() {
            let (older, later) = self.nodes.split_at_mut(id);
            let n = &mut later[0];
            let parent = &older[n.parent];
            let e = &mut n.entry;
            n.skip = parent.skip || o.dirs && !e.dir() || !o.all && e.name.starts_with(b".");
            if n.skip || !tree.filter.active { continue; }
            if cached != n.parent {
                let mut p = n.parent;
                while p != 0 { ancestors.push(p); p = older[p].parent; }
                path.truncate(1);
                while let Some(k) = ancestors.pop() { join(&mut path, &older[k].entry.name); }
                cached = n.parent;
            }
            let base = path.len();
            join(&mut path, &e.name);
            n.skip = !tree.filter.keep(o, e, &path, parent.matched);
            if e.dir() {
                n.matched = parent.matched || tree.filter.directory(o, &path);
                cached = id;
            } else { path.truncate(base); }
        }
        while let Some(Node { parent, mut entry, mut children, skip, matched }) = self.nodes.pop() {
            if skip { continue; }
            children.reverse();
            let list = List { entries: children, error: Issue::None };
            if self.nodes.is_empty() { tree.store(root, list); break; }
            if !entry.dir() || tree.finish(&mut entry, list, matched) {
                self.nodes[parent].children.push(entry);
            }
        }
    }
}

pub(super) fn read(tree: &mut Tree, root: &mut Entry) {
    let o = tree.o;
    let mut data = Vec::new();
    root.meta.get_or_insert_default().size = 0;
    if root.mode == 0 {
        tree.store(root, List { entries: vec![], error: Issue::Open });
        return;
    }
    let stdin = &*root.name == b".";
    let fd = if stdin { 0 } else { unsafe { sys::open(sys::cstr(&root.name).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) } };
    if fd < 0 {
        let _ = sys::write_all(2, &[b"tree: Error opening ", &*root.name, b" for reading.\n"].concat());
        return;
    }
    let _ = sys::read_all(fd, &mut data);
    if !stdin { unsafe { sys::close(fd); } }
    let mut paths = Paths::default();
    paths.nodes.push(Node::default());
    let mut stack = vec![0];
    for (i, line) in data.split(|&c| c == b'\n').enumerate() {
        let mut line = &line[..rt::memchr(line, 0).unwrap_or(line.len())];
        while let Some(short) = line.strip_suffix(b"\r") { line = short; }
        if line.is_empty() || line.starts_with(b"#") { continue; }
        let (mut name, to) = match o.ff_links.then(|| rt::memmem(line, b" -> ")).flatten() {
            Some(k) => (&line[..k], Some(&line[k+4..])),
            None => (line, None),
        };
        if o.input == Input::Tabs {
            let depth = name.iter().take_while(|&&b| b == b'\t').count();
            let name = &name[depth..];
            let Some(&parent) = stack.get(depth) else {
                let _ = sys::write_all(2, &[b"tree: Orphaned file [", name, b"] on line ", (i+1).to_string().as_bytes(),
                    b", check tab depth in file.\n"].concat());
                continue;
            };
            if depth > 0 {
                let e = &mut paths.nodes[parent].entry;
                e.mode = DIR;
                e.target = DIR;
            }
            stack.truncate(depth + 1);
            stack.push(paths.add(parent, name, false, to));
        } else {
            if to.is_some() {
                while let Some(s) = name.strip_suffix(b"/").or_else(|| name.strip_suffix(b"/.")) { name = s; }
            }
            let mut parent = 0;
            let mut parts = name.split(|&b| b == b'/').peekable();
            while let Some(part) = parts.next() {
                if part.is_empty() || part == b"." { continue; }
                let dir = parts.peek().is_some();
                parent = paths.add(parent, part, dir, if dir { None } else { to });
            }
        }
    }
    paths.assemble(tree, root);
}
