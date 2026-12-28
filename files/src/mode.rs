// chmod visits directories on the way in, chown and chgrp on the way out.
mod bits;
mod owner;

use crate::{about, die, named, prefix, say, usage1};
use alloc::collections::BTreeSet;
use bare::{cli::{self, Long, Options, Out}, prelude::*, quote::{quote, Style}, rt, sys::{self, Stat}};
use bits::Mode;
use owner::{Accounts, Outcome::*, Owner, Pair, ANY};

const CHANGES: Long = Long("changes", b'c' as u32, 0);
const DEREF: Long = Long("dereference", 256, 0);
const RECURSIVE: Long = Long("recursive", b'R' as u32, 0);
const NO_DEREF: Long = Long("no-dereference", b'h' as u32, 0);
const NO_PRESERVE: Long = Long("no-preserve-root", 257, 0);
const PRESERVE: Long = Long("preserve-root", 258, 0);
const QUIET: Long = Long("quiet", b'f' as u32, 0);
const SILENT: Long = Long("silent", b'f' as u32, 0);
const REFERENCE: Long = Long("reference", 259, 1);
const VERBOSE: Long = Long("verbose", b'v' as u32, 0);
const HELP: Long = Long("help", 260, 0);
const VERSION: Long = Long("version", 261, 0);
const MODE_OPTIONS: &[Long] = &[CHANGES, DEREF, RECURSIVE, NO_DEREF, NO_PRESERVE, PRESERVE, QUIET, REFERENCE, SILENT, VERBOSE, HELP, VERSION];
const OWNER_OPTIONS: &[Long] = &[RECURSIVE, CHANGES, DEREF, Long("from", 262, 1), NO_DEREF, NO_PRESERVE, PRESERVE, QUIET, SILENT, REFERENCE, VERBOSE, HELP, VERSION];
const MINUS: &[u8] = b"ugoa+rwxXst=,01234567";
const CWD: i32 = -100;
const NOFOLLOW: usize = 0x100;
const EMPTY: usize = 0x1000;
const PATH: i32 = 0o10000000;
const DIRECTORY: i32 = 0o200000;
const LINK: u32 = 0o120000;
const STALE: i32 = 116;
const DONE: u8 = 255;

