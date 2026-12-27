// Runs scripts. Lines that no command can care about are found in bulk and passed over together.
use crate::{parse::*, Opts};
use bare::{cli, locale::{self as loc, decode, Coll}, prelude::*, regex::{Mode, Regex, Syn, Whole}, rt::{self, memchr, memmem}, scan::{Scan, PAD}, sys};

const CHUNK: usize = 128 << 10;
/// A file that is written to. `short`: its last line had no end, so one is due before anything else.
struct Dest { fd: i32, buf: Vec<u8>, short: bool, lost: bool }
impl Dest {
    fn put(&mut self, t: &[u8]) { self.buf.extend_from_slice(t); if self.buf.len() >= CHUNK { self.flush(); } }
    fn flush(&mut self) {
        if self.buf.is_empty() { return; }
        if let Err(e) = sys::write_all(self.fd, &self.buf) { if !self.lost { self.lost = true; cli::die(4, &[b"couldn't flush stdout: ", &sys::strerr(e)]) } }
        self.buf.clear();
    }
    fn ready(&mut self, eol: u8) { if core::mem::take(&mut self.short) { self.buf.push(eol); } }
    fn line(&mut self, t: &[u8], ended: bool, eol: u8) { self.ready(eol); self.buf.extend_from_slice(t); if ended { self.put(&[eol]); } else { self.short = true; } }
}
enum Later { Text(usize), File(Vec<u8>), Line(Vec<u8>, bool) }
/// How a pass over the script ends.
enum End { Done, Drop, Again, Quit(i32) }
struct Input { files: Vec<&'static [u8]>, at: usize, fd: i32, regular: bool, buf: Vec<u8>, pos: usize, /** The file has been read to its end. */ eof: bool, name: &'static [u8] }
/// What can be passed over: until a line number, a regex, or the last line.
struct Leap { scan: Option<Scan>, last: bool, count: bool }
pub struct Run { o: Opts, s: Script, i: Input, line: usize, space: Vec<u8>, ended: bool, hold: Vec<u8>, spare: Vec<u8>, later: Vec<Later>, outs: Vec<Dest>, ins: Vec<Option<(Vec<u8>, usize)>>, status: i32, used: Option<usize>, changed: bool, leap: Option<Leap>, edit: Option<(Vec<u8>, Vec<u8>)>, plain: Vec<Option<Vec<u8>>>, again: bool }

