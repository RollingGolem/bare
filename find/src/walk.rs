// Goes through the folders, on several threads if the expression only looks at files. Everything comes out in the order of a plain walk.
use crate::{named, print::Room, E};
use alloc::sync::Arc;
use bare::{cli, crew::{self, Crew, Job}, ids::Names, prelude::*, proc::{self, Batch}, regex::Regex, rt, sys};
use core::{cell::{Cell, UnsafeCell}, sync::atomic::{AtomicBool, Ordering::*}};

pub const CWD: i32 = -100;
const FULL: usize = 64 << 10;
pub struct Opts {
    /** 0 never follows links, 1 those in the arguments, 2 all. */ pub follow: u8, pub depth: bool, pub min: usize, pub max: usize, /** Stay in the file system. */ pub xdev: bool, /** and leave out where others are mounted. */ pub mount: bool, pub autofs: bool,
    /** Files that vanish are no error. */ pub race: bool, pub tty: bool, /** One file at a time, because the expression changes things. */ pub serial: bool, pub plain: bool,
}
/// An open folder; or, at the top, the arguments.
pub struct Dir { pub fd: i32, /** Ends in a slash, or is empty. */ pub path: Vec<u8>, /** Links lead here. */ linked: bool, /** The argument it's from. */ pub root: &'static [u8], /** of its files */ pub depth: usize, dev: u64, ino: u64, up: Option<Arc<Dir>> }
impl Dir { pub fn top() -> Dir { Dir { fd: CWD, path: vec![], linked: false, root: b"", depth: 0, dev: 0, ino: 0, up: None } } }
impl Drop for Dir { fn drop(&mut self) { if self.fd >= 0 { unsafe { sys::close(self.fd) }; } } }
pub struct File<'a> { pub dir: &'a Arc<Dir>, /** Ends in a 0 byte. */ pub name0: &'a [u8], pub follow: bool, kind: Cell<u8>, d_ino: u64, st: Cell<Option<sys::Stat>>, bad: Cell<bool> }
impl File<'_> {
    pub fn name(&self) -> &[u8] { &self.name0[..self.name0.len() - 1] }
    pub fn path(&self) -> Vec<u8> { [&self.dir.path[..], self.name()].concat() }
    pub fn root(&self) -> &[u8] { if self.dir.depth == 0 { self.name() } else { self.dir.root } }
    pub fn stat(&self, f: &Find, w: &mut Worker) -> Option<sys::Stat> {
        if let Some(s) = self.st.get() { return Some(s); }
        if self.bad.get() { return None; }
        match sys::stat_at(self.dir.fd, self.name0, self.follow).or_else(|e| if self.follow && matches!(e, 2 | 20) { sys::stat_at(self.dir.fd, self.name0, false).map_err(|_| e) } else { Err(e) }) {
            Ok(s) => { self.st.set(Some(s)); self.kind.set((s.mode >> 12) as u8); Some(s) }
            Err(e) => { self.bad.set(true); if e != 2 || !f.o.race || self.dir.depth == 0 { f.fail(w, &self.path(), e); } None }
        }
    }
    /// Its type's number: 4 is a folder, 10 a link.
    pub fn kind(&self, f: &Find, w: &mut Worker) -> u8 { let k = self.kind.get(); if k == 0 || k == 10 && self.follow && self.st.get().is_none() { self.stat(f, w); } self.kind.get() }
    pub fn ino(&self, f: &Find, w: &mut Worker) -> u64 { if self.d_ino != 0 && self.st.get().is_none() && !self.follow && self.kind.get() != 4 { self.d_ino } else { self.stat(f, w).map_or(0, |s| s.ino) } }
}
/// What has to happen at some point of the output.
pub enum Note { Say(Vec<u8>), Write(usize, Vec<u8>), /** One more for a command line. */ Add(usize, Vec<u8>), Quit }
#[derive(Default)]
pub struct Piece { out: Vec<u8>, notes: Vec<(usize, Note)> }
type Slot = crew::Slot<Piece>;
pub enum Task {
    /** A folder in another, whether links lead there, and what comes out before it. */ Open(Arc<Dir>, Vec<u8>, bool, Piece),
    /** Some of a folder's entries; whether the first one's files are done already. */ Scan(Arc<Dir>, Arc<Vec<u8>>, usize, usize, bool),
    Text(Piece),
}
pub struct Worker { pub out: Vec<u8>, pub notes: Vec<(usize, Note)>, pub regs: Vec<Regex>, pub ids: Names, pub prune: bool, pub quit: bool }
impl Worker {
    pub fn new(regs: Vec<Regex>) -> Worker { Worker { out: vec![], notes: vec![], regs, ids: Names::default(), prune: false, quit: false } }
    pub fn note(&mut self, n: Note) { self.notes.push((self.out.len(), n)); }
    fn take(&mut self) -> Piece { Piece { out: core::mem::take(&mut self.out), notes: core::mem::take(&mut self.notes) } }
}
/// Where output goes. Only one thread at a time has it.
pub struct Sink { buf: Vec<u8>, /** Files to write to; the first is standard output. */ pub files: Vec<(Vec<u8>, i32, Vec<u8>)>, /** Command lines, the folder to run each in, and whether it's -execdir's. */ pub batches: Vec<(Batch, Option<Arc<Dir>>, bool)>, pub room: Room }
pub struct Find { pub e: E, pub o: Opts, pub sink: UnsafeCell<Sink>, crew: Crew<Find>, regs: Vec<Regex>, pub failed: AtomicBool }
unsafe impl Sync for Find {}

