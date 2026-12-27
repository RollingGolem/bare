// Goes through the files. Folders are searched by several threads, but everything comes out in the order of a plain walk.
use crate::{ignore::{Git, Rules}, search::{put_name, put_sep, List, Opts, Searcher}};
use alloc::sync::Arc;
use bare::{prelude::*, rt, sys, thread::{self, Lock}};
use core::{cell::UnsafeCell, ffi::c_void, ptr::null_mut, sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering::*}};

const CWD: i32 = -100;
const BATCH: usize = 32;
/// Files on disk like large writes.
const FULL: usize = 256 << 10;
/// An open folder. Its path ends in a slash, or is empty.
struct Dir { fd: i32, path: Vec<u8>, git: Option<Arc<Git>>, up: Option<Arc<Dir>>, /** Device and inode, if links are followed. */ id: (u64, u64) }
impl Drop for Dir { fn drop(&mut self) { if self.fd >= 0 { unsafe { sys::close(self.fd) }; } } }
/// The output of one task. The slots form a list in output order; a task may insert others behind its own until it's done.
struct Slot { done: AtomicBool, next: AtomicPtr<Slot>, out: Vec<u8>, group: Option<usize>, notes: Vec<(usize, Vec<u8>)> }
fn slot(next: *mut Slot) -> *mut Slot { Box::into_raw(Box::new(Slot { done: AtomicBool::new(false), next: AtomicPtr::new(next), out: vec![], group: None, notes: vec![] })) }
/// Names, each ending in a 0 byte, in a folder: files, or one more folder.
struct Task { dir: Arc<Dir>, names: Vec<u8>, sub: bool, slot: *mut Slot }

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
fn write(b: &[u8]) { if let Err(e) = sys::write_all(1, b) { crate::say(&[b"write error: ", &sys::strerr(e)]); unsafe { sys::_exit(2) } } }