fn help(tool: &[u8]) {
    let operand: &[u8] = match tool { b"chmod" => b"MODE", b"chgrp" => b"GROUP", _ => b"[USER][:[GROUP]]" };
    cli::write(&[b"Usage: ", tool, b" [OPTION]... {", operand, b" | --reference=FILE} FILE...\n"].concat());
    if tool == b"chmod" {
        cli::write(b"Set permissions with octal digits or changes like u+rw,g=u,o-rwx.\nWithout u, g, o or a, the umask applies. X means x for directories and executable files.\nBy default follow links given as operands and skip links below them (-H).\n");
    } else {
        if tool == b"chown" { cli::write(b"USER: also sets the login group. :GROUP changes only the group.\n"); }
        cli::write(b"Use names or numeric IDs. A leading + forces a number.\nFollow links by default, except with -R where -P changes the links themselves.\n      --from=[USER][:[GROUP]]  only change files with matching ownership\n");
    }
    cli::write(b"      --reference=FILE   copy attributes from FILE, following links\n  -R, --recursive        change whole directory trees\n  -H, -L, -P             traverse links given as operands, all links or none\n  -h, --no-dereference   change links themselves when supported\n      --dereference      change their targets (unsafe in untrusted trees)\n      --preserve-root    refuse to operate recursively on /\n      --no-preserve-root allow recursion on / (default)\n  -v, --verbose          report each file\n  -c, --changes          report only changes\n  -f, --quiet, --silent  suppress most diagnostics\n      --help, --version\n");
}
fn invalid(why: &[u8], arg: &[u8]) -> ! {
    let mut q = vec![];
    quote(arg, Style::Locale, &mut q);
    say(&[why, &q]);
    usage1()
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let tool = cli::base(args[0]);
    let chmod = match tool { b"chmod" => true, b"chgrp" | b"chown" => false, _ => die(127, &[b"unknown program name"]) };
    let mut links = if chmod { b'H' } else { b'P' };
    let (mut recursive, mut preserve, mut deref, mut reference) = (false, false, None, None);
    let (mut accounts, mut from) = (Accounts::default(), ANY);
    let mut report = Report { quiet: false, verbose: 0, bad: false, out: Out::new() };
    let mut minus = vec![];
    let mut cluster = vec![];
    let long = if chmod { MODE_OPTIONS } else { OWNER_OPTIONS };
    let mut opt = Options::new(args, b"", if chmod { MINUS } else { b"" }, long, usage1);
    while let Some((c, value)) = opt.next() {
        if chmod && c < 256 {
            if opt.fresh { cluster.clear(); cluster.push(b'-'); }
            cluster.push(c as u8);
        }
        match c {
            256 => deref = Some(true),
            257 => preserve = false,
            258 => preserve = true,
            259 => reference = value,
            260 => { help(tool); return 0; }
            261 => return about(),
            262 => from.update(accounts.parse(value.unwrap(), false, false).unwrap_or_else(|| cli::original(args)).ids),
            _ => match c as u8 {
                b'R' => recursive = true,
                b'H' | b'L' | b'P' => links = c as u8,
                b'h' => deref = Some(false),
                b'f' => report.quiet = true,
                b'v' | b'c' => report.verbose = c as u8,
                x if chmod && MINUS.contains(&x) => {
                    if !minus.is_empty() { minus.push(b','); }
                    minus.extend_from_slice(&cluster);
                    minus.extend_from_slice(value.unwrap_or_default());
                }
                _ => opt.invalid(c),
            }
        }
    }
    if recursive && links == b'P' && deref == Some(true) { die(1, &[b"-R --dereference requires either -H or -L"]); }
    if reference.is_some() && !minus.is_empty() { say(&[b"cannot combine mode and --reference options"]); usage1(); }
    let mut paths = &opt.free[..];
    if paths.is_empty() { say(&[b"missing operand"]); usage1(); }
    let arg = if reference.is_none() && minus.is_empty() {
        if paths.len() == 1 { invalid(b"missing operand after ", paths[0]); }
        let a = paths[0];
        paths = &paths[1..];
        a
    } else { &minus };

    if !chmod {
        if !recursive { links = b'P'; }
        deref.get_or_insert(!recursive || links != b'P');
        // With -h and logical traversal the filter can test a different inode than the one modified.
        if from != ANY && deref == Some(false) && links != b'P' { cli::original(args); }
    } else {
        // GNU's nonrecursive -P can use the link's bits to chmod the target.
        if !recursive && links == b'P' && deref.is_none() { cli::original(args); }
        if recursive || deref == Some(false) {
            // Probe fchmodat2 with an invalid descriptor before changing anything.
            if unsafe { rt::call(452, usize::MAX, b"\0".as_ptr() as usize, 0, NOFOLLOW | EMPTY, 0, 0) } != -9 { cli::original(args); }
        }
    }
    let group = tool == b"chgrp";
    let change = if let Some(path) = reference {
        let s = sys::stat_at(CWD, &sys::cstr(path), true).unwrap_or_else(|e| die(1, &[b"failed to get attributes of ", &named(path), b": ", &sys::strerr(e)]));
        if chmod { Change::Mode(Mode::number(s.mode, true)) }
        else { Change::Owner(Owner::reference(&s, group, report.verbose != 0)) }
    } else if chmod {
        Change::Mode(Mode::parse(arg, !minus.is_empty()).unwrap_or_else(|| invalid(b"invalid mode: ", arg)))
    } else {
        Change::Owner(accounts.parse(arg, group, report.verbose != 0).unwrap_or_else(|| cli::original(args)))
    };
    let root = if recursive && preserve {
        let s = sys::stat_at(CWD, b"/\0", true).unwrap_or_else(|e| die(1, &[b"failed to get attributes of '/': ", &sys::strerr(e)]));
        Some(id(&s))
    } else { None };
    let mut run = Run { recursive, links, deref, root, from, last_match: false, change, report, ancestors: BTreeSet::new() };
    for p in paths { run.walk(p); }
    run.report.out.flush();
    run.report.bad as i32
}

