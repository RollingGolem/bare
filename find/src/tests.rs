// Decides whether an expression is true of a file, and does what it says.
use crate::{named, walk::*, Cmp, Field, Time, E};
use bare::{cli, pattern::Pat, prelude::*, rt, sys};
use alloc::sync::Arc;

pub fn since(t: (i64, i64)) -> i128 { t.0 as i128 * 1_000_000_000 + t.1 as i128 }
/// Seconds and nanoseconds of one of a file's times; there may be no time of birth.
pub fn time(f: &File, s: &sys::Stat, t: Time) -> Option<(i64, i64)> {
    Some(match t {
        Time::A => (s.atime, s.atimensec), Time::C => (s.ctime, s.ctimensec), Time::M => (s.mtime, s.mtimensec),
        Time::B => return birth(f.dir.fd, f.name0, f.follow),
    })
}
pub fn birth(dir: i32, name0: &[u8], follow: bool) -> Option<(i64, i64)> { let x = statx(dir, name0, follow, 0x800)?; Some((x[10] as i64, x[11] as u32 as i64)) }
fn statx(dir: i32, name0: &[u8], follow: bool, want: u32) -> Option<[u64; 32]> { let mut x = [0u64; 32]; (unsafe { rt::call(332, dir as usize, name0.as_ptr() as usize, if follow { 0 } else { 0x100 }, want as usize, x.as_mut_ptr() as usize, 0) } == 0 && x[0] as u32 & want != 0).then_some(x) }
/// The part of a path that -name looks at.
pub fn base(p: &[u8]) -> &[u8] { let mut n = p.len(); while n > 1 && p[n - 1] == b'/' { n -= 1; } if n == 1 { &p[..1] } else { cli::base(&p[..n]) } }