impl Run {
    pub fn new(o: Opts, s: Script, files: Vec<&'static [u8]>) -> Run {
        let mut outs = vec![Dest { fd: 1, buf: vec![], short: false, lost: false }];
        for f in &s.files {
            let fd = match &f[..] { b"/dev/stdout" => 1, b"/dev/stderr" => 2, f => { let fd = unsafe { sys::open(sys::cstr(f).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o666) }; if fd < 0 { cli::die(4, &[b"couldn't open file ", f, b": ", &sys::strerr(sys::errno())]) } fd } };
            outs.push(Dest { fd, buf: vec![], short: false, lost: false });
        }
        let leap = Run::plan(&o, &s);
        let plain = s.res.iter().map(|r| r.plain()).collect();
        let ins = s.inputs.iter().map(|_| None).collect();
        let files = if files.is_empty() { vec![&b"-"[..]] } else { files };
        Run { i: Input { files, at: 0, fd: -1, regular: false, buf: vec![], pos: 0, eof: true, name: b"-" }, o, s, line: 0, space: vec![], ended: true, hold: vec![], spare: vec![], later: vec![], outs, ins, status: 0, used: None, changed: false, leap, edit: None, plain, again: false }
    }
    /// Whether every command waits for certain lines, so that others can be passed over.
    fn plan(o: &Opts, s: &Script) -> Option<Leap> {
        let (mut res, mut last, mut count, mut k) = (vec![], false, false, 0);
        if s.cmds.is_empty() || o.unbuffered { return None; }
        if s.cmds.iter().any(|c| matches!(c.a, Some(Addr::Re(None))) || matches!(c.to, Some(To::Re(None))) || matches!(&c.act, Do::Subst(s) if s.re.is_none())) { return None; }
        while k < s.cmds.len() {
            let c = &s.cmds[k];
            match (&c.a, &c.act) {
                _ if c.not => return None,
                (Some(Addr::Line(_) | Addr::Step(..)), _) => count = true,
                (Some(Addr::Last), _) => last = true,
                (Some(Addr::Re(Some(r))), _) => res.push(*r),
                (None, Do::Subst(s)) => res.push(s.re?),
                (None, Do::Nothing) => {}
                _ => return None,
            }
            if let Do::Open(e) = c.act { k = e; }
            k += 1;
        }
        count |= s.cmds.iter().any(|c| matches!(c.act, Do::Number) || matches!(c.a, Some(Addr::Line(_) | Addr::Step(..))) || matches!(c.to, Some(To::Line(_) | To::Plus(_) | To::Multiple(_))));
        let scan = if res.is_empty() { None } else {
            let keys: Vec<_> = res.iter().map(|r| s.key(*r)).collect();
            if keys.iter().any(|k| k.2 || k.1 != keys[0].1) { return None; }
            let mode = Mode { utf8: loc::cur(0).utf8, coll: if loc::cur(1).iso { Coll::Iso } else { Coll::Code }, icase: keys[0].1 };
            let pats: Vec<&[u8]> = keys.iter().map(|k| &k.0[..]).collect();
            Some(Scan::new(Regex::any(&pats, mode, if o.ere { Syn::Sed } else { Syn::Bre }, Whole::No).ok()?, o.eol))
        };
        Some(Leap { scan, last, count })
    }
    pub fn all(mut self) -> i32 {
        let mut quit = None;
        while quit.is_none() {
            if !core::mem::take(&mut self.again) { if self.leap.is_some() { self.pass(); } if !self.next() { break; } }
            self.changed = false;
            match self.cycle() {
                End::Done => { if !self.o.quiet { self.print(0); } self.flush_later(); }
                End::Drop => self.flush_later(),
                End::Again => { self.flush_later(); self.again = true; }
                End::Quit(n) => quit = Some(n),
            }
            if self.o.unbuffered { for d in &mut self.outs { d.flush(); } }
        }
        // The next program goes on where this one stopped.
        if quit.is_some() && self.i.fd == 0 { let rest = self.i.buf.len() - self.i.pos; if rest > 0 { unsafe { sys::lseek(0, -(rest as i64), 1) }; } }
        self.close();
        for d in &mut self.outs { d.flush(); }
        quit.filter(|q| *q != 0).unwrap_or(self.status)
    }

