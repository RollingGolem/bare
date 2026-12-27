// Goes through the files. Folders are searched by several threads, but everything comes out in the order of a plain walk.
use crate::{ignore::{Git, Rules}, search::{put_name, put_number, put_sep, Bin, Found, List, Opts, Searcher, Source}};
use alloc::sync::Arc;
use bare::{cli, crew::{self, Crew, Job}, prelude::*, rt, sys, thread::Lock};
use core::{cell::UnsafeCell, ptr::null_mut, sync::atomic::{AtomicBool, Ordering::*}};

const CWD: i32 = -100;
const BATCH: usize = 32;
/// Files on disk like large writes.
const FULL: usize = 256 << 10;
/// An open folder. Its path ends in a slash, or is empty.
pub struct Dir { fd: i32, path: Vec<u8>, git: Option<Arc<Git>>, up: Option<Arc<Dir>>, /** Device and inode, if links are followed. */ id: (u64, u64) }
impl Drop for Dir { fn drop(&mut self) { if self.fd >= 0 { unsafe { sys::close(self.fd) }; } } }
/// The output of one task.
#[derive(Default)]
pub struct Piece { out: Vec<u8>, group: Option<usize>, notes: Vec<(usize, Vec<u8>)>, part: Option<Part> }
type Slot = crew::Slot<Piece>;
/// Files or a folder in a folder, their names each ending in a 0 byte; a range of a big file; or several tasks.
pub enum Task { Files(Arc<Dir>, Vec<u8>), Folder(Arc<Dir>, Vec<u8>), Part(Arc<Big>, usize), All(Vec<Task>) }
/// A file that several threads search in parts. `sum` is for whoever writes the output.
pub struct Big { fd: i32, path: Vec<u8>, size: usize, /** One match was enough. */ hit: AtomicBool, sum: UnsafeCell<Found> }
unsafe impl Sync for Big {}
unsafe impl Send for Big {}
impl Drop for Big { fn drop(&mut self) { unsafe { sys::close(self.fd) }; } }
pub struct Part { big: Arc<Big>, found: Found, marks: Vec<(usize, usize)>, last: bool }
const PART: usize = 1 << 20;

/// Standard output.
struct Out { buf: Vec<u8>, /** Groups of lines have been written, so the next one needs a separator. */ grouped: bool, sep: usize }
impl Out {
    fn put(&mut self, out: &mut Vec<u8>, group: &mut Option<usize>, notes: &mut Vec<(usize, Vec<u8>)>) {
        if let Some(g) = group.take() {
            if !self.grouped { out.drain(g..g + self.sep); for n in &mut *notes { if n.0 > g { n.0 -= self.sep; } } }
            self.grouped = true;
        }
        let mut at = 0;
        for (i, t) in notes.drain(..) { self.buf.extend_from_slice(&out[at..i]); at = i; self.flush(); let _ = sys::write_all(2, &t); }
        if self.buf.is_empty() && out.len() - at >= FULL / 4 { write(&out[at..]); } else { self.buf.extend_from_slice(&out[at..]); }
        if self.buf.len() >= FULL { self.flush(); }
        out.clear();
    }
    fn flush(&mut self) { write(&self.buf); self.buf.clear(); }
}
fn message(name: &[u8], why: &[u8]) -> Vec<u8> { [cli::name(), b": ", name, b": ", why, b"\n"].concat() }
fn write(b: &[u8]) { if let Err(e) = sys::write_all(1, b) { cli::say(&[b"write error: ", &sys::strerr(e)]); cli::exit(2) } }

