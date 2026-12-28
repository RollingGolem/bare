// A listing normally keeps just the directories on the current branch. Size,
// pruning and singleton folding need the children before the parent can print.
use alloc::{collections::BTreeSet, sync::Arc};
use bare::{cli, locale as loc, prelude::*, rt, sys};
use core::cmp::Ordering;

mod filter;
mod input;
mod options;
mod output;
use options::{fail, Format, Input, Options, Sort};
use output::Output;

type Arg = &'static [u8];
type Id = (u64, u64);
const DIR: u32 = sys::S_IFDIR;
const FILE: u32 = sys::S_IFREG;
const LINK: u32 = 0o120000;

#[derive(Default)]
struct Meta {
    id: Id, dest: Id, size: u64, uid: u32, gid: u32, modified: i64, changed: i64,
    link: Vec<u8>, note: Option<Arc<[u8]>>, label: Vec<u8>, acl: bool,
}

#[derive(Default)]
struct Entry {
    name: Box<[u8]>, mode: u32, target: u32,
    meta: Option<Box<Meta>>, sub: usize, head: u128, index: u32, known: u8, linked: bool, clipped: bool, index_here: bool,
}

#[derive(Default)]
struct List { entries: Vec<Entry>, error: Issue }

struct Visit { level: usize, last: bool, children: bool, error: Issue }

#[derive(Default, PartialEq, Clone, Copy)]
enum Issue { #[default] None, Open, Loop, Limit(usize) }

impl Entry {
    fn new(name: &[u8], mode: u32) -> Self {
        Self { name: name.into(), mode, target: mode, ..Self::default() }
    }
    fn kind(&self) -> u32 { self.mode & sys::S_IFMT }
    fn dir(&self) -> bool { self.target & sys::S_IFMT == DIR }
    fn traversable(&self, o: &Options) -> bool { self.dir() && (!self.linked || o.follow) }
    fn meta(&self) -> &Meta {
        static EMPTY: Meta = Meta { id: (0,0), dest: (0,0), size: 0, uid: 0, gid: 0, modified: 0, changed: 0,
            link: Vec::new(), note: None, label: Vec::new(), acl: false };
        self.meta.as_deref().unwrap_or(&EMPTY)
    }
    fn stat(&mut self, s: sys::Stat) {
        self.mode = s.mode;
        self.target = s.mode;
        let m = self.meta.get_or_insert_default();
        m.id = (s.dev, s.ino);
        m.dest = m.id;
        m.size = s.size as u64;
        m.uid = s.uid;
        m.gid = s.gid;
        m.modified = s.mtime;
        m.changed = s.ctime;
    }
    #[inline(never)]
    fn link(&mut self, fd: i32, name: &[u8]) {
        let m = self.meta.get_or_insert_default();
        self.linked = true;
        let mut buf = [0u8; 4096];
        let n = unsafe { rt::call(267, fd as usize, name.as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0) }; // readlinkat
        if n > 0 { m.link.extend_from_slice(&buf[..n as usize]); }
        if let Ok(s) = sys::stat_at(fd, name, true) {
            self.target = s.mode;
            m.dest = (s.dev, s.ino);
        } else {
            self.target = 0;
            m.dest = (0,0);
        }
    }
    fn attributes(&mut self, path: &[u8], o: &Options) {
        let p = sys::cstr(path);
        let m = self.meta.get_or_insert_default();
        let get = |key: &[u8], buf: &mut [u8]| unsafe {
            rt::call(191, p.as_ptr() as usize, key.as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0)
        };
        if o.acl { m.acl = get(b"system.posix_acl_access\0", &mut []) > 0; }
        if o.selinux {
            let mut buf = [0u8; 1024];
            let n = get(b"security.selinux\0", &mut buf);
            if n > 0 { m.label.extend_from_slice(buf[..n as usize].strip_suffix(b"\0").unwrap_or(&buf[..n as usize])); }
        }
    }
    fn absolute(&self, o: &Options) -> bool {
        self.linked && self.traversable(o) && self.meta().link.starts_with(b"/")
    }
    fn tail(&self, o: &Options) -> &[u8] {
        if self.linked && self.traversable(o) && !self.absolute(o) { &self.meta().link } else { &self.name }
    }
    fn parent<'a>(&self, path: &'a [u8], o: &Options) -> &'a [u8] {
        path.strip_suffix(self.tail(o)).unwrap_or_default()
    }
}

fn join(path: &mut Vec<u8>, name: &[u8]) {
    if !path.is_empty() && !path.ends_with(b"/") { path.push(b'/'); }
    path.extend_from_slice(name);
}