struct Report { quiet: bool, verbose: u8, bad: bool, out: Out }
impl Report {
    fn all(&self) -> bool { self.verbose == b'v' }
    fn skip_link(&mut self, path: &[u8]) {
        if self.all() { self.line(&[b"neither symbolic link ", &named(path), b" nor referent has been changed"]); }
    }
    fn line(&mut self, parts: &[&[u8]]) {
        for part in parts { self.out.buf.extend_from_slice(part); }
        self.out.put(b"\n");
    }
    fn error(&mut self, action: &[u8], path: &[u8], errno: i32) {
        self.bad = true;
        self.diagnose(action, path, errno);
    }
    fn diagnose(&mut self, action: &[u8], path: &[u8], errno: i32) {
        if !self.quiet {
            self.out.flush();
            if action.is_empty() { say(&[&prefix(path), b": ", &sys::strerr(errno)]); }
            else if errno == 0 { say(&[action, &named(path)]); }
            else { say(&[action, &named(path), b": ", &sys::strerr(errno)]); }
        }
    }
}

type Id = (u64, u64);
fn id(s: &Stat) -> Id { (s.dev, s.ino) }
struct Fd(i32);
impl Drop for Fd { fn drop(&mut self) { unsafe { sys::close(self.0); } } }
#[derive(Clone, Copy)]
struct File<'a> { fd: i32, name: &'a [u8], path: &'a [u8], flags: usize }
impl File<'_> {
    fn pinned(self, fd: &Fd) -> Self { Self { fd: fd.0, name: b"\0", flags: self.flags | EMPTY, ..self } }
    fn stat(&self) -> Result<Stat, i32> {
        if self.flags & EMPTY != 0 { sys::do_fstat(self.fd).ok_or_else(sys::errno) }
        else { sys::stat_at(self.fd, self.name, self.flags == 0) }
    }
    fn open(&self, flags: i32) -> Result<Fd, i32> {
        let flags = flags | sys::O_CLOEXEC | if self.flags & NOFOLLOW != 0 { 0o400000 } else { 0 };
        let r = unsafe { rt::call(257, self.fd as usize, self.name.as_ptr() as usize, flags as usize, 0, 0, 0) }; // openat
        if r < 0 { Err(-r as i32) } else { Ok(Fd(r as i32)) }
    }
    fn checked(&self, flags: i32, expected: Id) -> Result<Fd, i32> {
        let fd = self.open(flags)?;
        let actual = sys::do_fstat(fd.0).ok_or_else(sys::errno)?;
        if id(&actual) != expected { return Err(STALE); }
        Ok(fd)
    }
}
struct Dir { fd: Option<Fd>, link: Option<Id>, info: Stat, len: usize, list: Vec<u8>, at: usize, error: i32 }
fn dots(name: &[u8]) -> bool { matches!(name, b".\0" | b"..\0") }
impl Dir {
    fn next(&mut self) -> Option<(u8, &[u8], isize)> {
        while self.at < self.list.len() {
            let e = &self.list[self.at..];
            self.at += u16::from_le_bytes([e[16], e[17]]) as usize;
            let (_, kind, name) = sys::entries(e).next()?;
            if kind == DONE {
                let r = isize::from_ne_bytes(e[8..16].try_into().unwrap());
                if r != 0 { return Some((kind, name, r)); }
            } else if !dots(name) { return Some((kind, name, 0)); }
        }
        None
    }
}