impl Find {
    pub fn target(&self, f: &File) -> Option<Vec<u8>> {
        let mut b = [0u8; 4096];
        let n = unsafe { rt::call(267, f.dir.fd as usize, f.name0.as_ptr() as usize, b.as_mut_ptr() as usize, 4096, 0, 0) }; // readlinkat
        if n < 0 { None } else { Some(b[..n as usize].to_vec()) }
    }
    pub fn context(&self, f: &File) -> Result<Vec<u8>, i32> {
        // Attributes go by path only.
        let p = [&f.dir.path[..], f.name0].concat();
        let mut b = [0u8; 1024];
        let n = unsafe { rt::call(if f.follow { 191 } else { 192 }, p.as_ptr() as usize, b"security.selinux\0".as_ptr() as usize, b.as_mut_ptr() as usize, 1024, 0, 0) }; // (l)getxattr
        if n < 0 { return Err(-n as i32); }
        let t = &b[..n as usize];
        Ok(t.strip_suffix(b"\0").unwrap_or(t).to_vec())
    }
    /// The type of file system, by what is mounted where the file is.
    pub fn fs(&self, f: &File) -> Vec<u8> {
        let Some(x) = statx(f.dir.fd, f.name0, f.follow, 0x1000) else { return b"unknown".to_vec() }; // MNT_ID
        let id = x[18].to_string();
        let t = sys::read_file(b"/proc/self/mountinfo").unwrap_or_default();
        let r = t.split(|c| *c == b'\n').find(|l| l.split(|c| *c == b' ').next() == Some(id.as_bytes())).and_then(|l| { let k = sys::find(l, b" - ")?; l[k + 3..].split(|c| *c == b' ').next() });
        r.unwrap_or(b"unknown").to_vec()
    }
    pub fn test(&self, e: &E, f: &File, w: &mut Worker) -> bool {
        let glob = |p: &Pat, s: &[u8]| p.matches(s);
        match e {
            E::True => true,
            E::False => false,
            E::Not(e) => !self.test(e, f, w),
            E::And(v) => v.iter().all(|e| !w.quit && self.test(e, f, w)),
            E::Or(v) => v.iter().any(|e| w.quit || self.test(e, f, w)),
            E::List(v) => v.iter().fold(false, |_, e| !w.quit && self.test(e, f, w)),
            E::Name(p) => glob(p, if f.dir.depth == 0 { base(f.name()) } else { f.name() }),
            E::Path(p) => { let n = w.out.len(); w.out.extend_from_slice(&f.dir.path); w.out.extend_from_slice(f.name()); let r = glob(p, &w.out[n..]); w.out.truncate(n); r }
            E::Regex(i) => { let n = w.out.len(); w.out.extend_from_slice(&f.dir.path); w.out.extend_from_slice(f.name()); let r = w.regs[*i].find(&w.out[n..], 0).is_some(); w.out.truncate(n); r }
            E::Type(m) => m >> f.kind(self, w) & 1 != 0,
            E::Xtype(m) => {
                if f.kind(self, w) != 10 && !f.follow { return m >> f.kind(self, w) & 1 != 0; }
                // What it would be if links were followed, or not if they are.
                let s = sys::stat_at(f.dir.fd, f.name0, !f.follow).or_else(|_| sys::stat_at(f.dir.fd, f.name0, false));
                s.map_or(false, |s| m >> (s.mode >> 12) & 1 != 0)
            }
            E::Link(p) => f.kind(self, w) == 10 && self.target(f).map_or(false, |t| glob(p, &t)),
            E::Context(p) => match self.context(f) { Ok(c) => glob(p, &c), Err(e) => { self.wrong(w, &[b"getfilecon failed: ", &named(&f.path()), b": ", &sys::strerr(e)]); false } },
            E::Num(Field::Ino, c, n) => c.test(f.ino(self, w), *n),
            E::Num(k, c, n) => f.stat(self, w).map_or(false, |s| c.test(match k { Field::Links => s.nlink, Field::Uid => s.uid as u64, _ => s.gid as u64 }, *n)),
            E::Size(c, unit, n) => f.stat(self, w).map_or(false, |s| c.test((s.size as u64).div_ceil(*unit), *n)),
            E::When(k, after, until) => {
                let Some(t) = f.stat(self, w).and_then(|s| time(f, &s, *k)) else { if *k == Time::B { self.wrong(w, &[b"WARNING: cannot determine birth time of file ", &named(&f.path())]); } return false };
                let t = since(t);
                after.map_or(true, |a| t > a) && until.map_or(true, |u| t <= u)
            }
            E::Used(c, n) => f.stat(self, w).map_or(false, |s| {
                let d = since((s.atime, s.atimensec)) - since((s.ctime, s.ctimensec));
                let d = d as f64 / 86400e9;
                d >= 0.0 && match c { Cmp::Same => d > 0.0 && d > *n - 1.0 && d <= *n, _ => c.test(d, *n) }
            }),
            E::Perm(how, file, folder) => f.stat(self, w).map_or(false, |s| { let want = if s.mode & sys::S_IFMT == sys::S_IFDIR { *folder } else { *file }; match how { b'-' => s.mode & want == want, b'/' => want == 0 || s.mode & want != 0, _ => s.mode & 0o7777 == want } }),
            E::Empty => match f.kind(self, w) {
                8 => f.stat(self, w).map_or(false, |s| s.size == 0),
                4 => {
                    let fd = unsafe { rt::call(257, f.dir.fd as usize, f.name0.as_ptr() as usize, (0o200000 | sys::O_CLOEXEC) as usize, 0, 0, 0) as i32 }; // openat, O_DIRECTORY
                    if fd < 0 { self.fail(w, &f.path(), -fd); return false; }
                    let mut b = [0u8; 1024];
                    let n = unsafe { rt::call(217, fd as usize, b.as_mut_ptr() as usize, 1024, 0, 0, 0) }; // getdents64
                    unsafe { sys::close(fd) };
                    if n < 0 { self.fail(w, &f.path(), -n as i32); return false; }
                    // Nothing after . and .. unless they come later.
                    let none = sys::entries(&b[..n as usize]).all(|e| matches!(e.2, b".\0" | b"..\0")); none
                }
                _ => false,
            },
            E::Same(dev, ino) => (f.kind(self, w) == 4 || f.follow || f.ino(self, w) == *ino) && f.stat(self, w).map_or(false, |s| (s.dev, s.ino) == (*dev, *ino)),
            E::NoUser => f.stat(self, w).map_or(false, |s| !w.ids.named(false, s.uid)),
            E::NoGroup => f.stat(self, w).map_or(false, |s| !w.ids.named(true, s.gid)),
            E::Access(m) => unsafe { rt::call(269, f.dir.fd as usize, f.name0.as_ptr() as usize, *m as usize, 0, 0, 0) == 0 }, // faccessat
            E::Fs(t) => self.fs(f) == *t,
            E::Print(0, end) if !self.o.tty => { w.out.extend_from_slice(&f.dir.path); w.out.extend_from_slice(f.name()); w.out.push(*end); true }
            E::Print(..) | E::Printf(..) | E::Ls(_) => {
                let mut t = vec![];
                let to = match e {
                    E::Print(to, end) => { self.show(*to, &f.path(), &mut t); t.push(*end); *to }
                    E::Printf(to, p) => { if self.format(p, *to, f, w, &mut t).is_none() { return true; } *to }
                    E::Ls(to) => { self.long(*to, f, w, &mut t); *to }
                    _ => 0,
                };
                if to == 0 { w.out.append(&mut t); } else { w.note(Note::Write(to, t)); }
                true
            }
            E::Prune => { w.prune = true; true }
            E::Quit => { w.quit = true; w.note(Note::Quit); true }
            E::Delete => {
                if f.name() == b"." || f.name() == b"./" { return true; }
                self.now(w);
                let r = unsafe { rt::call(263, f.dir.fd as usize, f.name0.as_ptr() as usize, if f.kind(self, w) == 4 { 0x200 } else { 0 }, 0, 0, 0) }; // unlinkat, AT_REMOVEDIR
                if r < 0 && !(r == -2 && self.o.race) { self.wrong(w, &[b"cannot delete ", &named(&f.path()), b": ", &sys::strerr(-r as i32)]); return false; }
                true
            }
            E::Batch(b) => {
                if !self.o.serial || !self.sink.with(|s| s.batches[*b].2) { w.note(Note::Add(*b, f.path())); return true; }
                self.now(w);
                let (d, name) = self.place(f);
                self.sink.with(|s| { s.batches[*b].1 = Some(d); s.add(self, *b, &[&name]); });
                true
            }
            E::Exec(args, x) => {
                let (d, path) = if x.dir { let (d, n) = self.place(f); (Some(d), n) } else { (None, f.path()) };
                let mut input = -1;
                if x.ask {
                    self.now(w);
                    let _ = sys::write_all(2, &[b"< ", args[0], b" ... ", &f.path(), b" > ? "].concat());
                    let (mut c, mut yes, mut n) = ([0u8], false, 0);
                    while sys::read(0, &mut c) == 1 && c[0] != b'\n' { if n == 0 { yes = c[0] | 32 == b'y'; } n += 1; }
                    if !yes { return false; }
                    input = unsafe { sys::open(b"/dev/null\0".as_ptr(), sys::O_CLOEXEC, 0) };
                }
                self.now(w);
                let a: Vec<Vec<u8>> = args.iter().map(|a| { let (mut o, mut r) = (vec![], *a); while let Some(k) = sys::find(r, b"{}") { o.extend_from_slice(&r[..k]); o.extend_from_slice(&path); r = &r[k + 2..]; } o.extend_from_slice(r); o.push(0); o }).collect();
                let argv: Vec<*const u8> = a.iter().map(|a| a.as_ptr()).chain([core::ptr::null()]).collect();
                let r = self.exec(&argv, d.map_or(-1, |d| d.fd), input);
                if input >= 0 { unsafe { sys::close(input) }; }
                r
            }
        }
    }
    /// -execdir's command lines are for the files of one folder. Runs them before going on to another.
    pub fn leave(&self, f: &File, w: &mut Worker) {
        self.sink.with(|s| {
            for b in 0..s.batches.len() {
                let (c, dir, _) = &s.batches[b];
                let Some(x) = dir.as_ref().filter(|_| c.count > 0) else { continue };
                if x.depth != f.dir.depth || if x.depth > 0 { !Arc::ptr_eq(x, f.dir) } else { x.path != self.place(f).0.path } {
                    s.now(self, w);
                    s.start(self, b);
                }
            }
        });
    }
    /// The folder a file is in, and its name there.
    fn place(&self, f: &File) -> (Arc<Dir>, Vec<u8>) {
        if f.dir.depth > 0 { return (f.dir.clone(), [b"./", f.name()].concat()); }
        let p = f.name();
        let k = p.len() - p.iter().rev().take_while(|c| **c == b'/').count();
        let n = bare::rt::memrchr(&p[..k], b'/').map_or(0, |k| k + 1);
        if k == 0 { return (Arc::new(Dir::new(b"/")), p.to_vec()); }
        (Arc::new(Dir::new(&p[..n])), [b"./", &p[n..]].concat())
    }
}
impl Dir { fn new(p: &[u8]) -> Dir { let mut d = Dir::top(); if !p.is_empty() { d.fd = unsafe { sys::open(sys::cstr(p).as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) }; } d.path = p.to_vec(); d } }