// Version runs beginning with zero sort as fractions, other runs as integers.
fn version(mut a: &[u8], mut b: &[u8]) -> Ordering {
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let n = |s: &[u8]| s.iter().take_while(|b| b.is_ascii_digit()).count();
            let (i, j) = (n(a), n(b));
            let c = if x == b'0' || y == b'0' {
                let z = |s: &[u8]| s.iter().take_while(|&&b| b == b'0').count();
                let (u,v) = (z(a),z(b));
                v.cmp(&u).then_with(|| (i == u).cmp(&(j == v))).then_with(|| {
                    let k = (i.min(j) + 1).min(a.len()).min(b.len());
                    a[..k].cmp(&b[..k]).then_with(|| i.cmp(&j))
                })
            } else { i.cmp(&j).then_with(|| a[..i].cmp(&b[..j])) };
            if c != Ordering::Equal { return c; }
            a = &a[i..]; b = &b[j..];
        } else {
            if x != y { return x.cmp(&y); }
            a = &a[1..]; b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

fn sort(o: &Options, files: &mut [Entry]) {
    if o.sort == Sort::None || files.len() < 2 { return; }
    let locale = loc::cur(1);
    let n = files.len();
    let mut keys = Vec::<Vec<u8>>::new();
    if locale.iso && o.sort != Sort::Version {
        for (i, f) in files.iter_mut().enumerate() {
            f.index = i as u32;
            if f.name.is_ascii() { f.head = loc::head(&f.name); f.known = 128; }
            else {
                let n = f.name.iter().position(|c| !c.is_ascii()).unwrap();
                f.head = loc::head(&f.name[..n]);
                f.known = 128 - (f.head.trailing_zeros() as u8 & !7);
            }
        }
    }
    files.sort_by(|a,b| {
        if o.first != 0 && a.dir() != b.dir() {
            return if a.dir() == (o.first > 0) { Ordering::Less } else { Ordering::Greater };
        }
        let c = match o.sort {
            Sort::Version => version(&a.name, &b.name),
            Sort::Size => b.meta().size.cmp(&a.meta().size),
            Sort::Mtime => a.meta().modified.cmp(&b.meta().modified),
            Sort::Ctime => a.meta().changed.cmp(&b.meta().changed),
            _ => Ordering::Equal,
        }.then_with(|| {
            if !locale.iso || o.sort == Sort::Version { return a.name.cmp(&b.name); }
            // ASCII prefixes can decide the order before a non-ASCII suffix.
            if (a.head ^ b.head).leading_zeros() < a.known.min(b.known) as u32 { return a.head.cmp(&b.head); }
            // Transform only ties, at most once per file.
            if keys.is_empty() { keys.resize_with(n, Vec::new); }
            for f in [a,b] {
                let key = &mut keys[f.index as usize];
                if key.is_empty() {
                    key.reserve(f.name.len()*8);
                    loc::key(&f.name, locale, key);
                }
            }
            keys[a.index as usize].cmp(&keys[b.index as usize])
        });
        if o.reverse { c.reverse() } else { c }
    });
}

struct Tree<'a> {
    o: &'a Options,
    filter: filter::Filter,
    seen: BTreeSet<Id>,
    lists: Vec<List>,
    device: u64,
    eager: bool,
    failed: bool,
    folded: usize,
}

impl<'a> Tree<'a> {
    fn new(o: &'a Options) -> Self {
        Self { o, filter: filter::Filter::new(o), seen: BTreeSet::new(), lists: vec![], device: 0,
            failed: false, eager: o.eager(), folded: 0 }
    }

    fn root(&mut self, out: &mut Output, name: &[u8], last: bool) {
        let o = self.o;
        let mut path = name.to_vec();
        if o.full { while path.len() > 1 && path.ends_with(b"/") { path.pop(); } }
        out.root_len = if o.format == Format::Html { path.len() } else { name.len() };
        let mut e = Entry::new(&path, 0);
        if let Some(s) = sys::do_stat(&path, false) {
            e.stat(s);
            self.device = s.dev;
        } else { self.failed = true; }
        if o.input != Input::Disk { input::read(self, &mut e); }
        self.show(out, e, path, last);
    }