    // ---- input ----
    fn open(&mut self) -> bool {
        while self.i.at < self.i.files.len() {
            let f = self.i.files[self.i.at];
            self.i.at += 1;
            self.i.name = f;
            let mut real = f.to_vec();
            if self.o.in_place.is_some() && self.o.follow { let mut b = [0u8; 4097]; if !unsafe { sys::realpath(sys::cstr(f).as_ptr(), b.as_mut_ptr()) }.is_null() { real = unsafe { sys::from_c(b.as_ptr()) }; } }
            let std = f == b"-" && self.o.in_place.is_none();
            let fd = if std { 0 } else { unsafe { sys::open(sys::cstr(&real).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) } };
            if fd < 0 { let e = sys::errno(); self.outs[0].flush(); cli::say(&[b"can't read ", f, b": ", &sys::strerr(e)]); self.status = 2; continue; }
            let st = sys::do_fstat(fd);
            let kind = st.map_or(0, |s| s.mode & sys::S_IFMT);
            if self.o.in_place.is_some() {
                if kind != sys::S_IFREG { cli::say(&[b"couldn't edit ", f, b": not a regular file"]); self.status = 4; unsafe { sys::close(fd) }; continue; }
                self.start_edit(&real, st.unwrap());
            } else if kind == sys::S_IFDIR { cli::die(4, &[b"read error on ", f, b": Is a directory"]) }
            (self.i.fd, self.i.regular, self.i.eof, self.i.pos) = (fd, kind == sys::S_IFREG, false, 0);
            self.i.buf.clear();
            if self.o.separate { self.line = 0; for c in &mut self.s.cmds { c.on = matches!(c.a, Some(Addr::Zero)); } }
            return true;
        }
        false
    }
    fn close(&mut self) { if self.i.fd > 0 { unsafe { sys::close(self.i.fd) }; } self.i.fd = -1; self.i.eof = true; if self.edit.is_some() { self.end_edit(); } }
    fn start_edit(&mut self, f: &[u8], st: sys::Stat) {
        let dir = f[..rt::memrchr(f, b'/').map_or(0, |k| k + 1)].to_vec();
        for n in 0..1000u64 {
            let mut r = [0u8; 8];
            unsafe { sys::getrandom(r.as_mut_ptr(), 8, 0) };
            let t = [&dir[..], b"sed", format!("{:06x}", (u64::from_le_bytes(r) + n) & 0xffffff).as_bytes()].concat();
            let fd = unsafe { sys::open(sys::cstr(&t).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_EXCL | sys::O_CLOEXEC, 0o600) };
            if fd < 0 { if sys::errno() == 17 { continue; } cli::die(4, &[b"couldn't open temporary file ", &t, b": ", &sys::strerr(sys::errno())]) }
            unsafe {
                rt::call(93, fd as usize, st.uid as usize, st.gid as usize, 0, 0, 0); // fchown, before the mode, which it may change
                rt::call(91, fd as usize, (st.mode & 0o7777) as usize, 0, 0, 0, 0); // fchmod
                // The security context and access lists stay with the name.
                for a in [&b"security.selinux\0"[..], b"system.posix_acl_access\0"] {
                    let (mut x, mut y) = ([0u8; 1024], [0u8; 1024]);
                    let n = rt::call(191, sys::cstr(f).as_ptr() as usize, a.as_ptr() as usize, x.as_mut_ptr() as usize, 1024, 0, 0); // getxattr
                    if n > 0 && (rt::call(193, fd as usize, a.as_ptr() as usize, y.as_mut_ptr() as usize, 1024, 0, 0) != n || x != y) { rt::call(190, fd as usize, a.as_ptr() as usize, x.as_ptr() as usize, n as usize, 0, 0); } // fgetxattr, fsetxattr
                }
            }
            self.outs[0].flush();
            self.outs[0] = Dest { fd, buf: vec![], short: false, lost: false };
            self.edit = Some((f.to_vec(), t));
            return;
        }
    }
    fn end_edit(&mut self) {
        let Some((f, t)) = self.edit.take() else { return };
        self.outs[0].flush();
        unsafe { sys::close(self.outs[0].fd) };
        self.outs[0] = Dest { fd: 1, buf: vec![], short: false, lost: false };
        let s = self.o.in_place.as_ref().unwrap();
        let mv = |a: &[u8], b: &[u8]| if unsafe { rt::ret(rt::call(82, sys::cstr(a).as_ptr() as usize, sys::cstr(b).as_ptr() as usize, 0, 0, 0, 0)) } < 0 { cli::die(4, &[b"cannot rename ", a, b": ", &sys::strerr(sys::errno())]) }; // rename
        if !s.is_empty() {
            let k = rt::memrchr(&f, b'/').map_or(0, |k| k + 1);
            // A star in the suffix stands for the name, and it may name a folder.
            let b = if s.contains(&b'*') { let mut o = vec![]; for c in s { if *c == b'*' { o.extend_from_slice(&f[k..]); } else { o.push(*c); } } o } else { [&f[k..], &s[..]].concat() };
            mv(&f, &if b.contains(&b'/') { b } else { [&f[..k], &b[..]].concat() });
        }
        mv(&t, &f);
    }
    /// Reads more of the file. False at its end.
    fn fill(&mut self) -> bool {
        let i = &mut self.i;
        if i.eof { return false; }
        if i.pos > 0 { let n = i.buf.len(); i.buf.copy_within(i.pos.., 0); i.buf.truncate(n - i.pos); i.pos = 0; }
        // Little at a time only where what's too much can't be given back.
        let want = if self.o.unbuffered && !i.regular { 1 } else { CHUNK };
        i.buf.reserve(want + PAD);
        let n = i.buf.len();
        if !i.regular && !self.outs[0].buf.is_empty() { let mut p = sys::Pollfd { fd: i.fd, events: 1, revents: 0 }; if unsafe { sys::poll(&mut p, 1, 0) } == 0 { self.outs[0].flush(); } }
        let r = loop { let r = unsafe { rt::call(0, i.fd as usize, i.buf.as_mut_ptr() as usize + n, want, 0, 0, 0) }; if r != -4 { break r; } };
        if r < 0 { cli::say(&[b"read error on ", i.name, b": ", &sys::strerr(-r as i32)]); self.status = 4; }
        if r <= 0 { i.eof = true; return false; }
        unsafe { i.buf.set_len(n + r as usize) };
        true
    }
    /// Whether the line just read is the last one.
    fn last(&mut self) -> bool {
        loop {
            if self.i.pos < self.i.buf.len() || self.fill() { return false; }
            if self.o.separate || self.edit.is_some() { return true; }
            // Only the next file can tell. What has been read of this one is used up.
            if self.i.fd > 0 { unsafe { sys::close(self.i.fd) }; }
            self.i.fd = -1;
            if !self.open() { return true; }
        }
    }
    /// The next line, into `spare`.
    fn take(&mut self) -> bool {
        loop {
            let mut from = self.i.pos;
            loop {
                if let Some(k) = memchr(&self.i.buf[from..], self.o.eol) {
                    self.spare.clear();
                    self.spare.extend_from_slice(&self.i.buf[self.i.pos..from + k]);
                    (self.i.pos, self.ended) = (from + k + 1, true);
                    self.line += 1;
                    return true;
                }
                from = self.i.buf.len() - self.i.pos;
                if !self.fill() { break; }
            }
            if self.i.pos < self.i.buf.len() {
                self.spare.clear();
                self.spare.extend_from_slice(&self.i.buf[self.i.pos..]);
                (self.i.pos, self.ended) = (self.i.buf.len(), false);
                self.line += 1;
                return true;
            }
            self.close();
            if !self.open() { return false; }
        }
    }
    fn next(&mut self) -> bool { let r = self.take(); if r { core::mem::swap(&mut self.space, &mut self.spare); } r }
    /// Passes over whole lines that no command waits for.
    fn pass(&mut self) {
        if self.s.cmds.iter().any(|c| c.on) { return; }
        loop {
            // The next line whose number matters.
            let mut stop = usize::MAX;
            for c in &self.s.cmds { let n = match c.a { Some(Addr::Line(n)) if n > self.line => n, Some(Addr::Step(f, s)) => { let l = self.line + 1; if l <= f { f } else { f + (l - f).div_ceil(s) * s } } _ => continue }; stop = stop.min(n); }
            let leap = self.leap.as_mut().unwrap();
            if self.i.eof && self.i.pos >= self.i.buf.len() { return; }
            if stop == self.line + 1 { return; }
            // Nothing more to do or to say about this file.
            if stop == usize::MAX && leap.scan.is_none() && !leap.last && self.o.quiet && !(leap.count && !self.o.separate && self.i.at < self.i.files.len()) {
                self.i.buf.clear();
                self.i.pos = 0;
                if self.i.regular { unsafe { sys::lseek(self.i.fd, 0, 2) }; self.i.eof = true; } else { while self.fill() { self.i.buf.clear(); } }
                return;
            }
            let Some(mut end) = rt::memrchr(&self.i.buf[self.i.pos..], self.o.eol).map(|k| self.i.pos + k + 1) else { if !self.fill() { return; } continue };
            // Whether a line is the last isn't known before there's another.
            if leap.last { end = rt::memrchr(&self.i.buf[self.i.pos..end - 1], self.o.eol).map_or(self.i.pos, |k| self.i.pos + k + 1); }
            let from = self.i.pos;
            if end == from { if self.i.eof || self.i.buf.len() - from > 2 * CHUNK { return; } if leap.last { let n = self.i.buf.len(); if !self.fill() { return; } if self.i.buf.len() == n { return; } continue; } return; }
            let all = end;
            if stop != usize::MAX {
                // As many lines as there are before it.
                let mut left = stop - 1 - self.line;
                let mut at = from;
                while at < end { let e = (at + 4096).min(end); let n = rt::count(&self.i.buf[at..e], self.o.eol); if n >= left { break; } left -= n; at = e; }
                while at < end && left > 0 { at += memchr(&self.i.buf[at..end], self.o.eol).unwrap() + 1; left -= 1; }
                end = at;
            }
            if let Some(s) = &mut leap.scan { if end > from { if let Some((a, _)) = s.find(&self.i.buf[..end], from) { end = a; } } }
            if leap.count { self.line += rt::count(&self.i.buf[from..end], self.o.eol); }
            if !self.o.quiet && end > from {
                let d = &mut self.outs[0];
                d.ready(self.o.eol);
                if d.buf.is_empty() && end - from > CHUNK / 2 { d.buf.reserve(0); if let Err(e) = sys::write_all(d.fd, &self.i.buf[from..end]) { cli::die(4, &[b"couldn't write to output: ", &sys::strerr(e)]) } } else { d.put(&self.i.buf[from..end]); }
            }
            self.i.pos = end;
            if end < all { return; }
            // Everything here was passed over.
            if !self.fill() { return; }
        }
    }

