// du: how much space folders take. Every folder is a task; their sizes are added up in the order of the output, by one thread at a time.
use crate::{die, say, about, ls::{human, stamp, unit, word, Unit}, named, number, prefix, usage1};
use alloc::sync::Arc;
use bare::{cli::{self, Long, Options, Out}, crew::{self, Crew, Job}, pattern::Pat, prelude::*, rt, sys::{self, Stat}, thread::{self, Lock}};

const HELP: &str = "Usage: du [OPTION]... [FILE]...
  or:  du [OPTION]... --files0-from=F
Prints how much space each folder takes with all that is in it, by default for this folder.

  -s, --summarize       only a total for each FILE
  -d, --max-depth=N     only folders at most N levels down
  -a, --all             files too, not just folders
  -c, --total           a grand total
  -S, --separate-dirs   leave out what subfolders take
  -h, --human-readable  sizes like 1.1K, 234M          --si  powers of 1000
  -B, --block-size=SIZE count in SIZE: a number, K, M, G (1024) or KB, MB (1000)
  -k, -m                the same as -B1K and -B1M
  -b, --bytes           --apparent-size --block-size=1
  -A, --apparent-size   the sizes of files, not the space they take
      --inodes          count files instead
  -t, --threshold=SIZE  only what takes at least SIZE; with -SIZE, at most
      --time[=WORD]     the latest change, or atime, ctime, below each folder
      --time-style=S    full-iso, long-iso, iso or +FORMAT
      --exclude=PATTERN, -X, --exclude-from=FILE  leave out names that match
  -x, --one-file-system stay on one file system
  -l, --count-links     count a file for each of its hard links
  -L, --dereference     follow links; -D, -H only those given; -P none
  -0, --null            end lines with a 0 byte
      --files0-from=F   FILEs from F, each ended by a 0 byte; - is standard input
      --help, --version
";
const fn l(c: u8) -> u32 { c as u32 }
const LONG: &[Long] = &[Long("all", l(b'a'), 0), Long("apparent-size", l(b'A'), 0), Long("block-size", l(b'B'), 1), Long("bytes", l(b'b'), 0), Long("count-links", l(b'l'), 0), Long("dereference", l(b'L'), 0), Long("dereference-args", l(b'D'), 0), Long("exclude", 300, 1), Long("exclude-from", l(b'X'), 1), Long("files0-from", 301, 1), Long("human-readable", l(b'h'), 0), Long("inodes", 302, 0), Long("si", 303, 0), Long("max-depth", l(b'd'), 1), Long("null", l(b'0'), 0), Long("no-dereference", l(b'P'), 0), Long("one-file-system", l(b'x'), 0), Long("separate-dirs", l(b'S'), 0), Long("summarize", l(b's'), 0), Long("total", l(b'c'), 0), Long("threshold", l(b't'), 1), Long("time", 304, 2), Long("time-style", 305, 1), Long("help", 256, 0), Long("version", 257, 0)];

