// Goes through the files. Folders are searched by several threads, but everything comes out in the order of a plain walk.
use crate::{ignore::{Level, Rules}, show::Stats, search::{put_name, put_number, put_sep, Bin, Found, List, Opts, Searcher, Source}};
use alloc::sync::Arc;
use bare::{cli, crew::{self, Crew, Job}, prelude::*, proc, rt, sys, thread::Lock};
use core::sync::atomic::{AtomicBool, Ordering::*};

const CWD: i32 = -100;
const BATCH: usize = 8;
/// Files on disk like large writes.
const FULL: usize = 256 << 10;
/// An open folder. Its path ends in a slash, or is empty.
pub struct Dir { fd: i32, path: Vec<u8>, /** The same from the root on, if there are ignore files to follow. */ abs: Vec<u8>, level: Option<Arc<Level>>, depth: usize, up: Option<Arc<Dir>>, /** Device and inode, if they matter. */ id: (u64, u64) }
impl Dir { fn here() -> Dir { Dir { fd: CWD, path: vec![], abs: vec![], level: None, depth: 0, up: None, id: (0, 0) } } }
impl Drop for Dir { fn drop(&mut self) { if self.fd >= 0 { unsafe { sys::close(self.fd) }; } } }
/// The output of one task.
#[derive(Default)]
pub struct Piece { out: Vec<u8>, group: Option<usize>, notes: Vec<(usize, Vec<u8>)>, part: Option<Part> }
use crew::Slot;
/// Files or a folder in a folder, their names each ending in a 0 byte; a range of a big file; or several tasks.
pub enum Task { Files(Arc<Dir>, Vec<u8>), Folder(Arc<Dir>, Vec<u8>), Part(Arc<Big>, usize), All(Vec<Task>) }
/// A file that several threads search in parts. `sum` is for whoever writes the output.
pub struct Big { fd: i32, path: Vec<u8>, size: usize, bin: Bin, lazy: bool, /** One match was enough. */ hit: AtomicBool, sum: Lock<Found> }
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
/// As Rust words them.
fn os_error(e: i32) -> Vec<u8> { [&sys::strerr(e)[..], format!(" (os error {})", e).as_bytes()].concat() }
fn message(name: &[u8], why: &[u8]) -> Vec<u8> { [cli::name(), b": ", name, b": ", why, b"\n"].concat() }
fn write(b: &[u8]) { if let Err(e) = sys::write_all(1, b) { cli::say(&[b"write error: ", &sys::strerr(e)]); cli::exit(2) } }