    // ---- output ----
    fn print(&mut self, d: usize) { let eol = self.o.eol; self.outs[d].line(&self.space, self.ended, eol); }
    fn say(&mut self, t: &[u8]) { let eol = self.o.eol; let d = &mut self.outs[0]; d.ready(eol); d.put(t); }
    fn dest(&self, k: usize) -> usize { if self.edit.is_none() && self.s.files[k] == b"/dev/stdout" { 0 } else { k + 1 } }
    fn flush_later(&mut self) {
        for l in core::mem::take(&mut self.later) {
            match l {
                Later::Text(k) => { let Do::Append(t) = &self.s.cmds[k].act else { continue }; let eol = self.o.eol; let d = &mut self.outs[0]; d.ready(eol); d.put(t); }
                Later::Line(t, ended) => { let eol = self.o.eol; let d = &mut self.outs[0]; d.ready(eol); d.put(&t); if ended { d.put(&[eol]); } }
                Later::File(f) => { let mut t = vec![]; let ok = if f == b"/dev/stdin" { sys::read_all(0, &mut t).is_ok() } else { sys::read_file(&f).map(|v| t = v).is_ok() }; if ok && !t.is_empty() { self.say(&t); } }
            }
        }
        for k in 1..self.outs.len() { self.outs[k].flush(); }
    }
    /// What a shell command prints.
    fn shell(&mut self, c: &[u8]) -> Vec<u8> {
        for d in &mut self.outs { d.flush(); }
        let mut o = vec![];
        let mut p = [0i32; 2];
        unsafe {
            if sys::pipe2(p.as_mut_ptr(), 0) < 0 { return o; }
            let pid = sys::fork();
            if pid == 0 { sys::dup2(p[1], 1); sys::close(p[0]); sys::close(p[1]); let c = sys::cstr(c); sys::execve(b"/bin/sh\0".as_ptr(), [b"sh\0".as_ptr(), b"-c\0".as_ptr(), c.as_ptr(), core::ptr::null()].as_ptr(), rt::ENVP); sys::_exit(127); }
            sys::close(p[1]);
            let _ = sys::read_all(p[0], &mut o);
            sys::close(p[0]);
            sys::waitpid(pid, core::ptr::null_mut(), 0);
        }
        o
    }