enum Change { Mode(Mode), Owner(Owner) }
struct Run {
    recursive: bool, links: u8, deref: Option<bool>, root: Option<Id>, from: Pair, last_match: bool, change: Change, report: Report,
    ancestors: BTreeSet<Id>,
}
impl Run {
    fn failed(&mut self, action: &[u8], path: &[u8], errno: i32) {
        self.report.error(action, path, errno);
        if self.report.all() {
            match &mut self.change {
                Change::Mode(_) => self.report.line(&[&named(path), b" could not be accessed"]),
                Change::Owner(o) => o.describe(&mut self.report, path, None, Failed),
            }
        }
    }
    fn protected(&mut self, s: &Stat, path: &[u8]) -> bool {
        if self.root != Some(id(s)) { return false; }
        say(&[b"it is dangerous to operate recursively on ", &named(path), if path == b"/" { b"" } else { b" (same as '/')" }]);
        say(&[b"use --no-preserve-root to override this failsafe"]);
        self.report.bad = true;
        true
    }
    fn apply(&mut self, mut file: File, s: &Stat) {
        let original = file;
        let pinned;
        let checked;
        if !self.from.matches(s) {
            if let Change::Owner(o) = &mut self.change { o.describe(&mut self.report, file.path, Some(s.into()), Retained); }
            return;
        }
        // Test and change the same object. O_PATH also works for devices, FIFOs and unreadable files.
        let directory = s.mode & sys::S_IFMT == sys::S_IFDIR;
        let guard = self.root.is_some() && (directory || file.flags & NOFOLLOW == 0);
        let old = if (self.from != ANY || guard) && (directory || file.flags & EMPTY == 0) {
            if file.flags & EMPTY == 0 {
                pinned = match file.open(PATH) {
                    Ok(fd) => fd,
                    Err(e) => return self.failed(b"cannot access ", file.path, e),
                };
                file = file.pinned(&pinned);
            }
            checked = match file.stat() {
                Ok(info) => info,
                Err(e) => return self.failed(b"cannot access ", file.path, e),
            };
            if self.protected(&checked, file.path) { return; }
            if id(&checked) != id(s) && (self.from != ANY || checked.mode & sys::S_IFMT != LINK) { return self.failed(b"cannot access ", file.path, STALE); }
            &checked
        } else { s };
        match &mut self.change {
            Change::Mode(m) => m.change(file, original, old.mode, &mut self.report),
            Change::Owner(o) if !self.from.matches(old) => {
                // Another path through the tree may already have made this change.
                let (before, outcome) = if o.ids.matches(old) && !o.ids.matches(s) { (s, Changed) } else { (old, Retained) };
                o.describe(&mut self.report, file.path, Some(before.into()), outcome);
            }
            Change::Owner(o) => o.change(file, Some(s), &mut self.report),
        }
    }
    /// Pin each filtered leaf before testing its owner. Leave unusual entries in the serial walk.
    fn batch(&mut self, fd: i32, list: &mut [u8]) {
        if self.from == ANY || self.links != b'P' || self.report.verbose != 0 || list.len() < 24 * 768 { return; }
        let Change::Owner(owner) = &self.change else { return; };
        let (from, dest) = (self.from, owner.ids);
        let mut jobs = Vec::with_capacity(list.len() / 32);
        let mut rest = list;
        while !rest.is_empty() {
            let len = u16::from_ne_bytes([rest[16], rest[17]]) as usize;
            let (entry, tail) = rest.split_at_mut(len);
            if entry[18] == 8 { jobs.push(entry); }
            rest = tail;
        }
        if jobs.len() < 768 { return; }
        let mut limit = [0; 2];
        if unsafe { sys::getrlimit(7, &mut limit) } != 0 || limit[0] < 64 { return; }
        let precheck = sys::stat_at(fd, &jobs[0][19..], false).is_ok_and(|s| !from.matches(&s));
        let min = (jobs.len() / 4).max(384);
        bare::thread::each(&mut jobs, min, &|e| {
            let file = File { fd, name: &e[19..], path: b"", flags: NOFOLLOW };
            if precheck && sys::stat_at(fd, file.name, false).is_ok_and(|s| s.mode & sys::S_IFMT == sys::S_IFREG && !from.matches(&s)) {
                e[8..16].fill(0);
                e[18] = DONE;
                return;
            }
            let Ok(pin) = file.open(PATH) else { return; };
            let mut s: Stat = unsafe { core::mem::zeroed() };
            if unsafe { rt::call(5, pin.0 as usize, &mut s as *mut _ as usize, 0, 0, 0, 0) } != 0 || s.mode & sys::S_IFMT != sys::S_IFREG || s.nlink != 1 { return; }
            // A kernel directory entry has a spare seek cookie. Preserve failures in directory order.
            let r = if from.matches(&s) { dest.set(file.pinned(&pin)) } else { 0 };
            e[8..16].copy_from_slice(&r.to_ne_bytes());
            e[18] = DONE;
        });
    }
    fn visit(&mut self, fd: i32, name: &[u8], path: &[u8], kind: u8) -> Option<Dir> {
        let inspect = self.links == b'L' || self.links == b'H' && fd == CWD;
        let follow = self.deref.unwrap_or(inspect);
        let file = File { fd, name, path, flags: if follow { 0 } else { NOFOLLOW } };
        let leaf = kind != 0 && kind != 4 && (!inspect || kind != 10); // DT_UNKNOWN, DT_DIR, DT_LNK
        let mut lookup = File { flags: if inspect { 0 } else { NOFOLLOW }, ..file };
        let pinned;
        if leaf && (!follow || inspect) {
            // Adjacent files often share an owner. After a miss, stat before paying to pin the next candidate.
            if self.last_match {
                pinned = match file.open(PATH) {
                    Ok(fd) => fd,
                    Err(e) => { self.failed(b"cannot access ", path, e); return None; }
                };
                lookup = file.pinned(&pinned);
            } else if self.from == ANY && !follow && self.report.verbose == 0 {
                if let Change::Owner(o) = &mut self.change {
                    o.change(file, None, &mut self.report);
                    return None;
                }
            }
        }
        let info = match lookup.stat() {
            Err(sys::ENOENT) if inspect => match sys::stat_at(fd, name, false) {
                Ok(s) if s.mode & sys::S_IFMT == LINK => s,
                _ => { self.failed(b"cannot access ", path, sys::ENOENT); return None; }
            }
            Err(e) => { self.failed(b"cannot access ", path, e); return None; }
            Ok(s) => s,
        };
        let descend = self.recursive && info.mode & sys::S_IFMT == sys::S_IFDIR;
        let s = if follow && info.mode & sys::S_IFMT == LINK {
            match &mut self.change {
                Change::Owner(o) => o.target(file, &mut self.report)?,
                Change::Mode(_) if inspect => { self.failed(b"cannot operate on dangling symlink ", path, 0); return None; }
                Change::Mode(_) => match file.stat() {
                    Ok(s) => s,
                    Err(e) => { self.failed(b"cannot dereference ", path, e); return None; }
                }
            }
        } else { info };
        if self.from != ANY { self.last_match = self.from.matches(&s); }
        if self.protected(&s, path) { return None; }
        if !descend || self.ancestors.contains(&id(&s)) {
            self.apply(if lookup.flags & EMPTY != 0 { lookup } else { file }, &s);
            return None;
        }
        if matches!(self.change, Change::Mode(_)) { self.apply(file, &s); }
        // In physical walks even a newly substituted link must not be followed.
        let dir = File { flags: if inspect { 0 } else { NOFOLLOW }, ..file };
        let fd = match dir.checked(DIRECTORY | 0o4400, id(&s)) { // O_NONBLOCK | O_NOCTTY
            Ok(fd) => fd,
            Err(e) => { self.failed(b"cannot read directory ", path, e); return None; }
        };
        let link = if inspect && !follow && matches!(self.change, Change::Owner(_)) {
            match file.stat() {
                Ok(st) if st.mode & sys::S_IFMT == LINK => Some(id(&st)),
                Ok(st) if id(&st) == id(&s) => None,
                other => { self.failed(b"cannot access ", path, other.err().unwrap_or(STALE)); return None; }
            }
        } else { None };
        let (mut list, error) = match sys::list(fd.0) {
            // readdir treats ENOENT on a deleted directory as end of file.
            Ok(list) | Err((list, sys::ENOENT)) => (list, 0),
            Err((list, e)) if sys::entries(&list).any(|(_, _, name)| !dots(name)) => (list, e),
            Err((_, e)) => { self.failed(b"cannot read directory ", path, e); return None; }
        };
        if list.len() > 24 * 10002 { sys::by_inode(fd.0, &mut list); }
        list.shrink_to_fit();
        self.batch(fd.0, &mut list);
        self.ancestors.insert(id(&s));
        Some(Dir { fd: Some(fd), link, info: s, len: path.len(), list, at: 0, error })
    }
    fn walk(&mut self, arg: &[u8]) {
        let mut path = arg.to_vec();
        if path.len() > 2 { while path.ends_with(b"//") { path.pop(); } }
        let Some(dir) = self.visit(CWD, &sys::cstr(&path), &path, 0) else { return };
        let mut stack = vec![dir];
        let mut limit = [64; 2];
        unsafe { sys::getrlimit(7, &mut limit); } // RLIMIT_NOFILE
        let keep = limit[0].saturating_sub(6).clamp(1, 32) as usize;
        while let Some(dir) = stack.last_mut() {
            path.truncate(dir.len);
            let fd = dir.fd.as_ref().unwrap().0;
            if let Some((kind, name, result)) = dir.next() {
                if !path.ends_with(b"/") { path.push(b'/'); }
                path.extend_from_slice(&name[..name.len()-1]);
                if kind == DONE {
                    if let Change::Owner(o) = &mut self.change { o.finish(&path, NOFOLLOW, None, result, &mut self.report); }
                    continue;
                }
                // -L resolves the complete path, including the kernel's limit on symlink hops.
                let child = if self.links == b'L' { self.visit(CWD, &sys::cstr(&path), &path, kind) }
                    else { self.visit(fd, name, &path, kind) };
                if let Some(d) = child {
                    stack.push(d);
                    let n = stack.len();
                    if n > keep { stack[n - keep - 1].fd = None; }
                }
            } else {
                let dir = stack.pop().unwrap();
                if let Some(parent) = stack.last_mut().filter(|p| p.fd.is_none()) {
                    let path = &path[..parent.len];
                    let up = if self.links == b'L' { File { fd: CWD, name: &sys::cstr(path), path, flags: 0 } }
                        else { File { fd, name: b"..\0", path, flags: NOFOLLOW } };
                    match up.checked(PATH | DIRECTORY, id(&parent.info)) {
                        Ok(fd) => parent.fd = Some(fd),
                        Err(e) => { self.failed(b"cannot access ", up.path, e); self.ancestors.clear(); return; }
                    }
                }
                self.ancestors.remove(&id(&dir.info));
                if dir.error != 0 { self.failed(b"", &path, dir.error); }
                else if matches!(self.change, Change::Owner(_)) {
                    // -h with -H or -L traverses the target but changes the link.
                    let link;
                    let fd = if let Some(expected) = dir.link {
                        let file = File { fd: CWD, name: &sys::cstr(&path), path: &path, flags: NOFOLLOW };
                        link = match file.checked(PATH, expected) {
                            Ok(fd) => fd,
                            Err(e) => { self.failed(b"cannot access ", &path, e); continue; }
                        };
                        link.0
                    } else { fd };
                    self.apply(File { fd, name: b"\0", path: &path, flags: EMPTY }, &dir.info);
                }
            }
        }
    }
}