pub struct Walk {
    o: Opts, rules: Rules, recurse: bool, follow: bool, skip_dirs: bool, /** Paths don't start with "./". */ dot: bool,
    out: UnsafeCell<Out>, found: AtomicBool, failed: AtomicBool, crew: Crew<Walk>, seed: UnsafeCell<Option<Searcher>>,
    /** Written buffers, for whoever needs one next: memory that has been used before is quicker. */ spare: Lock<Vec<Vec<u8>>>,
}
unsafe impl Sync for Walk {}
impl Walk {
    pub fn new(o: Opts, rules: Rules, recurse: bool, follow: bool, skip_dirs: bool, dot: bool, cpus: usize) -> Walk {
        let sep = o.sep.as_ref().map_or(0, |s| if let Some(c) = &o.color { c.sep_len(s) } else { s.len() } + 1);
        Walk { o, rules, recurse, follow, skip_dirs, dot, out: UnsafeCell::new(Out { buf: vec![], grouped: false, sep }), found: AtomicBool::new(false), failed: AtomicBool::new(false), crew: Crew::new(cpus), seed: UnsafeCell::new(None), spare: Lock::new(vec![]) }
    }
    pub fn run(&'static self, mut w: Searcher, given: &[&'static [u8]]) -> i32 {
        // A long list of files is searched like a folder.
        let given = if given.len() > BATCH && !self.recurse && !self.crew.alone() && !given.contains(&&b"-"[..]) {
            let here = Arc::new(Dir { fd: CWD, path: vec![], git: None, up: None, id: (0, 0) });
            self.spread(&mut w, Task::All(given.chunks(BATCH).map(|c| Task::Files(here.clone(), c.iter().flat_map(|f| [f, &b"\0"[..]].concat()).collect())).collect()));
            &[]
        } else { given };
        for &f in given {
            if self.recurse && f != b"-" && sys::is_dir(f) {
                if self.dot || !self.rules.skips_dir(f, true) { self.tree(&mut w, f); }
            } else {
                let f0 = sys::cstr(f);
                self.file(&mut w, CWD, &f0, if f == b"-" { self.o.label } else { f }, true, null_mut());
                self.put(&mut w);
            }
        }
        unsafe { (*self.out.get()).flush() };
        if self.failed.load(Relaxed) { 2 } else { !self.found.load(Relaxed) as i32 }
    }
    fn spread(&'static self, w: &mut Searcher, first: Task) {
        unsafe { if (*self.seed.get()).is_none() { *self.seed.get() = Some(w.clone()); } }
        self.crew.work(self, w, first);
    }
    /// Passes on what the only thread has written.
    fn put(&self, w: &mut Searcher) { unsafe { (*self.out.get()).put(&mut w.out, &mut w.group, &mut w.notes) } }
    fn fail(&self, w: &mut Searcher, name: &[u8], why: &[u8]) {
        self.failed.store(true, Relaxed);
        if !self.o.silent { self.note(w, name, why); }
    }
    fn note(&self, w: &mut Searcher, name: &[u8], why: &[u8]) { w.notes.push((w.out.len(), message(name, why))); }
    /// Searches one file, whose name in the folder dir ends in a 0 byte. `given`: on the command line. `slot`: null when there are no other threads.
    fn file(&'static self, w: &mut Searcher, dir: i32, name: &[u8], path: &[u8], given: bool, slot: *mut Slot) {
        let o = &self.o;
        let stdin = given && name == b"-\0";
        let fd = if stdin { 0 } else { unsafe { rt::call(257, dir as usize, name.as_ptr() as usize, (0o400 | sys::O_CLOEXEC | if self.rules.devices == Some(false) { 0o4000 } else { 0 }) as usize, 0, 0, 0) as i32 } }; // openat, O_NOCTTY, O_NONBLOCK
        if fd < 0 { return self.fail(w, path, &sys::strerr(-fd)); }
        let close = || if !stdin { unsafe { sys::close(fd) }; };
        let mut src = Source { fd, stdin, regular: false, split: false, part: None };
        src.regular = !given && self.rules.devices != Some(true);
        if given {
            if let Some(s) = sys::do_fstat(fd) {
                let t = s.mode & sys::S_IFMT;
                src.regular = t == sys::S_IFREG;
                if t == sys::S_IFDIR && self.skip_dirs || t != sys::S_IFDIR && !stdin && self.rules.skips(path, true) || self.rules.devices == Some(false) && !matches!(t, sys::S_IFREG | sys::S_IFDIR) { return close(); }
                let own = stdin && unsafe { sys::fcntl(0, 3, 0) } & 3 != 0;
                if o.stdout == Some((s.dev, s.ino)) && t == sys::S_IFREG && !o.stop && o.max > 1 && !own { close(); return self.fail(w, path, b"input file is also the output"); }
            }
        }
        src.split = src.regular && !stdin && !self.crew.alone() && o.max == usize::MAX && o.before.is_none() && o.after.is_none() && o.color.is_none() && !o.tab;
        let f = w.file(o, path, &src, &mut |w, now| if slot.is_null() { self.put(w); if now { unsafe { (*self.out.get()).flush() } } } else if w.out.len() > 1 << 20 { self.crew.early(self, slot, || self.put(w)) });
        if f.big > 0 {
            let big = Arc::new(Big { fd, path: path.to_vec(), size: f.big, hit: AtomicBool::new(false), sum: Default::default() });
            let parts = (0..big.size).step_by(PART).map(|at| Task::Part(big.clone(), at)).collect();
            return if slot.is_null() { self.put(w); self.spread(w, Task::All(parts)) } else { self.crew.queue(parts, slot) };
        }
        close();
        self.finish(&f, path, &mut w.out, &mut w.notes);
    }
    /// What there is to say about a file once it's been searched.
    fn finish(&self, f: &Found, path: &[u8], out: &mut Vec<u8>, notes: &mut Vec<(usize, Vec<u8>)>) {
        let o = &self.o;
        let mut note = |out: &Vec<u8>, why: &[u8]| notes.push((out.len(), message(path, why)));
        if f.error != 0 { self.failed.store(true, Relaxed); if !o.silent { note(out, &sys::strerr(f.error)); } }
        let lines = if f.nul.is_some() && o.bin == Bin::Skip { 0 } else { f.lines };
        if lines > 0 {
            self.found.store(true, Relaxed);
            if o.quiet { unsafe { sys::_exit(0) } }
        }
        if o.list != List::No {
            if (lines > 0) == (o.list == List::With) { put_name(out, o, path); out.push(if o.null { 0 } else { b'\n' }); }
        } else if o.count && !o.quiet {
            if o.names == Some(true) { put_name(out, o, path); put_sep(out, o); }
            put_number(out, lines);
            out.push(b'\n');
        }
        if !o.stop && !o.count && o.bin == Bin::Report && (f.broken || f.nul.map_or(false, |n| lines > n)) { note(out, b"binary file matches"); }
    }

    // ---- folders ----
    fn tree(&'static self, w: &mut Searcher, root: &[u8]) {
        // Folders stay open while files in them wait.
        let mut l = [0u64; 2];
        unsafe { if sys::getrlimit(7, &mut l) == 0 && l[0] < l[1] { l[0] = l[1]; sys::setrlimit(7, &l); } }
        let top = Arc::new(Dir { fd: -1, path: if self.dot { b"./".to_vec() } else { vec![] }, git: None, up: None, id: (0, 0) });
        self.spread(w, Task::Folder(top, sys::cstr(root)));
    }
    /// Turns a part's output into the file's: numbers the lines, and after the last part sums up.
    fn join(&self, p: Part, s: &mut Piece) {
        let sum = unsafe { &mut *p.big.sum.get() };
        if sum.nul.is_some() { s.out.clear(); } else if !p.marks.is_empty() {
            let mut t = Vec::with_capacity(s.out.len() + p.marks.len() * 8);
            let mut at = 0;
            for (i, n) in p.marks { t.extend_from_slice(&s.out[at..i]); put_number(&mut t, sum.total + n); at = i; }
            t.extend_from_slice(&s.out[at..]);
            s.out = t;
        }
        sum.nul = sum.nul.or(p.found.nul.map(|n| sum.lines + n));
        sum.lines += p.found.lines;
        sum.total += p.found.total;
        sum.broken |= p.found.broken;
        if sum.error == 0 { sum.error = p.found.error; }
        if p.last { self.finish(sum, &p.big.path, &mut s.out, &mut s.notes); }
    }
    /// Lists a folder and queues what's in it.
    fn folder(&'static self, w: &mut Searcher, up: &Arc<Dir>, name: &[u8], own: *mut Slot) {
        let o = &self.o;
        let top = up.fd < 0;
        let fd = unsafe { rt::call(257, if top { CWD } else { up.fd } as usize, name.as_ptr() as usize, (0o200000 | sys::O_CLOEXEC | if top || self.follow { 0 } else { 0o400000 }) as usize, 0, 0, 0) as i32 }; // openat, O_DIRECTORY, O_NOFOLLOW
        let mut path = if top && self.dot { vec![] } else { [if top { b"" } else { &up.path[..] }, &name[..name.len() - 1]].concat() };
        if fd < 0 { return self.fail(w, &path, &sys::strerr(-fd)); }
        let id = if self.follow { sys::do_fstat(fd).map_or((0, 0), |s| (s.dev, s.ino)) } else { (0, 0) };
        let mut d = Dir { fd, path: vec![], git: up.git.clone(), up: if self.follow { Some(up.clone()) } else { None }, id };
        if self.follow {
            let mut a = Some(up);
            while let Some(x) = a { if x.id == id { return self.note(w, &path, b"warning: recursive directory loop"); } a = x.up.as_ref(); }
        }
        if !path.is_empty() && path.last() != Some(&b'/') { path.push(b'/'); }

        let list = sys::list(fd).unwrap_or_else(|(l, e)| { self.fail(w, &path[..path.len().saturating_sub(1)], &sys::strerr(e)); l });
        let entries = || sys::entries(&list);
        if self.rules.git && entries().any(|e| e.2 == b".gitignore\0") {
            if let Ok(t) = sys::read_file(&[&path[..], b".gitignore"].concat()) { d.git = Some(Arc::new(Git::new(d.git.take(), path.len(), &t))); }
        }
        d.path = path;
        let d = Arc::new(d);
        let mut tasks: Vec<Task> = vec![];
        let mut full = d.path.clone();
        let mut count = BATCH;
        for (ino, mut t, n) in entries() {
            let base = &n[..n.len() - 1];
            if base == b"." || base == b".." { continue; }
            let link = t == 10;
            if t == 0 || link && self.follow {
                let mut s = unsafe { core::mem::zeroed::<sys::Stat>() };
                if unsafe { rt::call(262, fd as usize, n.as_ptr() as usize, &mut s as *mut _ as usize, if self.follow { 0 } else { 0x100 }, 0, 0) } < 0 { t = 8; } else { t = (s.mode >> 12) as u8; } // newfstatat, AT_SYMLINK_NOFOLLOW
            }
            let sub = t == 4;
            // Devices only if asked for, links only if followed.
            if t == 10 || !sub && t != 8 && self.rules.devices != Some(true) { continue; }
            if if sub { self.rules.skips_dir(base, false) } else { self.rules.skips(base, false) } { continue; }
            if let Some(g) = &d.git { full.truncate(d.path.len()); full.extend_from_slice(base); if g.skips(&full, sub) { continue; } }
            if o.stdout.map_or(false, |s| s.1 == ino) && !sub && !o.stop && o.max > 1 {
                full.truncate(d.path.len());
                full.extend_from_slice(base);
                if sys::do_stat(&full, true).map_or(false, |s| o.stdout == Some((s.dev, s.ino))) { self.fail(w, &full, b"input file is also the output"); continue; }
            }
            if sub { tasks.push(Task::Folder(d.clone(), n.to_vec())); count = BATCH; continue; }
            if count == BATCH { tasks.push(Task::Files(d.clone(), vec![])); count = 0; }
            if let Some(Task::Files(_, names)) = tasks.last_mut() { names.extend_from_slice(n); }
            count += 1;
        }
        self.crew.queue(tasks, own);
    }
}
impl Job for Walk {
    type Task = Task;
    type Piece = Piece;
    type Worker = Searcher;
    fn crew(&self) -> &Crew<Self> { &self.crew }
    fn hire(&self) -> Searcher { unsafe { (*self.seed.get()).as_ref().unwrap().clone() } }
    fn run(&'static self, w: &mut Searcher, t: Task, s: *mut Slot) -> Piece {
        let mut part = None;
        match t {
            Task::All(v) => self.crew.queue(v, s),
            Task::Folder(dir, name) => self.folder(w, &dir, &name, s),
            Task::Files(dir, names) => {
                let mut path = dir.path.clone();
                let base = path.len();
                for n in names.split_inclusive(|&c| c == 0) {
                    path.truncate(base);
                    path.extend_from_slice(&n[..n.len() - 1]);
                    self.file(w, dir.fd, n, &path, dir.fd == CWD, s);
                }
            }
            Task::Part(big, at) => {
                let end = (at + PART).min(big.size);
                // The last part goes on for as long as the file does.
                let src = Source { fd: big.fd, stdin: false, regular: true, split: false, part: Some((at, if end == big.size { usize::MAX } else { end })) };
                let found = if self.o.stop && big.hit.load(Relaxed) { Found::default() } else { w.file(&self.o, &big.path, &src, &mut |_, _| ()) };
                if self.o.stop && found.lines > 0 { if self.o.quiet { cli::exit(0) } big.hit.store(true, Relaxed); }
                part = Some(Part { last: end == big.size, big, found, marks: core::mem::take(&mut w.marks) });
            }
        }
        let out = if w.out.is_empty() { vec![] } else { core::mem::replace(&mut w.out, self.spare.with(|v| v.pop()).unwrap_or_default()) };
        Piece { out, group: w.group.take(), notes: core::mem::take(&mut w.notes), part }
    }
    fn emit(&self, mut s: Piece) {
        if let Some(p) = s.part.take() { self.join(p, &mut s); }
        unsafe { (*self.out.get()).put(&mut s.out, &mut s.group, &mut s.notes) };
        if s.out.capacity() > 0 { self.spare.with(|v| v.push(s.out)); }
    }
}