    fn list(&mut self, path: &mut Vec<u8>, matched: bool) -> List {
        let o = self.o;
        let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) };
        if fd < 0 { return List { error: Issue::Open, ..List::default() }; }
        let raw = sys::list(fd).unwrap_or_else(|(v,_)| v);
        let mut entries = Vec::with_capacity((raw.len() / 40).min(4096));
        let stat = o.metadata() || o.du || o.format == Format::Html && o.color || matches!(o.sort, Sort::Size | Sort::Mtime | Sort::Ctime);
        // Reading names without search permission works, but lstat of every name fails.
        let searchable = stat || unsafe { sys::faccessat(fd, c".".as_ptr().cast(), 1, 0x200) != -1 };
        let base = path.len();
        if searchable {
            for (_, ty, name0) in sys::entries(&raw) {
                let name = &name0[..name0.len()-1];
                if name[0] == b'.' && (!o.all || name == b"." || name == b"..") { continue; }
                if o.format == Format::Html && name == output::INDEX { continue; }
                let kind = (ty as u32) << 12;
                if o.dirs && !matches!(kind, 0 | DIR | LINK) { continue; }
                let mut e = Entry::new(name, kind);
                if stat || kind == 0 || kind == LINK || kind == DIR && (o.follow || o.xdev || o.color) ||
                    kind == FILE && (o.classify || o.color) {
                    let Ok(s) = sys::stat_at(fd, name0, false) else { continue };
                    e.stat(s);
                    if e.kind() == LINK { e.link(fd, name0); }
                }
                if o.dirs && !e.dir() { continue; }
                if self.filter.active || o.acl || o.selinux {
                    join(path, name);
                    let keep = self.filter.keep(o, &mut e, path, matched);
                    if keep && (o.acl || o.selinux) { e.attributes(path, o); }
                    path.truncate(base);
                    if !keep { continue; }
                }
                entries.push(e);
            }
        }
        unsafe { sys::close(fd); }
        if o.limit != 0 && entries.len() > o.limit {
            return List { error: Issue::Limit(entries.len()), entries: vec![] };
        }
        List { error: Issue::None, entries }
    }

    fn store(&mut self, e: &mut Entry, list: List) {
        if !list.entries.is_empty() || list.error != Issue::None {
            self.lists.push(list);
            e.sub = self.lists.len();
        }
    }
    fn take(&mut self, e: &mut Entry) -> List {
        match core::mem::take(&mut e.sub) {
            0 => List::default(),
            id => core::mem::take(&mut self.lists[id-1]),
        }
    }
    fn finish(&mut self, e: &mut Entry, sub: List, matched: bool) -> bool {
        let o = self.o;
        if o.prune && sub.entries.is_empty() {
            let keep = if o.input != Input::Disk { matched } else { o.match_dirs && !matched && self.filter.preserve(o, e) };
            if !keep { return false; }
        }
        self.store(e, sub);
        true
    }

    fn order(&mut self, entries: &mut [Entry]) {
        // Fold only visible runs and join each path once, before sorting.
        if self.o.condense {
            for e in entries.iter_mut() {
                if e.sub == 0 || e.linked && self.o.input == Input::Disk { continue; }
                let mut name = core::mem::take(&mut e.name).into_vec();
                while e.sub != 0 {
                    let sub = &mut self.lists[e.sub-1];
                    if sub.entries.len() != 1 || !sub.entries[0].dir() { break; }
                    let only = sub.entries.pop().unwrap();
                    name.push(b'/');
                    name.extend(&*only.name);
                    e.sub = only.sub;
                    self.folded += 1;
                    if e.sub != 0 { self.lists[e.sub-1].error = Issue::None; }
                }
                e.name = name.into();
            }
        }
        sort(self.o, entries);
    }

    fn allowed(&self, e: &Entry) -> bool { !self.o.xdev || e.meta().dest.0 == self.device }

    fn open(&mut self, e: &mut Entry, path: &mut Vec<u8>, level: usize, matched: bool) -> List {
        let o = self.o;
        if level != 0 && (!e.traversable(o) || !self.allowed(e)) { return List::default(); }
        if o.follow && !self.seen.insert(e.meta().dest) && level != 0 && e.linked {
            if level < o.depth { return List { error: Issue::Loop, ..List::default() }; }
            e.clipped = self.eager;
        }
        if level >= o.depth { return List::default(); }
        let begin = self.filter.mark();
        self.filter.enter(path, level, self.eager && o.roots.len() > 1);
        let end = self.filter.mark();
        let mut list = self.list(path, matched);
        if self.eager {
            if level == 0 && matches!(list.error, Issue::Limit(_)) { list.error = Issue::Open; }
            if list.entries.is_empty() { return list; }
            list.entries.retain_mut(|child| {
                if child.dir() && self.allowed(child) {
                    let base = path.len();
                    let mut absolute;
                    let next = if child.absolute(o) { absolute = child.meta().link.clone(); &mut absolute }
                        else { path.push(b'/'); path.extend(child.tail(o)); &mut *path };
                    let hit = matched || self.filter.directory(o, next);
                    let sub = self.open(child, next, level + 1, hit);
                    path.truncate(base);
                    if !self.finish(child, sub, matched) { return false; }
                }
                if o.du { e.meta.get_or_insert_default().size = e.meta().size.wrapping_add(child.meta().size); }
                true
            });
            if !list.entries.is_empty() { self.filter.leave(begin, end); }
        } else if level != 0 && list.error != Issue::None {
            self.failed = true;
        }
        list
    }

    // A path list may be much deeper than a kernel pathname. Keep pending
    // siblings here so neither walking the tree nor dropping it recurses.
    fn show(&mut self, out: &mut Output, root: Entry, mut path: Vec<u8>, last: bool) {
        struct Frame {
            entry: Entry, children: alloc::vec::IntoIter<Entry>, visit: Visit,
            base: usize, prefix: usize, mark: usize, restore: Option<Vec<u8>>,
        }
        let o = self.o;
        let mut stack = Vec::<Frame>::new();
        let mut current = Some((root, last));
        loop {
            let level = stack.len();
            if let Some((mut e, last)) = current.take() {
                let base = path.len();
                let mark = self.filter.mark();
                let mut target = None;
                if level == 0 {
                    if o.input == Input::Disk { self.filter.parents(&path); }
                } else {
                    if e.absolute(o) { target = Some(e.meta().link.clone()); }
                    else if e.linked && o.follow && path.ends_with(b"/") {
                        target = Some([path.as_slice(), b"/", e.tail(o)].concat());
                    }
                    join(&mut path, e.tail(o));
                }
                let mut list = if o.input == Input::Disk && (level == 0 || !self.eager) {
                    let matched = level == 0 && self.filter.directory(o, &path);
                    self.open(&mut e, target.as_mut().unwrap_or(&mut path), level, matched)
                } else if level != 0 && (level >= o.depth || o.input != Input::Disk && (o.xdev || !e.traversable(o))) {
                    List::default()
                } else if e.clipped { List { error: Issue::Loop, ..List::default() } }
                else { self.take(&mut e) };
                self.order(&mut list.entries);
                let visit = Visit { level, last, children: !list.entries.is_empty(), error: list.error };
                e.index_here = o.rerun && level == o.depth && e.traversable(o) && self.allowed(&e);
                out.failed = self.failed;
                out.start(&e, &path, base, &visit);
                if !visit.children {
                    out.end(&e, &visit);
                    if !self.eager { self.filter.restore(mark); }
                    path.truncate(base);
                } else {
                    let prefix = out.push(&visit, &e);
                    let restore = target.map(|to| core::mem::replace(&mut path, to));
                    stack.push(Frame { entry: e, children: list.entries.into_iter(), visit, base, prefix, mark, restore });
                }
            }
            let Some(parent) = stack.last_mut() else { break };
            if let Some(e) = parent.children.next() {
                let last = parent.children.len() == 0;
                if e.dir() { current = Some((e, last)); continue; }
                let base = path.len();
                if o.full || o.hyperlink && o.format == Format::Text { join(&mut path, &e.name); }
                let visit = Visit { level: stack.len(), last, children: false, error: Issue::None };
                out.start(&e, &path, base, &visit);
                out.end(&e, &visit);
                path.truncate(base);
            } else {
                let f = stack.pop().unwrap();
                out.pop(f.prefix, f.visit.level);
                out.end(&f.entry, &f.visit);
                if let Some(p) = f.restore { path = p; }
                path.truncate(f.base);
                if !self.eager { self.filter.restore(f.mark); }
            }
        }
        self.lists.clear();
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let o = Options::parse(args);
    let mut tree = Tree::new(&o);
    let fd = if let Some(file) = o.output {
        let fd = unsafe { sys::open(sys::cstr(file).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o666) };
        if fd < 0 { fail(&[b"invalid filename '", file, b"'\n"]); }
        fd
    } else { o.fd };
    if o.version { let _ = sys::write_all(fd, &output::version(&o)); return 0; }
    let mut out = Output::new(&o, fd);
    for (i, &name) in o.roots.iter().enumerate() { tree.root(&mut out, name, i+1 == o.roots.len()); }
    out.finish(tree.folded);
    if o.output.is_some() { unsafe { sys::close(fd); } }
    if tree.failed { 2 } else { 0 }
}