pub struct Walk {
    o: Opts, rules: Rules, recurse: bool, follow: bool, skip_dirs: bool, /** Paths don't start with "./". */ dot: bool, cpus: usize,
    out: UnsafeCell<Out>, found: AtomicBool, failed: AtomicBool,
    tasks: Lock<Vec<Task>>, open: AtomicUsize, /** Changes when there are new tasks or none are left. */ news: AtomicU32, asleep: AtomicU32, threads: AtomicUsize,
    head: AtomicPtr<Slot>, emit: AtomicU32, seed: UnsafeCell<Option<Searcher>>,
}
unsafe impl Sync for Walk {}
impl Walk {
    pub fn new(o: Opts, rules: Rules, recurse: bool, follow: bool, skip_dirs: bool, dot: bool, cpus: usize) -> Walk {
        let sep = o.sep.as_ref().map_or(0, |s| if let Some(c) = &o.color { c.sep_len(s) } else { s.len() } + 1);
        Walk { o, rules, recurse, follow, skip_dirs, dot, cpus, out: UnsafeCell::new(Out { buf: vec![], grouped: false, sep }), found: AtomicBool::new(false), failed: AtomicBool::new(false),
            tasks: Lock::new(vec![]), open: AtomicUsize::new(0), news: AtomicU32::new(0), asleep: AtomicU32::new(0), threads: AtomicUsize::new(1),
            head: AtomicPtr::new(null_mut()), emit: AtomicU32::new(0), seed: UnsafeCell::new(None) }
    }
    pub fn run(&'static self, mut w: Searcher, given: &[&'static [u8]]) -> i32 {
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
    /// Passes on what the only thread has written.
    fn put(&self, w: &mut Searcher) { unsafe { (*self.out.get()).put(&mut w.out, &mut w.group, &mut w.notes) } }
    fn fail(&self, w: &mut Searcher, name: &[u8], why: &[u8]) {
        self.failed.store(true, Relaxed);
        if !self.o.silent { self.note(w, name, why); }
    }
    fn note(&self, w: &mut Searcher, name: &[u8], why: &[u8]) { w.notes.push((w.out.len(), [crate::name(), b": ", name, b": ", why, b"\n"].concat())); }
    /// Searches one file, whose name in the folder dir ends in a 0 byte. `given`: on the command line. `slot`: null when there are no other threads.
    fn file(&self, w: &mut Searcher, dir: i32, name: &[u8], path: &[u8], given: bool, slot: *mut Slot) {
        let o = &self.o;
        let stdin = given && name == b"-\0";
        let fd = if stdin { 0 } else { unsafe { rt::call(257, dir as usize, name.as_ptr() as usize, (0o400 | sys::O_CLOEXEC | if self.rules.devices == Some(false) { 0o4000 } else { 0 }) as usize, 0, 0, 0) as i32 } }; // openat, O_NOCTTY, O_NONBLOCK
        if fd < 0 { return self.fail(w, path, &sys::strerr(-fd)); }
        let close = || if !stdin { unsafe { sys::close(fd) }; };
        let mut regular = !given && self.rules.devices != Some(true);
        if given {
            if let Some(s) = sys::do_fstat(fd) {
                let t = s.mode & sys::S_IFMT;
                regular = t == sys::S_IFREG;
                if t == sys::S_IFDIR && self.skip_dirs || t != sys::S_IFDIR && !stdin && self.rules.skips(path, true) || self.rules.devices == Some(false) && !matches!(t, sys::S_IFREG | sys::S_IFDIR) { return close(); }
                let own = stdin && unsafe { sys::fcntl(0, 3, 0) } & 3 != 0;
                if o.stdout == Some((s.dev, s.ino)) && t == sys::S_IFREG && !o.stop && o.max > 1 && !own { close(); return self.fail(w, path, b"input file is also the output"); }
            }
        }
        let f = w.file(o, path, fd, stdin, regular, &mut |w, now| if slot.is_null() { self.put(w); if now { unsafe { (*self.out.get()).flush() } } } else if w.out.len() > 1 << 20 { self.early(w, slot) });
        close();
        if f.error != 0 { self.fail(w, path, &sys::strerr(f.error)); }
        if f.lines > 0 {
            self.found.store(true, Relaxed);
            if o.quiet { unsafe { sys::_exit(0) } }
        }
        if o.list != List::No {
            if (f.lines > 0) == (o.list == List::With) { put_name(&mut w.out, o, path); w.out.push(if o.null { 0 } else { b'\n' }); }
        } else if o.count && !o.quiet {
            if o.names == Some(true) { put_name(&mut w.out, o, path); put_sep(&mut w.out, o); }
            w.out.extend_from_slice(f.lines.to_string().as_bytes());
            w.out.push(b'\n');
        }
        if f.binary { self.note(w, path, b"binary file matches"); }
    }

    // ---- folders ----
    fn tree(&'static self, w: &mut Searcher, root: &[u8]) {
        // Folders stay open while files in them wait.
        let mut l = [0u64; 2];
        unsafe { if sys::getrlimit(7, &mut l) == 0 && l[0] < l[1] { l[0] = l[1]; sys::setrlimit(7, &l); } }
        let s = slot(null_mut());
        self.head.store(s, Relaxed);
        self.open.store(1, Relaxed);
        if self.seed.get() as usize != 0 && unsafe { (*self.seed.get()).is_none() } { unsafe { *self.seed.get() = Some(w.clone()) }; }
        let top = Arc::new(Dir { fd: -1, path: if self.dot { b"./".to_vec() } else { vec![] }, git: None, up: None, id: (0, 0) });
        self.folder(w, &top, &sys::cstr(root), s);
        self.close(w, s);
        self.work(w, true);
    }
    /// Does tasks until none are left, or as a helper for ever.
    fn work(&'static self, w: &mut Searcher, main: bool) {
        loop {
            let news = self.news.load(Acquire);
            let (task, more) = self.tasks.with(|q| (q.pop(), q.len()));
            if let Some(t) = task {
                if more > 1 && self.asleep.load(Relaxed) == 0 { self.hire(); }
                if t.sub { self.folder(w, &t.dir, &t.names, t.slot); } else {
                    let mut path = t.dir.path.clone();
                    let base = path.len();
                    for n in t.names.split_inclusive(|&c| c == 0) {
                        path.truncate(base);
                        path.extend_from_slice(&n[..n.len() - 1]);
                        self.file(w, t.dir.fd, n, &path, false, t.slot);
                    }
                }
                let s = t.slot;
                drop(t.dir);
                self.close(w, s);
                continue;
            }
            if main && self.open.load(Acquire) == 0 { return; }
            // Others may be about to find more.
            for _ in 0..50 { for _ in 0..20 { core::hint::spin_loop(); } if self.news.load(Relaxed) != news { break; } }
            if self.news.load(Relaxed) != news { continue; }
            self.asleep.fetch_add(1, SeqCst);
            thread::wait(&self.news, news);
            self.asleep.fetch_sub(1, SeqCst);
        }
    }
    /// Starts another helper.
    #[cold]
    fn hire(&'static self) {
        extern "C" fn go(w: *mut c_void) { let w: &'static Walk = unsafe { &*(w as *const Walk) }; let mut s = unsafe { (*w.seed.get()).as_ref().unwrap().clone() }; w.work(&mut s, false) }
        if self.threads.fetch_add(1, Relaxed) >= self.cpus || !thread::spawn(go, self as *const Walk as *mut c_void) { self.threads.fetch_sub(1, Relaxed); }
    }
    /// A task is over: leaves its output, and writes everything that is next in line.
    fn close(&self, w: &mut Searcher, s: *mut Slot) {
        unsafe {
            if !w.out.is_empty() { (*s).out = w.out[..].into(); w.out.clear(); }
            (*s).group = w.group.take();
            (*s).notes = core::mem::take(&mut w.notes);
            (*s).done.store(true, Release);
        }
        self.drain(|_| ());
        if self.open.fetch_sub(1, AcqRel) == 1 { self.news.fetch_add(1, Release); thread::wake(&self.news, u32::MAX >> 1); }
    }
    /// Whoever comes first writes, also for those who come meanwhile.
    fn drain(&self, extra: impl FnOnce(&mut Out)) {
        let mut seen = self.emit.fetch_add(1, AcqRel) + 1;
        if seen != 1 { return; }
        let out = unsafe { &mut *self.out.get() };
        extra(out);
        loop {
            loop {
                let h = self.head.load(Relaxed);
                if h.is_null() || !unsafe { (*h).done.load(Acquire) } { break; }
                let mut s = unsafe { Box::from_raw(h) };
                self.head.store(s.next.load(Relaxed), Relaxed);
                out.put(&mut s.out, &mut s.group, &mut s.notes);
            }
            match self.emit.compare_exchange(seen, 0, AcqRel, Acquire) { Ok(_) => return, Err(n) => seen = n }
        }
    }
    /// Writes what a running task has so far, if it's next in line.
    fn early(&self, w: &mut Searcher, s: *mut Slot) { self.drain(|out| if self.head.load(Relaxed) == s { out.put(&mut w.out, &mut w.group, &mut w.notes) }) }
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

        let mut list: Vec<u8> = Vec::with_capacity(32 << 10);
        loop {
            if list.capacity() - list.len() < 8 << 10 { list.reserve(list.len()); }
            let n = unsafe { rt::call(217, fd as usize, list.as_mut_ptr() as usize + list.len(), list.capacity() - list.len(), 0, 0, 0) }; // getdents64
            if n < 0 { self.fail(w, &path[..path.len().saturating_sub(1)], &sys::strerr(-n as i32)); }
            if n <= 0 { break; }
            unsafe { list.set_len(list.len() + n as usize) };
        }
        let entries = || { let mut i = 0; core::iter::from_fn({ let list = &list; move || { if i >= list.len() { return None; } let e = &list[i..]; let len = u16::from_le_bytes([e[16], e[17]]) as usize; i += len; let n = &e[19..len]; Some((u64::from_le_bytes(e[..8].try_into().unwrap()), e[18], &n[..sys::find_byte(n, 0).unwrap() + 1])) } }) };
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
            if sub || count == BATCH || tasks.last().map_or(true, |t| t.sub) { tasks.push(Task { dir: d.clone(), names: vec![], sub, slot: null_mut() }); count = 0; }
            tasks.last_mut().unwrap().names.extend_from_slice(n);
            count += 1;
        }
        if tasks.is_empty() { return; }
        // The new slots go right behind this one, and the first task to the top of the stack.
        tasks.reverse();
        unsafe {
            let mut next = (*own).next.load(Relaxed);
            for t in &mut tasks { t.slot = slot(next); next = t.slot; }
            (*own).next.store(next, Relaxed);
        }
        let n = tasks.len();
        self.open.fetch_add(n, Relaxed);
        self.tasks.with(|q| q.append(&mut tasks));
        self.news.fetch_add(1, SeqCst);
        if self.asleep.load(SeqCst) > 0 { thread::wake(&self.news, n as u32); }
    }
}