#[derive(Clone, Copy)]
struct Sum { size: u64, files: u64, time: (i64, i64) }
const NONE: Sum = Sum { size: 0, files: 0, time: (i64::MIN, 0) };
impl Sum { fn add(&mut self, o: &Sum) { self.size = self.size.saturating_add(o.size); self.files += o.files; self.time = self.time.max(o.time); } }
type Id = (u64, u64);
/// A table that is at most half full. Inode 0 is a free place.
#[derive(Default)]
struct Ids { v: Vec<Id>, n: usize }
impl Ids {
    fn place(&self, id: Id) -> usize { let mut i = (id.1 ^ id.0 << 40).wrapping_mul(0x9E37_79B9_7F4A_7C15) as usize >> 20; loop { i &= self.v.len() - 1; if self.v[i].1 == 0 || self.v[i] == id { return i; } i += 1; } }
    fn contains(&self, id: Id) -> bool { self.n > 0 && self.v[self.place(id)] == id }
    /// False if it was there.
    fn insert(&mut self, id: Id) -> bool {
        if self.n * 2 >= self.v.len() { let old = core::mem::take(&mut self.v); self.v = vec![(0, 0); (old.len() * 2).max(64)]; for x in old { if x.1 != 0 { let i = self.place(x); self.v[i] = x; } } }
        let i = self.place(id);
        let new = self.v[i] != id;
        if new { self.v[i] = id; self.n += 1; }
        new
    }
}
/// What some files of a folder add up to, and their lines, ready for the output.
#[derive(Default)]
struct Part { sum: Option<Sum>, text: Vec<u8>, /** Stretches of the text that aren't sure to be printed. */ marks: Vec<(usize, usize, Mark)> }
enum Mark { /** A file that may have been counted before, with its line if it has one. */ Link(Id, Sum), /** For standard error. */ Note }
impl Part {
    fn access(&mut self, path: &[u8], fd: i32, name: &[u8], follow: bool, error: i32) {
        let broken = follow && error == sys::ENOENT && sys::stat_at(fd, name, false).is_ok_and(|s| s.mode & sys::S_IFMT == 0o120000);
        if broken { self.note(&[b"cannot access ", &named(path)]); }
        else { self.note(&[b"cannot access ", &named(path), b": ", &sys::strerr(error)]); }
    }
    fn note(&mut self, m: &[&[u8]]) { let n = self.text.len(); for m in m { self.text.extend_from_slice(m); } self.marks.push((n, self.text.len(), Mark::Note)); }
    fn is_empty(&self) -> bool { self.text.is_empty() && self.marks.is_empty() }
    fn size(&self) -> usize { self.text.len() + self.marks.len() * 72 }
}
#[derive(Default)]
struct Piece { depth: usize, /** Of the folder above. */ before: Part, folder: Option<(Id, Sum, Vec<u8>)>, /** Of the folder, or else the one above. */ after: Part }
struct Dir { fd: i32, /** With a slash at the end. */ path: Vec<u8>, depth: usize, id: Id, up: Option<Arc<Dir>> }
impl Drop for Dir { fn drop(&mut self) { crate::close(self.fd); } }
enum Task { Args(usize), Open(Arc<Dir>, Vec<u8>, Part), /** The rest of a folder. */ Read(Arc<Dir>), Scan(Arc<Dir>, Vec<u8>), Rest(Piece) }
struct Frame { path: Vec<u8>, own: Sum, here: Sum, below: Sum }
struct Tally { out: Out, open: Vec<Frame>, total: Sum, seen: Ids, /** In a folder that was counted before. */ skip: usize, bad: bool }
struct Du {
    all: bool, apparent: bool, links: bool, inodes: bool, null: bool, separate: bool, max: usize, least: i64, unit: Unit, time: Option<(u8, Vec<u8>)>, xdev: bool, follow: bool, follow_args: bool, tty: bool,
    /** Whole patterns, and names without any wildcard. */ exclude: (Vec<Pat>, Vec<Vec<u8>>), args: Vec<(Vec<u8>, Result<Stat, i32>)>, /** Files among them, which may also be met in a folder. */ known: Ids, tally: Lock<Tally>, crew: Crew<Du>,
}
type Slot = crew::Slot<Piece>;