    // ---- commands ----
    fn hits(&mut self, r: Option<usize>) -> bool {
        let Some(r) = r.or(self.used) else { cli::die(1, &[b"no previous regular expression"]) };
        self.used = Some(r);
        if let Some(p) = &self.plain[r] { return memmem(&self.space, p).is_some(); }
        self.s.res[r].find(&self.space, 0).is_some()
    }
    fn applies(&mut self, k: usize) -> bool {
        let c = &self.s.cmds[k];
        let Some(a) = &c.a else { return true };
        let l = self.line;
        if !c.on {
            let first = match a { Addr::Line(n) => *n == l, Addr::Step(f, s) => l >= *f && (l - f) % s == 0, Addr::Last => self.last(), Addr::Re(r) => { let r = *r; self.hits(r) } Addr::Zero => false };
            if !first { return false; }
            let c = &mut self.s.cmds[k];
            match c.to { None => {} Some(To::Line(n)) => { c.end = n; c.on = n > l; } Some(To::Plus(n)) => { c.end = l + n; c.on = n > 0; } Some(To::Multiple(m)) => { c.end = if m == 0 { l } else { l.div_ceil(m) * m }; c.on = c.end > l; } _ => c.on = true }
            return true;
        }
        let end = match c.to { Some(To::Line(_) | To::Plus(_) | To::Multiple(_)) => { let e = c.end; if l >= e { self.s.cmds[k].on = false; } return l <= e; } Some(To::Last) => self.last(), Some(To::Re(r)) => self.hits(r), None => true };
        if end { self.s.cmds[k].on = false; }
        true
    }
    fn cycle(&mut self) -> End {
        let eol = self.o.eol;
        let mut k = 0;
        while k < self.s.cmds.len() {
            let c = &self.s.cmds[k];
            let no = c.not;
            if c.a.is_some() && self.applies(k) == no { if let Do::Open(e) = self.s.cmds[k].act { k = e; } k += 1; continue; }
            match &self.s.cmds[k].act {
                Do::Open(_) | Do::Close | Do::Nothing => {}
                Do::Append(_) => self.later.push(Later::Text(k)),
                Do::Insert(t) => { let d = &mut self.outs[0]; d.ready(eol); d.put(t); }
                Do::Change(t) => { let c = &self.s.cmds[k]; if !c.on || c.not { let d = &mut self.outs[0]; d.ready(eol); d.put(t); } return End::Drop; }
                Do::Branch(t) => { k = *t; continue; }
                Do::Test(t) => if core::mem::take(&mut self.changed) { k = *t; continue; },
                Do::TestNot(t) => if !core::mem::take(&mut self.changed) { k = *t; continue; },
                Do::Delete => return End::Drop,
                Do::DeleteFirst => match memchr(&self.space, eol) { Some(n) => { self.space.drain(..n + 1); return End::Again; } None => return End::Drop },
                Do::Eval(c) => { let c = c.clone(); if c.is_empty() { let t = core::mem::take(&mut self.space); self.space = self.shell(&t); if self.space.last() == Some(&eol) { self.space.pop(); } } else { let t = self.shell(&c); self.say(&t); } }
                Do::Name => { let t = [self.i.name, b"\n"].concat(); self.say(&t); }
                Do::Get => { self.space.clear(); self.space.extend_from_slice(&self.hold); }
                Do::GetAdd => { self.space.push(eol); self.space.extend_from_slice(&self.hold); }
                Do::Hold => { self.hold.clear(); self.hold.extend_from_slice(&self.space); }
                Do::HoldAdd => { self.hold.push(eol); self.hold.extend_from_slice(&self.space); }
                Do::Swap => core::mem::swap(&mut self.space, &mut self.hold),
                Do::List(n) => { let w = n.unwrap_or(self.o.wrap); let t = list(&self.space, w); self.say(&t); }
                Do::Next => { if self.last() { if self.o.posix { return End::Drop; } return End::Done; } if !self.o.quiet { self.print(0); } self.flush_later(); if !self.next() { return End::Drop; } }
                Do::NextAdd => {
                    if self.last() { if self.o.posix { return End::Drop; } return End::Done; }
                    self.flush_later();
                    if !self.take() { return End::Drop; }
                    self.space.push(eol);
                    self.space.extend_from_slice(&self.spare);
                }
                Do::Print => self.print(0),
                Do::PrintFirst => { let n = memchr(&self.space, eol).unwrap_or(self.space.len()); self.outs[0].line(&self.space[..n], true, eol); }
                Do::Quit(n) => { let n = *n; if !self.o.quiet { self.print(0); } self.flush_later(); return End::Quit(n); }
                Do::QuitNow(n) => return End::Quit(*n),
                Do::Read(f) => self.later.push(Later::File(f.clone())),
                Do::ReadLine(i) => {
                    let i = *i;
                    let f = &self.s.inputs[i];
                    let x = self.ins[i].get_or_insert_with(|| { let mut t = vec![]; if f == b"/dev/stdin" { let _ = sys::read_all(0, &mut t); } else if let Ok(v) = sys::read_file(f) { t = v; } (t, 0) });
                    if x.1 < x.0.len() { let e = memchr(&x.0[x.1..], eol).map_or(x.0.len(), |k| x.1 + k); self.later.push(Later::Line(x.0[x.1..e].to_vec(), e < x.0.len())); x.1 = e + 1; }
                }
                Do::Subst(_) => self.subst(k),
                Do::Write(f) => { let d = self.dest(*f); self.print(d); }
                Do::WriteFirst(f) => { let d = self.dest(*f); let n = memchr(&self.space, eol).unwrap_or(self.space.len()); self.outs[d].line(&self.space[..n], true, eol); }
                Do::Map(m) => {
                    if let Some(b) = &m.bytes { for c in &mut self.space { *c = b[*c as usize]; } } else {
                        let utf8 = loc::cur(0).utf8;
                        let (mut o, mut i) = (Vec::with_capacity(self.space.len()), 0);
                        while i < self.space.len() { let (c, n) = decode(&self.space, i, utf8); match m.from.iter().position(|x| *x == c) { Some(p) => o.extend_from_slice(&m.to[p]), None => o.extend_from_slice(&self.space[i..i + n]) } i += n; }
                        self.space = o;
                    }
                }
                Do::Zap => self.space.clear(),
                Do::Number => { let t = format!("{}\n", self.line); self.say(t.as_bytes()); }
            }
            k += 1;
        }
        End::Done
    }
    fn subst(&mut self, k: usize) {
        let Do::Subst(s) = &self.s.cmds[k].act else { return };
        let Some(r) = s.re.or(self.used) else { cli::die(1, &[b"no previous regular expression"]) };
        self.used = Some(r);
        let t = &self.space;
        let re = &mut self.s.res[r];
        if s.groups > re.ngroup { cli::die(1, &[format!("invalid reference \\{} on 's' command's RHS", s.groups).as_bytes()]) }
        let out = &mut self.spare;
        out.clear();
        let (mut from, mut n, mut did, utf8) = (0, 0, false, loc::cur(0).utf8);
        // Where the text before the next match starts.
        let mut kept = 0;
        let mut after = None;
        while from <= t.len() {
            let caps;
            let (a, b) = if let (Some(p), 0) = (&self.plain[r], s.groups) { let Some(i) = memmem(&t[from..], p) else { break }; caps = None; (from + i, from + i + p.len()) }
                else if s.groups > 0 { caps = re.exec_at(t, from); match &caps { Some(c) => c[0].unwrap(), None => break } }
                else { caps = None; match re.find(t, from) { Some(m) => m, None => break } };
            // Nothing right after a match isn't another match.
            let empty = a == b && after == Some(a);
            after = Some(b);
            if !empty {
                n += 1;
                if n >= s.nth.max(1) {
                    out.extend_from_slice(&t[kept..a]);
                    match &s.fixed { Some(f) => out.extend_from_slice(f), None => fill(out, &s.parts, t, (a, b), caps.as_ref(), utf8) }
                    kept = b;
                    did = true;
                    if !s.global { break; }
                }
            }
            from = b;
            if a == b { if b >= t.len() { break; } from += decode(t, b, utf8).1; }
        }
        if !did { return; }
        out.extend_from_slice(&t[kept..]);
        self.changed = true;
        let (print, eval, file) = (s.print, s.eval, s.file);
        core::mem::swap(&mut self.space, &mut self.spare);
        if print == 1 && eval { self.print(0); }
        if eval { let c = core::mem::take(&mut self.space); self.space = self.shell(&c); if self.space.last() == Some(&self.o.eol) { self.space.pop(); } }
        if print > 0 && !(print == 1 && eval) { self.print(0); }
        if let Some(f) = file { let d = self.dest(f); self.print(d); }
    }
}
/// Appends a replacement with the groups filled in and the case changed.
fn fill(o: &mut Vec<u8>, parts: &[Part], t: &[u8], whole: (usize, usize), caps: Option<&bare::regex::Caps>, utf8: bool) {
    let (mut all, mut one) = (0u8, 0u8);
    for p in parts {
        let s = match p {
            Part::Text(s) => &s[..],
            Part::Group(0) => &t[whole.0..whole.1],
            Part::Group(n) => match caps.and_then(|c| c[*n]) { Some((a, b)) => &t[a..b], None => b"" },
            Part::Case(c) => { match c { b'l' | b'u' => one = *c, b'E' => (all, one) = (0, 0), _ => { all = *c; } } continue; }
        };
        if all == 0 && one == 0 { o.extend_from_slice(s); continue; }
        let mut i = 0;
        while i < s.len() {
            let (c, n) = decode(s, i, utf8);
            let how = if one != 0 { core::mem::take(&mut one) } else { all };
            if (0xDC80..0xDD00).contains(&c) || how == 0 { o.extend_from_slice(&s[i..i + n]); } else { let c = if matches!(how, b'u' | b'U') { loc::upper(c) } else { loc::lower(c) }; if utf8 { loc::push_utf8(o, c); } else { o.push(c as u8); } }
            i += n;
        }
    }
}
/// The l command: everything visible, in lines of at most w characters.
fn list(s: &[u8], w: usize) -> Vec<u8> {
    let (mut o, mut col) = (vec![], 0);
    for &c in s {
        let e: Vec<u8> = match c { b'\\' => b"\\\\".to_vec(), 7 => b"\\a".to_vec(), 8 => b"\\b".to_vec(), 12 => b"\\f".to_vec(), 10 => b"\\n".to_vec(), 13 => b"\\r".to_vec(), 9 => b"\\t".to_vec(), 11 => b"\\v".to_vec(), 32..=126 => vec![c], _ => format!("\\{:03o}", c).into_bytes() };
        if w > 1 && col + e.len() > w - 1 { o.extend(b"\\\n"); col = 0; }
        col += e.len();
        o.extend(e);
    }
    o.extend(b"$\n");
    o
}