pub struct Walk {
    o: Opts, rules: Rules, recurse: bool, follow: bool, skip_dirs: bool, /** Paths don't start with "./". */ dot: bool,
    out: Lock<Out>, found: AtomicBool, pub failed: AtomicBool, /** Some file was looked at. */ pub any: AtomicBool, crew: Crew<Walk>, seed: Lock<Option<Searcher>>,
    pub stats: Lock<Stats>, /** Files whose times decide the order. */ pub late: Option<Lock<Vec<Vec<u8>>>>, /** The files given are what a walk found. */ walked: AtomicBool,
    /** Written buffers, for whoever needs one next: memory that has been used before is quicker. */ spare: Lock<Vec<Vec<u8>>>,
}
impl Walk {
    pub fn new(o: Opts, rules: Rules, recurse: bool, follow: bool, skip_dirs: bool, dot: bool, cpus: usize) -> Walk {
        let sep = if o.rg.as_ref().map_or(false, |g| g.heading) { 1 } else { o.sep.as_ref().map_or(0, |s| if let Some(c) = &o.color { c.sep_len(s) } else { s.len() } + 1) };
        Walk { o, rules, recurse, follow, skip_dirs, dot, out: Lock::new(Out { buf: vec![], grouped: false, sep }), found: AtomicBool::new(false), failed: AtomicBool::new(false), any: AtomicBool::new(false), crew: Crew::new(cpus), seed: Lock::new(None), stats: Lock::new(Stats::default()), late: None, walked: AtomicBool::new(false), spare: Lock::new(vec![]) }
    }
    pub fn sorted_files(&self) -> Vec<Vec<u8>> {
        self.walked.store(true, Release);
        self.late.as_ref().unwrap().with(core::mem::take)
    }
    pub fn run(&'static self, mut w: Searcher, given: &[&'static [u8]]) -> i32 {
        // A long list of files is searched like a folder.
        let given = if given.len() > BATCH && !(self.recurse && !self.walked.load(Acquire)) && !self.crew.alone() && !given.contains(&&b"-"[..]) {
            let here = Arc::new(Dir::here());
            self.spread(&mut w, Task::All(given.chunks(BATCH).map(|c| Task::Files(here.clone(), c.iter().flat_map(|f| [f, &b"\0"[..]].concat()).collect())).collect()));
            &[]
        } else { given };
        for &f in given {
            if self.recurse && !self.walked.load(Acquire) && f != b"-" && sys::is_dir(f) {
                if self.dot || !self.rules.skips_dir(f, true) { self.tree(&mut w, f); }
            } else {
                let f0 = sys::cstr(f);
                let mut split = vec![];
                self.file(&mut w, CWD, &f0, if f == b"-" { self.o.label } else { f }, true, None, &mut split);
                self.put(&mut w);
                if !split.is_empty() { self.spread(&mut w, Task::All(split)); }
            }
        }
        self.out.with(Out::flush);
        if self.failed.load(Relaxed) && !(self.o.quiet && self.found.load(Relaxed)) { 2 } else { !self.found.load(Relaxed) as i32 }
    }
    fn spread(&'static self, w: &mut Searcher, first: Task) {
        self.seed.with(|s| { s.get_or_insert_with(|| w.clone()); });
        self.crew.work(self, w, first);
    }
    /// Passes on what the only thread has written.
    fn put(&self, w: &mut Searcher) { self.out.with(|out| out.put(&mut w.out, &mut w.group, &mut w.notes)) }
    fn fail(&self, w: &mut Searcher, name: &[u8], why: &[u8]) {
        self.failed.store(true, Relaxed);
        if !self.o.silent { self.note(w, name, why); }
    }
    fn why(&self, e: i32) -> Vec<u8> { if self.o.rg.is_some() { os_error(e) } else { sys::strerr(e) } }
    fn note(&self, w: &mut Searcher, name: &[u8], why: &[u8]) { w.notes.push((w.out.len(), message(name, why))); }
    /// What a file is searched for: its text, or what some program makes of it.
    fn source(&self, w: &mut Searcher, dir: i32, name: &[u8], path: &[u8]) -> Result<Option<(i32, i32)>, ()> {
        let Some(g) = &self.o.rg else { return Ok(None) };
        let p0 = sys::cstr(path);
        let base = cli::base(path);
        let ends = |e: &[&[u8]]| e.iter().any(|e| base.len() > e.len() && base.ends_with(e));
        let (args, read): (Vec<Vec<u8>>, bool) = if let Some(c) = g.pre.as_ref().filter(|_| g.pre_globs.is_empty() || g.pre_globs.says(path.strip_prefix(b"./").unwrap_or(path), false) == Some(true)) { (vec![sys::cstr(c), p0], false) }
        else if let (true, Some(c)) = (g.zip, if ends(&[b".gz", b".tgz"]) { Some("gzip -d -c") } else if ends(&[b".bz2", b".tbz2"]) { Some("bzip2 -d -c") } else if ends(&[b".xz", b".txz"]) { Some("xz -d -c") } else if ends(&[b".lz4"]) { Some("lz4 -d -c") } else if ends(&[b".lzma"]) { Some("xz --format=lzma -d -c") } else if ends(&[b".br"]) { Some("brotli -d -c") } else if ends(&[b".zst", b".zstd"]) { Some("zstd -q -d -c") } else if ends(&[b".Z"]) { Some("uncompress -c") } else { None }) { (c.split(' ').map(|a| sys::cstr(a.as_bytes())).collect(), true) }
        else if let crate::show::Encoding::Other(e) = g.encoding { (["iconv", "-c", "-f", e, "-t", "UTF-8"].iter().map(|a| sys::cstr(a.as_bytes())).collect(), true) }
        else { return Ok(None) };
        let input = if name == b"-\0" { sys::dup_high(0) } else if read { let fd = unsafe { rt::call(257, dir as usize, name.as_ptr() as usize, sys::O_CLOEXEC as usize, 0, 0, 0) as i32 }; if fd < 0 { self.fail(w, path, &self.why(-fd)); return Err(()); } fd } else { -1 };
        let argv: Vec<*const u8> = args.iter().map(|a| a.as_ptr()).chain([core::ptr::null()]).collect();
        let mut p = [0i32; 2];
        sys::pipe2(&mut p, sys::O_CLOEXEC);
        let r = proc::start(&argv, rt::envp(), -1, [input, p[1]]);
        unsafe { sys::close(p[1]); if input >= 0 { sys::close(input); } }
        match r {
            Ok(pid) => Ok(Some((p[0], pid))),
            Err(e) => {
                unsafe { sys::close(p[0]) };
                // Without the program a compressed file is searched as it is.
                if g.zip { return Ok(None); }
                self.fail(w, path, &if read { [b"could not run iconv: ", &sys::strerr(e)[..]].concat() } else { [b"preprocessor command could not start: '\"", &args[0][..args[0].len() - 1], b"\" \"", path, b"\"': ", &os_error(e)].concat() });
                Err(())
            }
        }
    }
    /// Searches one file, whose name in the folder dir ends in a 0 byte. `given`: on the command line. `slot`: null when there are no other threads. `split`: gets the parts of a big file, which are to come next.
    fn file(&'static self, w: &mut Searcher, dir: i32, name: &[u8], path: &[u8], given: bool, slot: Option<&Slot>, split: &mut Vec<Task>) {
        let o = &self.o;
        let stdin = given && name == b"-\0";
        let sorted = self.walked.load(Acquire);
        let given = given && !sorted;
        if let Some(g) = o.rg.as_ref().filter(|_| !stdin) {
            if !sorted { if let Some(l) = &self.late { return l.with(|l| l.push(path.to_vec())); } }
            if g.max_size < usize::MAX { if let Ok(s) = sys::stat_at(dir, name, true) { if s.size as usize > g.max_size && s.mode & sys::S_IFMT == sys::S_IFREG { return; } } }
            if g.files && (!given || sys::stat_at(dir, name, true).is_ok()) { self.found.store(true, Relaxed); if o.quiet { cli::exit(0) } g.linked(&mut w.out, path); w.out.push(if o.null { 0 } else { b'\n' }); return; }
        }
        let program = if stdin && !matches!(o.rg.as_ref().map(|g| &g.encoding), Some(crate::show::Encoding::Other(_))) { None } else { match self.source(w, dir, name, path) { Ok(p) => p, Err(_) => return } };
        let fd = if let Some(p) = program { p.0 } else if stdin { 0 } else { unsafe { rt::call(257, dir as usize, name.as_ptr() as usize, (0o400 | sys::O_CLOEXEC | if self.rules.devices == Some(false) { 0o4000 } else { 0 }) as usize, 0, 0, 0) as i32 } }; // openat, O_NOCTTY, O_NONBLOCK
        if fd < 0 { return self.fail(w, path, &self.why(-fd)); }
        let close = || if !stdin { unsafe { sys::close(fd) }; };
        let mut src = Source { fd, stdin, regular: false, split: false, part: None, bin: o.bin, lazy: false };
        src.regular = !given && self.rules.devices != Some(true) && program.is_none();
        if let Some(g) = &o.rg { if o.bin == Bin::Report && !given && !g.binary { src.bin = Bin::Skip; } }
        if given && program.is_none() {
            if let Some(s) = sys::do_fstat(fd) {
                let t = s.mode & sys::S_IFMT;
                src.regular = t == sys::S_IFREG;
                src.lazy = src.regular && !stdin && o.rg.is_some();
                if t == sys::S_IFDIR && self.skip_dirs || t != sys::S_IFDIR && !stdin && self.rules.skips(path, true) || self.rules.devices == Some(false) && !matches!(t, sys::S_IFREG | sys::S_IFDIR) { return close(); }
                let own = stdin && sys::fcntl(0, 3, 0) & 3 != 0;
                if o.stdout == Some((s.dev, s.ino)) && t == sys::S_IFREG && !o.stop && o.max > 1 && !own { close(); if o.rg.is_none() { self.fail(w, path, b"input file is also the output"); } return; }
            }
        }
        src.split = src.regular && !stdin && !self.crew.alone() && o.max == usize::MAX && o.before.is_none() && o.after.is_none() && o.color.is_none() && !o.tab && o.rg.as_ref().map_or(true, |g| !(g.multi || g.json || g.heading || g.pass || g.halt || g.each || g.stats || g.paint.is_some() || g.link.is_some()));
        let start = if o.rg.as_ref().map_or(false, |g| g.stats || g.json) { Some(sys::now(1)) } else { None };
        let mut f = w.file(o, path, &src, &mut |w, now| {
            if let Some(slot) = slot {
                if w.out.len() <= 128 << 10 { return; }
                let n = w.out.len();
                self.crew.early(self, slot, n > 16 << 20, || self.put(w));
                if w.out.len() == n { return; }
                w.printed += n.saturating_sub(w.from);
            } else {
                w.printed += w.out.len().saturating_sub(w.from);
                self.put(w);
                if now { self.out.with(Out::flush); }
            }
            w.from = 0;
        });
        f.skip = src.bin == Bin::Skip;
        if f.big > 0 {
            let big = Arc::new(Big { fd, path: path.to_vec(), size: f.big, bin: src.bin, lazy: src.lazy, hit: AtomicBool::new(false), sum: Lock::new(Found::default()) });
            let parts = (0..big.size).step_by(PART).map(|at| Task::Part(big.clone(), at)).collect();
            return *split = parts;
        }
        close();
        if let Some(p) = program { let st = proc::wait(p.1).1; if st != 0 && w.left > 0 && !o.quiet && o.rg.as_ref().map_or(false, |g| g.pre.is_some()) { self.fail(w, path, b"preprocessor command failed"); } }
        if let Some(t) = start {
            let n = sys::now(1);
            let s = Stats { nanos: ((n.sec - t.sec) * 1_000_000_000 + n.nsec - t.nsec) as u64, searches: 1, with: (f.lines > 0) as usize, read: f.read, printed: w.printed + if w.began { w.out.len().saturating_sub(w.from) } else { 0 }, lines: f.lines + w.more, matches: f.hits };
            if w.began && o.rg.as_ref().unwrap().json { w.end(path, &f, &s); }
            self.stats.with(|a| { a.nanos += s.nanos; a.searches += 1; a.with += s.with; a.read += s.read; a.printed += s.printed; a.lines += s.lines; a.matches += s.matches; });
        }
        let new = !w.began;
        self.finish(&f, path, &mut w.out, &mut w.notes, &mut w.group, new);
    }
    /// What there is to say about a file once it's been searched.
    fn finish(&self, f: &Found, path: &[u8], out: &mut Vec<u8>, notes: &mut Vec<(usize, Vec<u8>)>, group: &mut Option<usize>, new: bool) {
        let o = &self.o;
        if let Some(g) = &o.rg { return self.close(g, f, path, out, notes, group, new); }
        let mut note = |out: &Vec<u8>, why: &[u8]| notes.push((out.len(), message(path, why)));
        if f.error != 0 { self.failed.store(true, Relaxed); if !o.silent { note(out, &sys::strerr(f.error)); } }
        let lines = if f.nul.is_some() && o.bin == Bin::Skip { 0 } else { f.lines };
        if lines > 0 {
            self.found.store(true, Relaxed);
            if o.quiet { sys::_exit(0) }
        }
        if o.list != List::No {
            if (lines > 0) == (o.list == List::With) { put_name(out, o, path); out.push(if o.null { 0 } else { b'\n' }); }
        } else if o.count && !o.quiet {
            if o.names == Some(true) { put_name(out, o, path); put_sep(out, o); }
            put_number(out, lines);
            out.push(b'\n');
        }
        let report = if o.list == List::No { !o.stop && !o.count } else { o.max < usize::MAX };
        if report && o.bin == Bin::Report && (f.broken || f.nul.is_some_and(|n| lines > n)) { note(out, b"binary file matches"); }
    }

    fn close(&self, g: &crate::show::Rg, f: &Found, path: &[u8], out: &mut Vec<u8>, notes: &mut Vec<(usize, Vec<u8>)>, group: &mut Option<usize>, new: bool) {
        let o = &self.o;
        self.any.store(true, Relaxed);
        if f.error != 0 { self.failed.store(true, Relaxed); if !o.silent { notes.push((out.len(), message(path, &os_error(f.error)))); } }
        // A walk leaves out files with 0 bytes, unless it found something before.
        let skipped = f.zero.is_some() && f.skip;
        if skipped && (o.count || o.list != List::No) { return; }
        if (f.lines > 0) == (o.list != List::Without) { self.found.store(true, Relaxed); if o.quiet && !g.stats { cli::exit(0) } }
        let end = if o.null { 0 } else { b'\n' };
        if o.quiet {} else if o.list != List::No {
            if (f.lines > 0) == (o.list == List::With) { g.linked(out, path); out.push(end); }
        } else if o.count {
            if f.lines > 0 || g.zero { if o.names == Some(true) { g.linked(out, path); if o.null { out.push(0); } else { out.push(b':'); } } put_number(out, if g.matches { f.hits } else { f.lines }); out.push(o.eol); }
        } else if let (Some(z), true, false) = (f.zero, f.lines > if skipped { 0 } else { f.nul.unwrap_or(0) }, g.json) {
            // It's set apart like lines from a file.
            if new && (g.heading || o.before.is_some() || o.after.is_some()) { if group.is_none() { *group = Some(out.len()); } if let (Some(s), false) = (&o.sep, g.heading) { out.extend_from_slice(s); } if g.heading || o.sep.is_some() { out.push(b'\n'); } }
            if o.names == Some(true) { g.path(out, path); out.extend_from_slice(b": "); }
            out.extend_from_slice(if skipped { b"WARNING: stopped searching binary file after match" } else { b"binary file matches" });
            out.extend(format!(" (found \"\\0\" byte around offset {})\n", z).bytes());
        }
    }

    // ---- folders ----
    fn tree(&'static self, w: &mut Searcher, root: &[u8]) {
        // Folders stay open while files in them wait.
        let mut l = [0u64; 2];
        if sys::getrlimit(7, &mut l) == 0 && l[0] < l[1] { l[0] = l[1]; sys::setrlimit(7, &l); }
        let mut top = Dir::here();
        top.fd = -1;
        if self.dot { top.path = b"./".to_vec(); }
        self.spread(w, Task::Folder(Arc::new(top), sys::cstr(root)));
    }
    /// Turns a part's output into the file's: numbers the lines, and after the last part sums up.
    fn join(&self, p: Part, s: &mut Piece) {
        p.big.sum.with(|sum| {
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
            sum.hits += p.found.hits;
            sum.zero = sum.zero.or(p.found.zero);
            sum.skip = p.big.bin == Bin::Skip;
            if sum.error == 0 { sum.error = p.found.error; }
            if p.last { self.finish(sum, &p.big.path, &mut s.out, &mut s.notes, &mut s.group, false); }
        });
    }
    /// Lists a folder and queues what's in it.
    fn folder(&'static self, w: &mut Searcher, up: &Arc<Dir>, name: &[u8], own: &mut Slot) {
        let o = &self.o;
        let top = up.fd < 0;
        let fd = unsafe { rt::call(257, if top { CWD } else { up.fd } as usize, name.as_ptr() as usize, (0o200000 | sys::O_CLOEXEC | if top || self.follow { 0 } else { 0o400000 }) as usize, 0, 0, 0) as i32 }; // openat, O_DIRECTORY, O_NOFOLLOW
        let mut path = if top && self.dot { vec![] } else { [if top { b"" } else { &up.path[..] }, &name[..name.len() - 1]].concat() };
        if fd < 0 { return self.fail(w, &path, &self.why(-fd)); }
        let far = o.rg.as_ref().map_or(usize::MAX, |g| g.depth);
        let one = o.rg.as_ref().map_or(false, |g| g.one_fs);
        if top && far == 0 { unsafe { sys::close(fd) }; return; }
        let id = if self.follow || one { sys::do_fstat(fd).map_or((0, 0), |s| (s.dev, s.ino)) } else { (0, 0) };
        let mut d = Dir { fd, path: vec![], abs: vec![], level: up.level.clone(), depth: up.depth + 1, up: if self.follow { Some(up.clone()) } else { None }, id };
        if one && !top && id.0 != up.id.0 { return; }
        if self.follow {
            let mut a = Some(up);
            while let Some(x) = a { if x.id == id { return if o.rg.is_some() { self.failed.store(true, Relaxed); if !o.silent { w.notes.push((w.out.len(), cli::message(&[b"File system loop found: ", &path, b" points to an ancestor ", x.path.strip_suffix(b"/").unwrap_or(&x.path)]))); } } else { self.note(w, &path, b"warning: recursive directory loop") }; } a = x.up.as_ref(); }
        }
        if !path.is_empty() && path.last() != Some(&b'/') { path.push(b'/'); }

        let list = sys::list(fd).unwrap_or_else(|(l, e)| { self.fail(w, &path[..path.len().saturating_sub(1)], &self.why(e)); l });
        let entries = || sys::entries(&list);
        let filter = self.rules.filter.as_ref();
        if let Some(f) = filter {
            d.abs = if top { sys::realpath(name).unwrap_or_else(|_| path.clone()) } else { [&up.abs[..], &name[..name.len() - 1]].concat() };
            if d.abs.last() != Some(&b'/') { d.abs.push(b'/'); }
            if top { d.level = f.above(&d.abs); }
            let dots: Vec<&[u8]> = entries().map(|e| e.2).filter(|n| n[0] == b'.').collect();
            d.level = f.level(d.level.take(), &d.abs, &|n| dots.contains(&n));
        }
        d.path = path;
        let d = Arc::new(d);
        let mut tasks: Vec<Task> = vec![];
        let (mut full, mut abs) = (d.path.clone(), d.abs.clone());
        // Listing a path costs much less than opening and searching its contents.
        let batch = if o.rg.as_ref().is_some_and(|g| g.files) { 256 } else { 2 * BATCH };
        let mut count = batch;
        // ripgrep sorts only if asked to, and otherwise has no order.
        let mut sorted: Vec<(u64, u8, &[u8])>;
        let (mut plain, mut raw);
        let all: &mut dyn Iterator<Item = (u64, u8, &[u8])> = if let Some(g) = &o.rg { sorted = entries().collect(); sorted.sort_unstable_by(|a, b| a.2.cmp(b.2)); if g.order < 0 { sorted.reverse(); } plain = sorted.into_iter(); &mut plain } else { raw = entries(); &mut raw };
        for (ino, mut t, n) in all {
            let base = &n[..n.len() - 1];
            if base == b"." || base == b".." { continue; }
            let link = t == 10;
            if t == 0 || link && self.follow {
                t = match sys::stat_at(fd, n, self.follow) {
                    Ok(s) => (s.mode >> 12) as u8,
                    Err(e) if o.rg.is_some() => { self.fail(w, &[&d.path[..], base].concat(), &os_error(e)); continue; }
                    Err(_) => 8,
                };
            }
            let sub = t == 4;
            // Devices only if asked for, links only if followed.
            if t == 10 || !sub && t != 8 && self.rules.devices != Some(true) { continue; }
            if if sub { self.rules.skips_dir(base, false) } else { self.rules.skips(base, false) } { continue; }
            if let Some(f) = filter { abs.truncate(d.abs.len()); abs.extend_from_slice(base); if f.skips(&d.level, &abs, base, sub) { continue; } }
            if sub && d.depth >= far { continue; }
            if o.stdout.map_or(false, |s| s.1 == ino) && !sub && !o.stop && o.max > 1 {
                full.truncate(d.path.len());
                full.extend_from_slice(base);
                if sys::do_stat(&full, true).map_or(false, |s| o.stdout == Some((s.dev, s.ino))) { if o.rg.is_none() { self.fail(w, &full, b"input file is also the output"); } continue; }
            }
            if sub { tasks.push(Task::Folder(d.clone(), n.to_vec())); count = batch; continue; }
            if count == batch { tasks.push(Task::Files(d.clone(), vec![])); count = 0; }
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
    fn hire(&self) -> Searcher { self.seed.with(|s| s.as_ref().unwrap().clone()) }
    fn run(&'static self, w: &mut Searcher, t: Task, s: &mut Slot) -> Piece {
        let mut part = None;
        match t {
            Task::All(v) => self.crew.queue(v, s),
            Task::Folder(dir, name) => self.folder(w, &dir, &name, s),
            Task::Files(dir, names) => {
                let mut path = dir.path.clone();
                let base = path.len();
                let (mut split, mut at) = (vec![], 0);
                for n in names.split_inclusive(|&c| c == 0) {
                    at += n.len();
                    path.truncate(base);
                    path.extend_from_slice(&n[..n.len() - 1]);
                    self.file(w, dir.fd, n, &path, dir.fd == CWD, Some(s), &mut split);
                    // The other files come after its parts.
                    if !split.is_empty() { if at < names.len() { split.push(Task::Files(dir.clone(), names[at..].to_vec())); } self.crew.queue(split, s); break; }
                }
            }
            Task::Part(big, at) => {
                let end = (at + PART).min(big.size);
                // The last part goes on for as long as the file does.
                let src = Source { fd: big.fd, stdin: false, regular: true, split: false, bin: big.bin, lazy: big.lazy, part: Some((at, if end == big.size { usize::MAX } else { end })) };
                let found = if self.o.stop && big.hit.load(Relaxed) { Found::default() } else { w.file(&self.o, &big.path, &src, &mut |_, _| ()) };
                if self.o.stop && found.lines > 0 { if self.o.quiet { cli::exit(0) } big.hit.store(true, Relaxed); }
                part = Some(Part { last: end == big.size, big, found, marks: core::mem::take(&mut w.marks) });
            }
        }
        let out = if w.out.is_empty() { vec![] } else { core::mem::replace(&mut w.out, self.spare.with(|v| v.pop()).unwrap_or_default()) };
        Piece { out, group: w.group.take(), notes: core::mem::take(&mut w.notes), part }
    }
    fn size(p: &Piece) -> usize { p.out.len() }
    fn emit(&self, mut s: Piece) {
        if let Some(p) = s.part.take() { self.join(p, &mut s); }
        self.out.with(|out| out.put(&mut s.out, &mut s.group, &mut s.notes));
        // Not the big ones: they'd keep their memory for small results.
        if s.out.capacity() > 0 && s.out.capacity() <= 256 << 10 { self.spare.with(|v| if v.len() < 32 { v.push(s.out) }); }
    }
}
