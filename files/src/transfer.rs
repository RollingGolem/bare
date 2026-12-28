// cp, mv and install. Only option parsing and inspection can hand a call to GNU.
use crate::{Backup, die, named, say, usage1};
use alloc::collections::{BTreeMap, BTreeSet};
use bare::{cli, prelude::*, rt, sys::{self, Stat, S_IFDIR as DIR, S_IFREG as REG}};

macro_rules! call {
    ($n:expr, $a:expr) => { call!($n, $a, 0) };
    ($n:expr, $a:expr, $b:expr) => { call!($n, $a, $b, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr) => { call!($n, $a, $b, $c, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr, $d:expr) => { call!($n, $a, $b, $c, $d, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr, $d:expr, $e:expr) => { call!($n, $a, $b, $c, $d, $e, 0) };
    ($n:expr, $a:expr, $b:expr, $c:expr, $d:expr, $e:expr, $f:expr) => {
        unsafe { rt::call($n, $a as usize, $b as usize, $c as usize, $d as usize, $e as usize, $f as usize) }
    };
}
mod args;
mod attrs;
mod backup;
mod data;
mod dirs;
mod file;
mod fs;
use args::*;
use fs::*;

type Done = Result<(), ()>;
fn fail<T>(m: &[&[u8]]) -> Result<T, ()> { say(m); Err(()) }
struct Run {
    f: Flags, mask: u32, out: cli::Out, label: Vec<u8>, rules: attrs::Policy,
    ancestors: BTreeSet<Id>, root: Option<(Id, u64)>, links: BTreeMap<Id, (Vec<u8>, Id)>,
    sources: BTreeSet<(Id, Id, Vec<u8>)>, written: BTreeSet<(Id, Vec<u8>)>,
    many: bool, tty: bool, parent_new: bool,
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let tool = match cli::base(args[0]) { b"cp" => Tool::Cp, b"mv" => Tool::Mv, b"install" => Tool::Install, _ => return 127 };
    if privileged() || rt::getenv(b"POSIXLY_CORRECT").is_some() || (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) < 0 }) { cli::original(args); }
    let (mut f, mut files, mode) = parse(args, tool);
    let mut target = Path::new(if f.dirs { b"" } else { f.target.unwrap_or_else(|| files.pop().unwrap()) });
    let mut dir = None;
    let mut into = false;
    if !f.dirs && !f.direct {
        match target.open_dir() {
            Ok(fd) => { dir = Some(fd); into = true; }
            Err(2) if f.target.is_some() && f.leading => into = true,
            Err(e) if f.target.is_some() || files.len() > 1 => {
                target.err(if f.target.is_none() { b"target" } else if f.install { b"failed to access" } else { b"target directory" }, e);
                return 1;
            }
            _ => {}
        }
    }
    if let Some(s) = mode {
        (f.mode, f.mode_bits) = install_mode(s, f.dirs).unwrap_or_else(|| die(1, &[b"invalid mode ", &cli::quote(s)]));
        if f.mode & 0o6000 != 0 || f.compare && f.mode > 0o777 { cli::original(args); }
    }
    if f.invalid_backup {
        if !f.exchange && !into && matches!(target.stat(false), Err(2)) { cli::original(args); }
        say(&[b"cannot combine --backup with --exchange, -n, or --update=none-fail"]);
        usage1();
    }
    if f.parents && !into { say(&[b"with --parents, the destination must be a directory"]); usage1(); }
    if f.strip_slashes && !into {
        if !f.mv { f.strip_slashes = false; }
        else if f.direct { target = Path::new(trim(target.name())); }
        else if files[0].ends_with(b"/") || target.name().ends_with(b"/") { cli::original(args); }
    }
    let tty = f.mv && !f.force && unsafe { sys::isatty(0) } != 0;
    if !f.dirs {
        // install looks up absolute file names in the system's SELinux policy.
        if f.install && target.name().starts_with(b"/") && crate::stat::fs::selinux() { cli::original(args); }
        if f.has(CONTEXT) && !crate::stat::fs::selinux() { f.keep &= !CONTEXT; }
        let mut seen = BTreeSet::new();
        let mut outputs = BTreeMap::new();
        let mut backups = vec![];
        let mut mount = None;
        let check_links = f.mv && f.update == Update::Older || f.backup != Backup::Off;
        for &p in &files {
            let a = Path::new(f.source(p));
            let b = destination(&f, &target, &a, into, dir.as_ref());
            if !supported(&f, &a, &b, &mut mount) { cli::original(args); }
            if files.len() == 1 || !(check_links || f.recurse) { continue; }
            let Ok(s) = a.stat(f.follows(true)) else { continue };
            if check_links && !seen.insert(id(&s)) { cli::original(args); }
            if matches!(f.backup, Backup::Simple | Backup::Existing) {
                if let Ok(v) = b.suffix(f.suffix).stat(true) { backups.push(id(&v)); }
            }
            // Merging two trees can write through a symlink just created by the first.
            if f.recurse && isdir(&s) && !f.remove && f.backup == Backup::Off {
                let k = leaf(f.source(p));
                if f.parents || matches!(k, b"." | b"..") || outputs.insert(k, id(&s)).is_some_and(|v| v != id(&s)) { cli::original(args); }
            }
        }
        if backups.iter().any(|v| seen.contains(v)) { cli::original(args); }
    }
    let rules = if f.has(XATTR) { attrs::policy().unwrap_or_else(|| cli::original(args)) } else { vec![] };
    let mask = if f.install { unsafe { sys::umask(0) } }
        else if f.recurse || f.parents || f.has(OWNER | XATTR) || f.no_mode {
            unsafe { let mask = sys::umask(0); sys::umask(mask); mask }
        } else { 0 };
    let mut run = Run { f, mask, tty, rules, out: cli::Out::new(), label: vec![], ancestors: BTreeSet::new(), root: None,
        links: BTreeMap::new(), sources: BTreeSet::new(), written: BTreeSet::new(), many: files.len() > 1, parent_new: false };
    let mut failed = false;
    if run.f.dirs {
        for p in files { failed |= run.install_dirs(p, true).is_err(); }
    } else {
        if run.f.leading && dir.is_none() {
            let p = if into { trim(target.name()) } else { parent(target.name()) };
            match run.install_dirs(p, false) {
                Ok(fd) if into => dir = Some(fd),
                Ok(_) => {}
                Err(()) => { run.out.flush(); return 1; }
            }
        }
        for p in files {
            let a = Path::new(run.f.source(p));
            let b = destination(&run.f, &target, &a, into, dir.as_ref());
            run.root = None;
            let r = if run.f.parents { run.parents(&a, &target, dir.as_ref().unwrap().0) } else { run.transfer(&a, &b, None) };
            failed |= r.is_err();
        }
    }
    run.out.flush();
    failed as i32
}

fn destination(f: &Flags, target: &Path, a: &Path, into: bool, dir: Option<&Fd>) -> Path {
    if !into { return target.clone(); }
    let mut name = if f.parents { relative(trim(a.name())) } else { leaf(a.name()) };
    if !f.mv && !f.parents && name == b".." { name = b"."; }
    target.child(dir.map_or(CWD, |d| d.0), name)
}

/// No reads from operands or stdin and no output until all sources have passed inspection.
fn supported(f: &Flags, src: &Path, dst: &Path, mount: &mut Option<Id>) -> bool {
    if f.parents && (src.name().split(|c| *c == b'/').any(|v| v == b"..")
        || !matches!(dst.parent().beneath(), Ok(_) | Err(2 | 20))) { return false; }
    if dst.name().is_empty() || trim(src.name()) == b"/" || f.mv && leaf(src.name()) == b".." { return false; }
    if f.mv && [src, dst].iter().any(|p| p.name().ends_with(b"/") && Path::new(trim(p.name())).stat(false).is_ok_and(|v| kind(&v) == SYM)) { return false; }
    if f.backup != Backup::Off && leaf(dst.name()).len() + f.suffix.len().max(5) > 255 { return false; }
    if f.mv && (!f.no_copy || f.backup != Backup::Off) && !f.exchange {
        let Some(m) = src.mount(false) else { return src.stat(false).is_err() };
        if mount.is_none() { *mount = dst.parent().mount(true); }
        if !mount.map_or_else(|| dst.parent().stat(true).is_err(), |v| v == m) { return false; }
    }
    if f.mv && f.backup == Backup::Off { return true; }
    let Ok(s) = src.stat(f.follows(true)) else { return true };
    if f.backup != Backup::Off && !backup::safe(f, src, &s, dst) { return false; }
    if f.mv { return true; }
    if f.has(MODE) && (f.attrs_only || !f.has(OWNER)) && (kind(&s) == REG && s.mode & 0o6000 != 0 || isdir(&s) && f.recurse) { return false; }
    if !copyable(f, &s) { return false; }
    if isdir(&s) && f.recurse {
        let mut stack = [0; 2];
        if unsafe { sys::getrlimit(3, &mut stack) } != 0 || stack[0] < 8 << 20 { return false; }
        // A destination inside the source would turn into a new source during traversal.
        let Some(a) = src.resolved() else { return false };
        if a.name() == b"/" { return false; }
        let parent = if f.parents { dst.name().strip_suffix(dst.rel()).unwrap() } else { parent(dst.name()) };
        if let Some(p) = Path::new(parent).resolved() {
            if p.name().strip_prefix(a.name()).is_some_and(|v| v.is_empty() || v.starts_with(b"/")) { return false; }
        }
    }
    let dest = dst.stat(true);
    if matches!(dest, Err(40)) && f.force && (f.ask || f.update != Update::All) { return false; }
    let unlink = f.remove || f.backup != Backup::Off || f.has(LINKS) && dest.as_ref().is_ok_and(|d| d.nlink > 1);
    if unlink && kind(&s) == REG && unsafe { sys::faccessat(src.dir, src.ptr(), 4, 0x200) } != 0 && dst.stat(false).is_ok() { return false; }
    if f.symbolic && !src.name().starts_with(b"/") && (unlink || !f.follows(true) || f.recurse) && dst.stat(false).is_ok()
        && (isdir(&s) || !dst.in_cwd()) { return false; }
    if let Ok(d) = dest {
        if !matches!(kind(&d), REG | DIR) { return false; }
        if f.has(OWNER | MODE | XATTR) && d.uid != unsafe { sys::geteuid() } { return false; }
        if (f.remove || f.backup != Backup::Off) && id(&s) == id(&d) {
            let same = src.same_name(dst);
            if same && [src, dst].iter().any(|p| p.parent().stat(false).is_ok_and(|v| kind(&v) == SYM)) { return false; }
            if src.stat(false).is_ok_and(|v| kind(&v) == SYM) && (same || dst.stat(false).is_ok_and(|v| kind(&v) == SYM)) { return false; }
        }
        if f.backup != Backup::Off && (isdir(&s) && (id(&s) == id(&d) || matches!(leaf(src.name()), b"." | b".."))
            || kind(&s) == SYM && src.stat(true).is_ok_and(|v| id(&v) == id(&d)) && dst.stat(false).is_ok_and(|v| kind(&v) != SYM)) { return false; }
    }
    true
}
fn null_file(s: &Stat) -> bool { kind(s) == 0o020000 && s.rdev == 0x103 }
fn copyable(f: &Flags, s: &Stat) -> bool {
    f.hard || f.symbolic || matches!(kind(s), REG | DIR | SYM)
        || if f.recurse { matches!(kind(s), sys::S_IFIFO | 0o020000 | 0o060000 | 0o140000) } else { null_file(s) }
}

impl Run {
    fn skipped(&mut self, dst: &Path) {
        if self.f.debug { self.out.put(&[b"skipped ", &dst.q()[..], b"\n"].concat()); }
    }
    fn show(&mut self, a: &Path, b: &Path, saved: Option<&Path>) {
        if !self.f.verbose { return; }
        if self.f.mv { self.out.put(if self.f.exchange { b"exchanged " } else { b"renamed " }); }
        self.out.put(&a.q());
        self.out.put(if self.f.exchange { b" <-> " } else { b" -> " });
        self.out.put(&b.q());
        if let Some(s) = saved { self.out.put(b" (backup: "); self.out.put(&s.q()); self.out.put(b")"); }
        self.out.put(b"\n");
    }
    fn prompt(&mut self, dst: &Path, d: &Stat) -> bool {
        if !(self.f.ask || self.tty) { return true; }
        let writable = kind(d) == SYM || dst.writable();
        if writable && !self.f.ask { return true; }
        self.out.flush();
        let mut line = [cli::base(cli::name()), b": "].concat();
        let q = dst.q();
        if writable { line.extend(b"overwrite "); line.extend(&q); }
        else {
            let mut p = vec![];
            sys::perms(d.mode, true, &mut p);
            let oct = format!("{:04o}", d.mode & 0o7777);
            if self.f.mv || self.f.remove || self.f.force {
                line.extend([b"replace ", &q[..], b", overriding mode ", oct.as_bytes(), b" (", &p[1..], b")"].concat());
            } else {
                line.extend([b"unwritable ", &q[..], b" (mode ", oct.as_bytes(), b", ", &p[1..], b"); try anyway"].concat());
            }
        }
        line.extend(b"? ");
        let _ = sys::write_all(2, &line);
        let (mut byte, mut first) = (0, None);
        while crate::read(0, &mut byte, 1) == 1 && byte != b'\n' { first.get_or_insert(byte); }
        matches!(first, Some(b'y' | b'Y'))
    }

    fn transfer(&mut self, src: &Path, dst: &Path, fresh: Option<(u64, u8)>) -> Done {
        if src.name().len() >= 4096 { return Err(src.err(b"cannot stat", 36)); }
        if self.f.mv && !self.f.exchange && src.rename(dst, NOREPLACE).is_ok() {
            if self.many && self.f.backup != Backup::Numbered {
                self.written.insert(((0, 0), leaf(dst.name()).to_vec()));
            }
            self.show(src, dst, None);
            return Ok(());
        }
        let top = self.ancestors.is_empty();
        let follow = self.f.follows(top);
        // In a new directory, a regular entry needs only the open descriptor's stat.
        if let Some((ino, 8)) = fresh {
            if !self.f.hard && !self.f.symbolic {
                if let Ok(fd) = src.open(NONBLOCK | NOFOLLOW, 0) {
                    let s = fd.stat().map_err(|e| src.err(b"cannot stat", e))?;
                    if s.ino == ino && kind(&s) == REG { return self.file(src, dst, &s, None, None, Some(fd)); }
                }
            }
        }
        let s = match src.stat(follow) {
            Ok(s) => s,
            Err(20) if self.f.mv && src.name().ends_with(b"/") && matches!(self.f.update, Update::Skip | Update::Fail) && dst.stat(false).is_ok() => {
                if self.f.update == Update::Fail { return fail(&[b"not replacing ", &dst.q()]); }
                self.skipped(dst);
                return Ok(());
            }
            Err(e) => return Err(src.err(b"cannot stat", e)),
        };
        let dir = isdir(&s);
        if dir && !self.f.mv && !self.f.recurse {
            return fail(&[if self.f.install { b"omitting directory " } else { b"-r not specified; omitting directory " }, &src.q()]);
        }
        let backup = self.f.backup != Backup::Off && !matches!(leaf(src.name()), b"." | b"..");
        if top && backup && self.f.force && !self.f.mv && dst.dir == CWD && src.name() == dst.name() && src.stat(true).is_ok_and(|v| kind(&v) == REG) {
            let (b, _) = self.backup_name(dst);
            let old = core::mem::take(&mut self.f.backup);
            let r = self.transfer(src, &b, None);
            self.f.backup = old;
            return r;
        }
        if top && self.many && !dir && !self.f.mv && !self.f.install && !backup {
            if let Ok(parent) = src.parent().stat(false) {
                if !self.sources.insert((id(&s), id(&parent), leaf(src.name()).to_vec())) {
                    say(&[b"warning: source file ", &src.q(), b" specified more than once"]);
                    return Ok(());
                }
            }
        }
        let key = if top && self.many && self.f.backup != Backup::Numbered && !self.f.exchange {
            let parent = if self.f.parents { id(&dst.parent().stat(true).map_err(|e| dst.err(b"cannot stat", e))?) } else { (0, 0) };
            Some((parent, leaf(dst.name()).to_vec()))
        } else { None };
        let links = self.f.hard || self.f.symbolic;
        if !self.f.mv && !copyable(&self.f, &s) { return Err(dst.err(b"cannot create special file", 1)); }
        let through = !self.f.mv && !self.f.remove && !backup && !links && (kind(&s) == REG || !self.f.recurse && null_file(&s));
        let mut dest = match if fresh.is_some() { Err(2) } else { dst.stat(through) } {
            Ok(d) => Some(d),
            Err(2) => None,
            Err(20) if self.f.mv && !self.f.exchange && dst.name().ends_with(b"/") && matches!(self.f.update, Update::Skip | Update::Fail) => {
                if self.f.update == Update::Fail { return fail(&[b"not replacing ", &dst.q()]); }
                self.skipped(dst);
                return Ok(());
            }
            Err(40) if through && self.f.force => Some(dst.stat(false).map_err(|e| dst.err(b"cannot stat", e))?),
            Err(e) => return Err(dst.err(b"cannot stat", e)),
        };
        if let Some(d) = &dest {
            if self.f.compare {
                if let Some(out) = data::equal(src, dst, &s, d, &self.f) {
                    if self.f.has(TIMES) { out.times(&s).map_err(|e| dst.err(b"cannot set timestamps for", e))?; }
                    return self.install_mode(dst, &out);
                }
            }
            if !dir || self.f.mv {
                match self.f.update {
                    Update::Skip => { self.skipped(dst); return Ok(()); }
                    Update::Fail => return fail(&[b"not replacing ", &dst.q()]),
                    _ => {}
                }
            }
            let same = id(&s) == id(d);
            let linked = self.f.hard && (same || kind(&s) == SYM && kind(d) != SYM && src.stat(true).is_ok_and(|v| id(&v) == id(d)))
                || same && !self.f.mv && !backup && kind(&s) == SYM && !src.same_name(dst);
            if !linked && self.alias(src, &s, dst, d, backup) { return fail(&[&src.q(), b" and ", &dst.q(), b" are the same file"]); }
            if !dir && self.f.update == Update::Older && (s.mtime, s.mtimensec) <= (d.mtime, d.mtimensec) {
                if !self.f.mv && (self.many || !top) { self.remember_skipped(dst, &s, d, follow)?; }
                self.skipped(dst);
                return Ok(());
            }
            if !dir || self.f.mv {
                if !self.prompt(dst, d) { self.skipped(dst); return Err(()); }
                // A reply only covers the files that were there when we asked.
                if self.f.ask || self.tty {
                    src.unchanged(&s, follow)?;
                    dst.unchanged(d, through && kind(d) != SYM)?;
                }
            }
            if linked { return Ok(()); }
            if self.f.backup == Backup::Off && !self.f.exchange && dir != isdir(d) {
                return fail(&[b"cannot overwrite ", if dir { b"non-directory " } else { b"directory " }, &dst.q(), if dir { b" with directory " } else { b" with non-directory " }, &src.q()]);
            }
            if !isdir(d) && key.as_ref().is_some_and(|k| self.written.contains(k)) {
                return fail(&[b"will not overwrite just-created ", &dst.q(), b" with ", &src.q()]);
            }
        }
        if top && self.many && dir && !self.f.exchange {
            if let Some((first, _)) = self.links.get(&id(&s)) {
                if dst.same_name(&Path::new(first)) {
                    say(&[b"warning: source directory ", &src.q(), b" specified more than once"]);
                    return Ok(());
                }
            }
        }
        let saved = if let Some(d) = dest.filter(|d| backup && (self.f.mv || !isdir(d))) {
            let b = self.backup(src, &s, dst, &d)?;
            dest = None;
            Some(b)
        } else { None };
        let result = if self.f.mv { self.move_file(src, &s, dst, dest.is_some(), saved.as_ref()) }
            else if dir { self.directory(src, dst, &s, dest.as_ref(), follow) }
            else { self.file(src, dst, &s, dest.as_ref(), saved.as_ref(), None) };
        if result.is_err() {
            if let Some(b) = &saved { self.restore(b, dst); }
        } else if let Some(key) = key {
            self.written.insert(key);
        }
        result
    }

    fn alias(&self, src: &Path, s: &Stat, dst: &Path, d: &Stat, backup: bool) -> bool {
        if id(s) == id(d) {
            return isdir(s) || !(self.f.remove || backup) || src.same_name(dst) || src.stat(false).is_ok_and(|v| kind(&v) == SYM && kind(s) != SYM);
        }
        if kind(s) == SYM && kind(d) != SYM && !(self.f.mv && backup) && src.stat(true).is_ok_and(|v| id(&v) == id(d)) {
            if self.f.mv && d.nlink > 1 {
                let Some(target) = src.resolved() else { return true };
                return !target.stat(false).is_ok_and(|v| id(&v) == id(d)) || target.same_name(dst);
            }
            return true;
        }
        isdir(s) && self.f.follow == Follow::Never && !self.f.mv && !backup && kind(d) == SYM && dst.stat(true).is_ok_and(|v| id(&v) == id(s))
    }

    fn move_file(&mut self, src: &Path, s: &Stat, dst: &Path, exists: bool, saved: Option<&Path>) -> Done {
        if self.f.exchange && !exists { return fail(&[b"cannot exchange ", &src.q(), b" and ", &dst.q(), b": Unknown error -1"]); }
        let flags = if self.f.exchange { EXCHANGE } else if !exists { NOREPLACE } else { 0 };
        match src.rename(dst, flags) {
            Ok(()) => { self.show(src, dst, saved); Ok(()) }
            Err(e) if self.f.exchange => fail(&[b"cannot exchange ", &src.q(), b" and ", &dst.q(), b": ", &sys::strerr(if e == 2 { -1 } else { e })]),
            Err(22) => {
                if self.many && isdir(s) { self.links.insert(id(s), (dst.name().to_vec(), (0, 0))); }
                fail(&[b"cannot move ", &src.q(), b" to a subdirectory of itself, ", &dst.q()])
            }
            Err(e @ (17 | 39)) => Err(dst.err(b"cannot overwrite", e)),
            Err(e) => fail(&[b"cannot move ", &src.q(), b" to ", &dst.q(), b": ", &sys::strerr(e)]),
        }
    }
}