pub fn main(args: &[&'static [u8]]) -> i32 {
    let env = |n: &[u8]| rt::getenv(n);
    let mut u = Unit::Block(if env(b"POSIXLY_CORRECT").is_some() { 512 } else { 1024 }, "");
    if let Some(v) = [&b"DU_BLOCK_SIZE"[..], b"BLOCK_SIZE", b"BLOCKSIZE"].iter().find_map(|n| env(n)) { if let Some(x) = unit(v) { u = x; } }
    let (mut all, mut apparent, mut links, mut inodes, mut null, mut separate, mut sum, mut total, mut xdev, mut deref, mut least) = (false, false, false, false, false, false, false, false, false, b'P', 0i64);
    let (mut max, mut time, mut style, mut from, mut bad, mut exclude) = (None::<i64>, None, None::<Vec<u8>>, None, false, (vec![], vec![]));
    let mut skip = |p: &[u8]| if p.iter().any(|c| b"*?[\\/".contains(c)) { exclude.0.push(Pat::name(p, false)); } else { exclude.1.push(p.to_vec()); };
    let mut p = Options::new(args, b"dtBX", b"", LONG, usage1);
    while let Some((c, a)) = p.next() {
        let arg = a.unwrap_or(b"");
        let long = |s: &'static str, n: &'static str| -> Vec<u8> { if p.fresh && args.iter().any(|x| x.starts_with(b"--") && x.ends_with(arg)) { [b"--", s.as_bytes()].concat() } else { n.as_bytes().to_vec() } };
        match c {
            256 => { cli::write(HELP.as_bytes()); return 0; }
            257 => return about(),
            300 => skip(arg),
            301 => from = Some(arg),
            302 => inodes = true,
            303 => u = Unit::Human(1000),
            304 => time = Some(a.map_or(0, |a| word(a, b"--time", &[("atime", 1), ("access", 1), ("use", 1), ("ctime", 2), ("status", 2)], |a, b| a == b, 1))),
            305 => style = Some(arg.to_vec()),
            _ => match c as u8 {
                b'0' => null = true, b'a' => all = true, b'A' => apparent = true, b'b' => { apparent = true; u = Unit::Block(1, ""); } b'c' => total = true, b'h' => u = Unit::Human(1024),
                b'k' => u = Unit::Block(1024, ""), b'm' => u = Unit::Block(1 << 20, ""), b'l' => links = true, b's' => sum = true, b'S' => separate = true, b'x' => xdev = true,
                b'H' | b'D' => deref = b'D', c @ (b'L' | b'P') => deref = c,
                b'd' => match core::str::from_utf8(arg).ok().and_then(|a| a.trim_start().parse().ok()) { Some(n) => max = Some(n), None => { say(&[b"invalid maximum depth ", &cli::quote(arg)]); bad = true; } },
                b'B' => u = unit(arg).unwrap_or_else(|| wrong(&long("block-size", "-B"), arg)),
                b't' => {
                    let (neg, d) = match arg { [b'-', r @ ..] => (true, r), [b'+', r @ ..] => (false, r), r => (false, r) };
                    let n = number(d).unwrap_or_else(|| wrong(&long("threshold", "-t"), arg)).min(i64::MAX as u64) as i64;
                    if neg && n == 0 { die(1, &[b"invalid --threshold argument '-0'"]); }
                    least = if neg { -n } else { n };
                }
                b'X' => match if arg == b"-" { let mut t = vec![]; sys::read_all(0, &mut t).map(|_| t) } else { sys::read_file(arg) } {
                    Ok(t) => for l in t.split(|c| *c == b'\n') { let l = l.trim_ascii_end(); if !l.is_empty() { skip(l); } },
                    Err(e) => { say(&[&prefix(arg), b": ", &sys::strerr(e)]); bad = true; }
                },
                _ => p.invalid(c),
            },
        }
    }
    if bad { usage1(); }
    if all && sum { say(&[b"cannot both summarize and show all entries"]); usage1(); }
    if let (true, Some(d)) = (sum, max) {
        if d == 0 { say(&[b"warning: summarizing is the same as using --max-depth=0"]); } else { say(&[format!("warning: summarizing conflicts with --max-depth={}", d).as_bytes()]); usage1(); }
    }
    if inodes {
        if apparent { say(&[b"warning: options --apparent-size and -b are ineffective with --inodes"]); }
        if let Unit::Block(..) = u { u = Unit::Block(1, ""); }
    }
    let time = time.map(|t: u8| (t, format_of(style)));
    let mut st = 0;
    let mut files: Vec<Vec<u8>> = p.free.iter().map(|f| f.to_vec()).collect();
    if let Some(f) = from {
        if let Some(x) = files.first() { say(&[b"extra operand ", &cli::quote(x), b"\nfile operands cannot be combined with --files0-from"]); usage1(); }
        let mut t = vec![];
        if let Err(e) = if f == b"-" { sys::read_all(0, &mut t) } else { sys::read_file(f).map(|r| t = r) } { die(1, &if e == 21 { [prefix(f), b": read error: ".to_vec(), sys::strerr(e)] } else { [[&b"cannot open "[..], &named(f)].concat(), b" for reading: ".to_vec(), sys::strerr(e)] }.each_ref().map(|x| &x[..])); }
        if t.last() == Some(&0) { t.pop(); } else if t.is_empty() { if total { cli::write(&[&human(0, u)[..], b"\ttotal\n"].concat()); } return 0; }
        files = t.split(|c| *c == 0).map(|f| f.to_vec()).collect();
    } else if files.is_empty() { files.push(b".".to_vec()); }
    let (follow, follow_args) = (deref == b'L', deref != b'P');
    let mut n = 0;
    files.retain(|f| {
        n += 1;
        if f == b"-" && from == Some(b"-") { say(&[b"when reading file names from standard input, no file name of ", &named(b"-"), b" allowed"]); } else if !f.is_empty() { return true; }
        else if let Some(x) = from { say(&[&prefix(x), format!(":{}: invalid zero-length file name", n).as_bytes()]); } else { say(&[b"invalid zero-length file name"]); }
        st = 1;
        false
    });
    let args: Vec<_> = files.into_iter().map(|mut f| {
        // Of several slashes at the end one is enough.
        if f.len() > 2 { while f.len() > 1 && f.ends_with(b"//") { f.pop(); } }
        let s = sys::stat_at(-100, &sys::cstr(&f), follow_args);
        (f, s)
    }).collect();
    let many = args.len() > 1 || from.is_some();
    let mut known = Ids::default();
    if many { for s in args.iter().filter_map(|a| a.1.as_ref().ok()) { if !folder(s) { known.insert((s.dev, s.ino)); } } }
    // Links can lead to the same folders again and again, which one thread notices in time.
    let crew = Crew::new(if follow { 1 } else { thread::cpus() });
    let d: &'static Du = Box::leak(Box::new(Du { all, apparent, links, inodes, null, separate, max: if sum { 0 } else { max.map_or(usize::MAX, |n| n.max(0) as usize) }, least, unit: u, time, xdev, follow, follow_args, tty: unsafe { sys::isatty(1) } == 1, exclude, args, known, tally: Lock::new(Tally::new()), crew }));
    d.crew.work(d, &mut d.hire(), Task::Args(0));
    d.tally.with(|t| {
        d.close(t, 0);
        if total { let s = t.total; d.line(&mut t.out.buf, &s, &[b"total"]); }
        t.out.flush();
        (t.bad as i32).max(st)
    })
}
fn wrong(opt: &[u8], a: &[u8]) -> ! { let k = a.iter().take_while(|c| c.is_ascii_digit()).count(); die(1, &[if k > 0 && k < a.len() { b"invalid suffix in " } else { b"invalid " }, opt, b" argument ", &cli::quote(a)]) }
fn format_of(style: Option<Vec<u8>>) -> Vec<u8> {
    let s = style.unwrap_or_else(|| match rt::getenv(b"TIME_STYLE") {
        None | Some(b"locale") => b"long-iso".to_vec(),
        Some(s) if s[..].first() == Some(&b'+') => s.split(|c| *c == b'\n').next().unwrap().to_vec(),
        Some(mut s) => { while let Some(r) = s.strip_prefix(b"posix-") { s = r; } s.to_vec() }
    });
    if s.first() == Some(&b'+') { return s[1..].to_vec(); }
    const STYLES: &[(&str, &str)] = &[("full-iso", "%Y-%m-%d %H:%M:%S.%N %z"), ("long-iso", "%Y-%m-%d %H:%M"), ("iso", "%Y-%m-%d")];
    let m: Vec<_> = STYLES.iter().filter(|x| x.0.as_bytes().starts_with(&s)).collect();
    if m.len() == 1 || STYLES.iter().any(|x| x.0.as_bytes() == &s[..]) { return STYLES.iter().find(|x| x.0.as_bytes() == &s[..]).unwrap_or(m[0]).1.into(); }
    say(&[if m.is_empty() { b"invalid" } else { b"ambiguous" }, b" argument ", &cli::quote(&s), b" for ", &cli::quote(b"time style"), b"\nValid arguments are:\n  - full-iso\n  - long-iso\n  - iso\n  - +FORMAT (e.g., +%H:%M) for a 'date'-style format"]);
    usage1()
}
fn folder(s: &Stat) -> bool { s.mode & sys::S_IFMT == sys::S_IFDIR }

impl Tally { fn new() -> Tally { Tally { out: Out::new(), open: vec![], total: NONE, seen: Ids::default(), skip: usize::MAX, bad: false } } }
impl Du {
    fn sum(&self, s: &Stat) -> Sum {
        let size = if !self.apparent { s.blocks as u64 * 512 } else if matches!(s.mode & sys::S_IFMT, sys::S_IFREG | 0o120000) { s.size.max(0) as u64 } else { 0 };
        Sum { size, files: 1, time: match self.time { None => NONE.time, Some((1, _)) => (s.atime, s.atimensec), Some((2, _)) => (s.ctime, s.ctimensec), _ => (s.mtime, s.mtimensec) } }
    }
    fn shown(&self, depth: usize) -> bool { depth <= self.max || depth == 0 }
    /// A pattern can match all of a path or its end after any slash.
    fn excluded(&self, dir: &[u8], name: &[u8]) -> bool {
        let (pats, names) = &self.exclude;
        if names.iter().any(|n| n == name) { return true; }
        if pats.is_empty() { return false; }
        let path = [dir, name].concat();
        let starts = || core::iter::once(0).chain((1..path.len()).filter(|&i| path[i - 1] == b'/' && path[i] != b'/'));
        pats.iter().any(|p| starts().any(|i| p.matches(&path[i..])))
    }
    fn file(&self, s: &Stat, dir: &[u8], name: &[u8], depth: usize, given: bool, p: &mut Part) {
        let id = (s.dev, s.ino);
        let sum = self.sum(s);
        let once = !self.links && (s.nlink > 1 || self.follow || given || self.known.contains(id));
        let line = depth == 0 || self.all && self.shown(depth);
        let from = p.text.len();
        if line && self.wanted(&sum) { self.line(&mut p.text, &sum, &[dir, name]); }
        if once { p.marks.push((from, p.text.len(), Mark::Link(id, sum))); } else { p.sum.get_or_insert(NONE).add(&sum); }
    }
    fn args(&'static self, from: usize, own: *mut Slot) -> Piece {
        let mut p = Part::default();
        let mut tasks = vec![];
        let top = Arc::new(Dir { fd: -100, path: vec![], depth: usize::MAX, id: (0, 0), up: None });
        for (f, s) in &self.args[from..] {
            if self.excluded(b"", f) { continue; }
            match s {
                Err(e) => p.access(f, -100, &sys::cstr(f), self.follow_args, *e),
                Ok(s) if folder(s) => tasks.push(Task::Open(top.clone(), sys::cstr(f), core::mem::take(&mut p))),
                Ok(s) => self.file(s, b"", f, 0, self.args.len() > 1, &mut p),
            }
        }
        if !p.is_empty() { tasks.push(Task::Rest(Piece { after: p, ..Piece::default() })); }
        self.crew.queue(tasks, own);
        Piece::default()
    }
    fn open(&'static self, w: &mut Vec<u64>, up: Arc<Dir>, name0: &[u8], before: Part, own: *mut Slot) -> Piece {
        let name = &name0[..name0.len() - 1];
        let depth = up.depth.wrapping_add(1);
        let mut path = [&up.path[..], name].concat();
        let mut p = Piece { depth, before, ..Piece::default() };
        let follow = self.follow || depth == 0 && self.follow_args;
        let fd = unsafe { rt::call(257, up.fd as usize, name0.as_ptr() as usize, (0o204000 | sys::O_CLOEXEC | if follow { 0 } else { 0o400000 }) as usize, 0, 0, 0) as i32 }; // openat, O_DIRECTORY, O_NONBLOCK, O_NOFOLLOW
        let s = if fd < 0 { sys::stat_at(up.fd, name0, follow) } else { sys::do_fstat(fd).ok_or(5) };
        let s = match s { Ok(s) => s, Err(e) => { p.before.access(&path, up.fd, name0, follow, e); return p; } };
        let id = (s.dev, s.ino);
        if self.follow {
            let mut a = if depth > 0 { Some(&up) } else { None };
            while let Some(x) = a { if x.id == id { crate::close(fd); return p; } a = x.up.as_ref(); }
            // Counted already, and so is all in it.
            if !self.links && self.tally.with(|t| t.seen.contains(id)) { crate::close(fd); return p; }
        }
        p.folder = Some((id, self.sum(&s), if self.shown(depth) { path.clone() } else { vec![] }));
        if fd < 0 { self.unread(&path, -fd, &mut p.after); return p; }
        if path.last() != Some(&b'/') { path.push(b'/'); }
        let d = Arc::new(Dir { fd, path, depth, id, up: if self.follow && depth > 0 { Some(up) } else { None } });
        // More than 10,000 files may have to come in another order. Their names alone take this much.
        if s.size > 60_000 && !self.crew.alone() && (self.all || self.shown(depth + 1)) {
            let mut l = sys::list(d.fd).unwrap_or_else(|(l, e)| { self.unread(&d.path, e, &mut p.after); l });
            sys::by_inode(d.fd, &mut l);
            let (mut tasks, mut at, mut from) = (vec![], 0, 0);
            while at < l.len() { at += u16::from_le_bytes([l[at + 16], l[at + 17]]) as usize; if at - from > 16 << 10 || at == l.len() { tasks.push(Task::Scan(d.clone(), l[from..at].to_vec())); from = at; } }
            self.crew.queue(tasks, own);
        } else { self.read(w, &d, own, &mut p.after); }
        p
    }
fn unread(&self, path: &[u8], e: i32, p: &mut Part) { p.note(&[b"cannot read directory ", &named(if path.len() > 1 { path.strip_suffix(b"/").unwrap_or(path) } else { path }), b": ", &sys::strerr(e)]); }
    /// As much of a folder as there is room for. What comes after it is left to another thread.
    fn read(&'static self, w: &mut Vec<u64>, d: &Arc<Dir>, own: *mut Slot, p: &mut Part) {
        let room = unsafe { core::slice::from_raw_parts_mut(w.as_mut_ptr() as *mut u8, w.len() * 8) };
        let mut n = 0;
        while n <= room.len() / 2 {
            let r = unsafe { rt::call(217, d.fd as usize, room.as_mut_ptr().add(n) as usize, room.len() - n, 0, 0, 0) }; // getdents64
            if r < 0 { self.unread(&d.path, -r as i32, p); }
            if r <= 0 { return self.scan(d, &room[..n], own, p); }
            n += r as usize;
        }
        self.crew.queue(vec![Task::Read(d.clone())], own);
        self.scan(d, &room[..n], own, p);
    }
    fn scan(&'static self, d: &Arc<Dir>, list: &[u8], own: *mut Slot, p: &mut Part) {
        let depth = d.depth + 1;
        let mut tasks: Vec<Task> = vec![];
        // What comes after the first folder in it belongs to later pieces.
        let mut late = Part::default();
        for (_, kind, name0) in sys::entries(list) {
            if name0 == b".\0" || name0 == b"..\0" { continue; }
            let name = &name0[..name0.len() - 1];
            if self.excluded(&d.path, name) { continue; }
            let q = if tasks.is_empty() { &mut *p } else { &mut late };
            let mut dir = kind == 4;
            if kind == 0 || !dir || self.xdev {
                match sys::stat_at(d.fd, name0, self.follow) {
                    Err(e) => { q.access(&[&d.path[..], name].concat(), d.fd, name0, self.follow, e); continue; }
                    Ok(s) => {
                        if self.xdev && s.dev != d.id.0 { continue; }
                        dir = folder(&s);
                        if !dir { self.file(&s, &d.path, name, depth, false, q); continue; }
                    }
                }
            }
            tasks.push(Task::Open(d.clone(), name0.to_vec(), core::mem::take(&mut late)));
        }
        if let Some(s) = late.sum.take() { p.sum.get_or_insert(NONE).add(&s); }
        if !late.is_empty() { tasks.push(Task::Rest(Piece { depth, after: late, ..Piece::default() })); }
        self.crew.queue(tasks, own);
    }
    // ---- the sums ----
    fn line(&self, o: &mut Vec<u8>, s: &Sum, name: &[&[u8]]) {
        o.extend(human(if self.inodes { s.files } else { s.size }, self.unit));
        if let Some((_, f)) = &self.time { o.push(b'\t'); stamp(f, s.time.0, s.time.1, o); }
        o.push(b'\t');
        for n in name { o.extend_from_slice(n); }
        o.push(if self.null { 0 } else { b'\n' });
    }
    fn wanted(&self, s: &Sum) -> bool { let n = if self.inodes { s.files } else { s.size }; if self.least < 0 { n <= self.least.unsigned_abs() } else { n >= self.least as u64 } }
    /// Ends the folders that are this deep or deeper.
    fn close(&self, t: &mut Tally, depth: usize) {
        while t.open.len() > depth {
            let f = t.open.pop().unwrap();
            let mut s = f.own;
            s.add(&f.here);
            if !self.separate { s.add(&f.below); }
            if self.shown(t.open.len()) && self.wanted(&s) { self.line(&mut t.out.buf, &s, &[&f.path]); }
            if let Some(up) = t.open.last_mut() { if !self.separate { up.here.add(&f.own); } up.below.add(&f.here); up.below.add(&f.below); }
        }
    }
fn part(&self, t: &mut Tally, p: Part) {
        let add = |t: &mut Tally, s: &Sum| { t.total.add(s); if let Some(f) = t.open.last_mut() { f.here.add(s); } };
        if let Some(s) = p.sum { add(t, &s); }
        let mut at = 0;
        for (from, to, m) in p.marks {
            t.out.put(&p.text[at..from]);
            at = to;
            match m {
                Mark::Note => { t.out.flush(); say(&[&p.text[from..to]]); t.bad = true; }
                Mark::Link(id, s) => if t.seen.insert(id) { add(t, &s); t.out.put(&p.text[from..to]); },
            }
        }
        t.out.put(&p.text[at..]);
    }
}
impl Job for Du {
    type Task = Task;
    type Piece = Piece;
    /// Room to read folders into.
    type Worker = Vec<u64>;
    fn crew(&self) -> &Crew<Self> { &self.crew }
    fn hire(&self) -> Vec<u64> { vec![0; 4 << 10] }
    fn run(&'static self, w: &mut Vec<u64>, t: Task, s: *mut Slot) -> Piece {
        let mut p = match t {
            Task::Args(n) => self.args(n, s),
            Task::Rest(p) => p,
            Task::Open(d, name, before) => self.open(w, d, &name, before, s),
            Task::Read(d) => { let mut p = Piece { depth: d.depth + 1, ..Piece::default() }; self.read(w, &d, s, &mut p.after); p }
            Task::Scan(d, list) => { let mut p = Piece { depth: d.depth + 1, ..Piece::default() }; self.scan(&d, &list, s, &mut p.after); p }
        };
        // The room left would otherwise wait with it.
        p.after.text.shrink_to_fit();
        p.after.marks.shrink_to_fit();
        p
    }
    fn emit(&self, p: Piece) {
        self.tally.with(|t| {
            if p.depth > t.skip { return; }
            t.skip = usize::MAX;
            self.close(t, p.depth);
            self.part(t, p.before);
            if let Some((id, own, path)) = p.folder {
                if !self.links && (self.args.len() > 1 || self.follow) && !t.seen.insert(id) { t.skip = p.depth; return; }
                t.total.add(&own);
                t.open.push(Frame { path, own, here: NONE, below: NONE });
            }
            self.part(t, p.after);
            if self.tty { t.out.flush(); }
        });
    }
    fn size(p: &Piece) -> usize { 300 + p.before.size() + p.after.size() }
}