impl Find {
    pub fn new(e: E, o: Opts, files: Vec<(Vec<u8>, i32, Vec<u8>)>, batches: Vec<(Batch, Option<Arc<Dir>>, bool)>, regs: Vec<Regex>, cpus: usize) -> Find {
        Find { crew: Crew::new(if o.serial { 1 } else { cpus }), e, o, sink: UnsafeCell::new(Sink { buf: vec![], files, batches, room: Room::default() }), regs, failed: AtomicBool::new(false) }
    }
    #[allow(clippy::mut_from_ref)]
    pub fn sink(&self) -> &mut Sink { unsafe { &mut *self.sink.get() } }
    pub fn run(&'static self, roots: &[&'static [u8]]) -> i32 {
        // Folders stay open while files in them wait. Programs that we start expect the usual limit.
        let mut l = [0u64; 2];
        unsafe { if !self.o.serial && sys::getrlimit(7, &mut l) == 0 && l[0] < l[1] { l[0] = l[1]; sys::setrlimit(7, &l); } }
        // The arguments, in the form of a folder's entries.
        let mut list = vec![];
        for r in roots {
            let from = list.len();
            list.extend_from_slice(&[0; 19]);
            list.extend_from_slice(r);
            list.push(0);
            let n = ((list.len() - from) as u16).to_le_bytes();
            list[from + 16..from + 18].copy_from_slice(&n);
        }
        let top = Arc::new(Dir::top());
        let n = list.len();
        self.crew.work(self, &mut Worker::new(self.regs.clone()), Task::Scan(top, Arc::new(list), 0, n, false));
        self.finish()
    }
    fn finish(&self) -> i32 {
        for i in 0..self.sink().batches.len() { self.start(i); }
        self.flush();
        self.failed.load(Relaxed) as i32
    }
    pub fn flush(&self) {
        let s = self.sink();
        cli::write(&s.buf);
        s.buf.clear();
        for f in &mut s.files[1..] { if let Err(e) = sys::write_all(f.1, &f.2) { cli::die(1, &[b"failed to write to ", &named(&f.0), b": ", &sys::strerr(e)]); } f.2.clear(); }
    }
    pub fn fail(&self, w: &mut Worker, path: &[u8], e: i32) { self.wrong(w, &[&named(path), b": ", &sys::strerr(e)]) }
    pub fn wrong(&self, w: &mut Worker, m: &[&[u8]]) { self.failed.store(true, Relaxed); w.note(Note::Say(cli::message(m))); }
    /// Passes output on.
    pub fn put(&self, p: &mut Piece) {
        let mut at = 0;
        for (i, n) in p.notes.drain(..) {
            self.sink().buf.extend_from_slice(&p.out[at..i]);
            at = i;
            match n {
                Note::Say(t) => { self.flush(); let _ = sys::write_all(2, &t); }
                Note::Write(f, t) => { let f = &mut self.sink().files[f]; f.2.extend(t); if f.2.len() > FULL || f.1 == 2 { self.flush(); } }
                Note::Add(b, path) => self.add(b, &[&path]),
                Note::Quit => { let st = self.finish(); cli::exit(st) }
            }
        }
        let s = self.sink();
        if s.buf.is_empty() && p.out.len() - at >= FULL { cli::write(&p.out[at..]); } else { s.buf.extend_from_slice(&p.out[at..]); }
        if s.buf.len() >= FULL { self.flush(); }
        p.out.clear();
    }
    /// Passes on what the only thread has so far, and writes it.
    pub fn now(&self, w: &mut Worker) { let mut p = w.take(); self.put(&mut p); self.flush(); w.out = p.out; }
    pub fn add(&self, b: usize, path: &[&[u8]]) {
        let n = path.iter().map(|p| p.len()).sum();
        if !self.sink().batches[b].0.fits(n) { self.start(b); }
        self.sink().batches[b].0.add(path);
    }
    pub fn start(&self, b: usize) {
        if self.sink().batches[b].0.count == 0 { return; }
        self.flush();
        let (c, dir, _) = &self.sink().batches[b];
        if !self.exec(&c.argv(), dir.as_ref().map_or(-1, |d| d.fd), -1) { self.failed.store(true, Relaxed); }
        self.sink().batches[b].0.clear();
    }
    /// Runs a program; whether it went well.
    pub fn exec(&self, argv: &[*const u8], dir: i32, input: i32) -> bool {
        match proc::start(argv, unsafe { rt::ENVP }, dir, [input, -1]) {
            Ok(pid) => { let st = proc::wait(pid).1; if st & 127 != 0 { cli::say(&[&named(&unsafe { sys::from_c(argv[0]) }), format!(" terminated by signal {}", st & 127).as_bytes()]); } st == 0 }
            Err(e) => { cli::say(&[&named(&unsafe { sys::from_c(argv[0]) }), b": ", &sys::strerr(e)]); false }
        }
    }
    fn scan(&'static self, w: &mut Worker, d: &Arc<Dir>, list: &Arc<Vec<u8>>, mut at: usize, end: usize, mut done: bool, own: *mut Slot) -> Piece {
        let o = &self.o;
        let mut tasks: Vec<Task> = vec![];
        let mut first = None;
        let top = d.depth == 0;
        while at < end && !w.quit {
            let (ino, kind, name0) = sys::entries(&list[at..]).next().unwrap();
            let from = at;
            at += u16::from_le_bytes([list[at + 16], list[at + 17]]) as usize;
            if !top && (name0 == b".\0" || name0 == b"..\0") { continue; }
            let f = File { dir: d, name0, follow: o.follow > !top as u8, kind: Cell::new(kind), d_ino: ino, st: Cell::new(None), bad: Cell::new(false) };
            let look = d.depth >= o.min;
            if o.serial { self.leave(&f, w); }
            if done { done = false; if look { self.test(&self.e, &f, w); } continue; }
            let folder = f.kind(self, w) == 4;
            if f.bad.get() { continue; }
            let mut enter = folder && d.depth < o.max;
            if folder && !top {
                if f.follow && (kind != 4 || d.linked) {
                    // Back to where we came from.
                    if let Some(s) = f.stat(self, w) {
                        let mut a = Some(d);
                        while let Some(x) = a { if x.depth > 0 && (x.dev, x.ino) == (s.dev, s.ino) { break; } a = x.up.as_ref(); }
                        if a.is_some() { self.wrong(w, &[b"File system loop detected; the following directory is part of the cycle: ", &named(&f.path())]); continue; }
                    }
                }
                if o.xdev { if let Some(s) = f.stat(self, w) { if s.dev != d.dev { if o.mount { continue; } enter = false; } } }
            }
            if enter && o.autofs && self.fs(&f) == b"autofs" { enter = false; }
            if !o.depth {
                w.prune = false;
                if look { self.test(&self.e, &f, w); }
                enter &= !w.prune && !f.bad.get();
                if w.quit { break; }
            }
            if !enter { if o.depth && look { self.test(&self.e, &f, w); } continue; }
            if o.serial {
                self.crew.queue(vec![Task::Open(d.clone(), name0.to_vec(), kind != 4 || d.linked, Piece::default()), Task::Scan(d.clone(), list.clone(), if o.depth { from } else { at }, end, o.depth)], own);
                return w.take();
            }
            let mut before = w.take();
            if first.is_none() { first = Some(before); before = Piece::default(); }
            tasks.push(Task::Open(d.clone(), name0.to_vec(), kind != 4 || d.linked, before));
            if o.depth && look { self.test(&self.e, &f, w); }
        }
        let rest = w.take();
        w.quit = false;
        let Some(first) = first else { return rest };
        if !rest.out.is_empty() || !rest.notes.is_empty() { tasks.push(Task::Text(rest)); }
        self.crew.queue(tasks, own);
        first
    }
    fn open(&'static self, w: &mut Worker, up: &Arc<Dir>, name0: &[u8], linked: bool, own: *mut Slot) {
        let top = up.depth == 0;
        let o = &self.o;
        let fd = unsafe { rt::call(257, up.fd as usize, name0.as_ptr() as usize, (0o204000 | sys::O_CLOEXEC | if o.follow > !top as u8 { 0 } else { 0o400000 }) as usize, 0, 0, 0) as i32 }; // openat, O_DIRECTORY, O_NONBLOCK, O_NOFOLLOW
        let mut path = [&up.path[..], &name0[..name0.len() - 1]].concat();
        if fd < 0 { if fd != -2 || !o.race { self.fail(w, &path, -fd); } return; }
        let s = if o.xdev || o.follow > 1 { sys::do_fstat(fd) } else { None };
        // An argument lasts as long as the program, though not this copy of it.
        let root: &'static [u8] = if top { Box::leak(path.clone().into_boxed_slice()) } else { up.root };
        if path.last() != Some(&b'/') { path.push(b'/'); }
        let d = Arc::new(Dir { fd, path, linked: linked && !top, root, depth: up.depth + 1, dev: s.map_or(0, |s| s.dev), ino: s.map_or(0, |s| s.ino), up: if o.follow > 1 { Some(up.clone()) } else { None } });
        let mut list = sys::list(fd).unwrap_or_else(|(l, e)| { self.fail(w, &d.path[..d.path.len() - 1], e); l });
        if list.len() > 200_000 { self.arrange(fd, &mut list); }
        let n = list.len();
        // A big folder is shared out.
        let part = if o.plain { 256 << 10 } else { 16 << 10 };
        if n > part * 2 && !self.crew.alone() {
            let list = Arc::new(list);
            let (mut tasks, mut at, mut from) = (vec![], 0, 0);
            while at < n { at += u16::from_le_bytes([list[at + 16], list[at + 17]]) as usize; if at - from > part || at == n { tasks.push(Task::Scan(d.clone(), list.clone(), from, at, false)); from = at; } }
            return self.crew.queue(tasks, own);
        }
        let before = w.take();
        let mut p = self.scan(w, &d, &Arc::new(list), 0, n, false, own);
        if before.out.is_empty() && before.notes.is_empty() { (w.out, w.notes) = (p.out, p.notes); return; }
        w.notes = before.notes;
        w.out = before.out;
        let k = w.out.len();
        w.out.append(&mut p.out);
        w.notes.extend(p.notes.into_iter().map(|(i, n)| (i + k, n)));
    }
    /// More than 10,000 files are taken by inode where that saves a disk work, as GNU's find does.
    fn arrange(&self, fd: i32, list: &mut Vec<u8>) {
        let mut b = [0u64; 15];
        unsafe { rt::call(138, fd as usize, b.as_mut_ptr() as usize, 0, 0, 0, 0) }; // fstatfs
        if matches!(b[0], 0x01021994 | 0x6969) { return; } // tmpfs, nfs
        let mut v: Vec<(u64, usize, usize)> = vec![];
        let mut at = 0;
        while at < list.len() { let n = u16::from_le_bytes([list[at + 16], list[at + 17]]) as usize; v.push((u64::from_le_bytes(list[at..at + 8].try_into().unwrap()), at, n)); at += n; }
        if v.len() <= 10_002 || v.is_sorted_by_key(|e| e.0) { return; }
        v.sort_by_key(|e| e.0);
        *list = v.iter().flat_map(|&(_, at, n)| &list[at..at + n]).copied().collect();
    }
}
impl Job for Find {
    type Task = Task;
    type Piece = Piece;
    type Worker = Worker;
    fn crew(&self) -> &Crew<Self> { &self.crew }
    fn hire(&self) -> Worker { Worker::new(self.regs.clone()) }
    fn run(&'static self, w: &mut Worker, t: Task, s: *mut Slot) -> Piece {
        match t {
            Task::Text(p) => p,
            Task::Scan(d, list, at, end, done) => self.scan(w, &d, &list, at, end, done, s),
            Task::Open(up, name0, linked, before) => { (w.out, w.notes) = (before.out, before.notes); self.open(w, &up, &name0, linked, s); w.take() }
        }
    }
    fn emit(&self, mut p: Piece) { self.put(&mut p); }
    fn size(p: &Piece) -> usize { p.out.len() }
}
