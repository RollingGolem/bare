use super::*;
use alloc::collections::BTreeSet;

const RMDIR: &[u8] = b"[OPTION]... DIRECTORY...
Remove empty directories.
  -p, --parents     also remove each empty parent
  -v, --verbose     announce each attempt
      --ignore-fail-on-non-empty  ignore failures on nonempty directories
";
const RM: &[u8] = b"[OPTION]... [FILE]...
Remove files or directories. Use -- before a name starting with '-'.
  -f, --force       ignore missing files, never prompt
  -i                prompt before each removal
  -I                ask once for more than three files or recursive removal
      --interactive[=WHEN]  never, once, or always (default when omitted)
  -d, --dir         remove empty directories
  -r, -R, --recursive  remove directory trees
      --one-file-system     skip directories on other file systems
      --preserve-root[=all] protect / and, with all, separate devices
      --no-preserve-root    disable this protection
  -v, --verbose     name each removal
";
fn nonempty(fd: i32) -> Result<bool, i32> { any_name(fd, |p| !dot(p)) }
fn dot(name: &[u8]) -> bool { matches!(name, b".\0" | b"..\0") }

pub(super) fn rmdir(args: Args) -> i32 {
    let mut o = opts!(args, b"", "ignore-fail-on-non-empty" 258 0, "path" b'p' 0, "parents" b'p' 0, "verbose" b'v' 0);
    let (mut parents, mut verbose, mut ignore) = (false, None, false);
    while let Some((c, _)) = option(&mut o, RMDIR) {
        if c == 258 { ignore = true; continue; }
        match c as u8 { b'p' => parents = true, b'v' => verbose = Some(Verbose::new()), _ => o.invalid(c) }
    }
    operands(&o.free);
    let mut failed = false;
    for arg in o.free {
        let mut path = arg;
        loop {
            if let Some(v) = &mut verbose { v.notice(b": removing directory, ", path); }
            let p = sys::cstr(path);
            if let Err(e) = unlinkat(CWD, &p, true) {
                if ignore && (matches!(e, EEXIST | 39) || matches!(e, 1 | EACCES | 16 | EROFS)
                    && openat(CWD, &p, O_DIRECTORY | O_NOFOLLOW, 0).and_then(|d| nonempty(d.0)).unwrap_or(false)) { break; }
                let symlink = e == ENOTDIR && path.ends_with(b"/")
                    && !matches!(sys::stat_at(CWD, &p, true), Err(ENOTDIR))
                    && sys::do_stat(trim(path), false).is_some_and(|s| s.mode & sys::S_IFMT == S_IFLNK);
                say(&[if path.len() == arg.len() { b"failed to remove " } else { b"failed to remove directory " },
                    &named(path), b": ", &if symlink { b"Symbolic link not followed".to_vec() } else { sys::strerr(e) }]);
                failed = true;
                break;
            }
            if !parents { break; }
            let Some(k) = rt::memrchr(trim(path), b'/') else { break; };
            path = trim(&path[..=k]);
        }
    }
    failed as i32
}

#[derive(Clone, Copy, PartialEq)]
enum Prompt { Never, Protected, Always }
struct Rm {
    recursive: bool, dirs: bool, force: bool, verbose: Option<Verbose>, prompt: Prompt,
    one_fs: bool, preserve_all: bool, root: Option<Id>,
    failed: bool, input: Questions,
}
fn invalid(args: Args) -> ! {
    if let Some(p) = args.iter().find(|p| p.starts_with(b"-") && sys::do_stat(p, false).is_some()) {
        let _ = sys::write_all(2, &[b"Try '", cli::name(), b" ./", *p, b"' to remove the file ", &named(p), b".\n"].concat());
    }
    usage1()
}
pub(super) fn rm(args: Args) -> i32 {
    let mut o = opts!(args, b"", "force" b'f' 0, "interactive" 258 2, "one-file-system" 259 0,
        "no-preserve-root" 260 0, "preserve-root" 261 2, "-presume-input-tty" 262 0,
        "recursive" b'r' 0, "dir" b'd' 0, "verbose" b'v' 0);
    // Long-option errors go straight to the parser's usage callback.
    if args[1..].iter().any(|a| a.starts_with(b"--") && a.len() > 2) {
        static DASHES: bare::thread::Lock<Vec<&'static [u8]>> = bare::thread::Lock::new(Vec::new());
        DASHES.with(|v| v.extend(args[1..].iter().copied().filter(|s| s.starts_with(b"-"))));
        o.usage = || DASHES.with(|a| invalid(a));
    }
    let mut rm = Rm { recursive: false, dirs: false, force: false, verbose: None, prompt: Prompt::Protected,
        one_fs: false, preserve_all: false, root: None, failed: false, input: Questions(0) };
    let (mut once, mut tty) = (false, false);
    while let Some((c, a)) = option(&mut o, RM) {
        match c {
            258 => {
                let how = choice(a.unwrap_or(b"always"), b"--interactive", &[&[b"never", b"no", b"none"], &[b"once"], &[b"always", b"yes"]]);
                once = how == 1;
                rm.force &= how == 0;
                rm.prompt = [Prompt::Never, Prompt::Protected, Prompt::Always][how];
            }
            259 => rm.one_fs = true,
            260 => cli::original(args),
            261 => if let Some(arg) = a {
                if arg != b"all" { die(1, &[b"unrecognized --preserve-root argument: ", &quoted(arg)]); }
                rm.preserve_all = true;
            }
            262 => tty = true,
            _ => match c as u8 {
                b'f' => { rm.force = true; once = false; rm.prompt = Prompt::Never; }
                b'i' | b'I' => { rm.force = false; once = c == b'I' as u32; rm.prompt = if once { Prompt::Protected } else { Prompt::Always }; }
                b'r' | b'R' => rm.recursive = true,
                b'd' => rm.dirs = true, b'v' => rm.verbose = Some(Verbose::new()),
                _ => {
                    cli::say(&[b"invalid option -- '", &[c as u8], b"'"]);
                    invalid(&args[1..])
                }
            }
        }
    }
    if !rm.force { operands(&o.free); }
    if rm.prompt == Prompt::Protected && !tty && unsafe { sys::isatty(0) } == 0 { rm.prompt = Prompt::Never; }
    let confirm = once && (rm.recursive || o.free.len() > 3);
    if (confirm || rm.prompt != Prompt::Never) && !english() || rm.prompt != Prompt::Never && !access_supported() { cli::original(args); }
    // GNU descends a command-line symlink spelled with a trailing slash.
    // Never let the physical walker open such a link, even if it changes after this check.
    if (rm.recursive || rm.dirs && rm.prompt != Prompt::Never) && o.free.iter().any(|p| p.ends_with(b"/")
        && sys::do_stat(trim(p), false).is_some_and(|s| s.mode & sys::S_IFMT == S_IFLNK) && sys::is_dir(p)) { cli::original(args); }
    if confirm && !rm.input.ask(&[b"remove ", o.free.len().to_string().as_bytes(), if o.free.len() == 1 { b" argument" } else { b" arguments" },
        if rm.recursive { b" recursively" } else { b"" }]) { return rm.input.failed() as i32; }
    if rm.recursive {
        rm.root = Some(id(&sys::stat_at(CWD, b"/\0", true).unwrap_or_else(|e| die(1, &[b"failed to get attributes of '/': ", &sys::strerr(e)]))));
    }
    for p in o.free { rm.operand(p); }
    (rm.input.failed() || rm.failed) as i32
}

fn kind(st: &sys::Stat) -> &'static [u8] {
    match st.mode & sys::S_IFMT {
        sys::S_IFREG if st.size == 0 => b"regular empty file", sys::S_IFREG => b"regular file",
        sys::S_IFDIR => b"directory", S_IFLNK => b"symbolic link", sys::S_IFIFO => b"fifo",
        0o140000 => b"socket", 0o20000 => b"character special file", 0o60000 => b"block special file",
        _ => b"weird file",
    }
}
fn protected(d: i32, p: &[u8], st: &sys::Stat) -> bool {
    st.mode & sys::S_IFMT != S_IFLNK && unsafe { sys::faccessat(d, p.as_ptr(), 2, 0x300) } < 0 && sys::errno() == EACCES
}
impl Questions {
    fn prompt(&mut self, action: &[u8], protected: bool, kind: &[u8], path: &[u8]) -> bool {
        self.ask(&[action, if protected { b"write-protected " } else { b"" }, kind, b" ", &named(path)])
    }
}

struct Frame {
    fd: Fd, name: Vec<u8>, id: Id, len: usize, entries: Vec<u8>, pos: usize,
    complete: bool, prompt: bool, protected: bool,
}
impl Frame {
    fn next(&mut self) -> Option<(u8, &[u8])> {
        while self.pos < self.entries.len() {
            let rest = &self.entries[self.pos..];
            let (_, ty, name) = sys::entries(rest).next()?;
            self.pos += u16::from_le_bytes([rest[16], rest[17]]) as usize;
            if !dot(name) { return Some((ty, name)); }
        }
        None
    }
}
enum Step { Done, Skip, Enter(Frame) }
impl Rm {
    fn fail(&mut self, path: &[u8], e: i32) -> Step {
        if self.force && matches!(e, sys::ENOENT | ENOTDIR | 22 | 84) { return Step::Done; }
        say(&[b"cannot remove ", &named(path), b": ", &sys::strerr(e)]);
        self.failed = true;
        Step::Skip
    }
    fn removed(&mut self, path: &[u8], dir: bool) -> Step {
        if let Some(v) = &mut self.verbose {
            v.out.put(if dir { b"removed directory " } else { b"removed " });
            v.name(path);
            v.newline();
        }
        Step::Done
    }
    fn verify(&self, d: i32, p: &[u8], expected: Id) -> Result<(), i32> {
        if id(&sys::stat_at(d, p, false)?) == expected { Ok(()) } else { Err(ESTALE) }
    }
    fn erase(&mut self, d: i32, p: &[u8], path: &[u8], dir: bool, check: Option<Id>) -> Step {
        if let Some(st) = check { if let Err(e) = self.verify(d, p, st) { return self.fail(path, e); } }
        match unlinkat(d, p, dir) { Ok(_) => self.removed(path, dir), Err(e) => self.fail(path, e) }
    }
    fn operand(&mut self, arg: &[u8]) {
        let p = trim(arg);
        let display = &arg[..arg.len().min(p.len() + 1)];
        let slash = p.len() < arg.len();
        if !self.recursive && self.prompt == Prompt::Never && !slash {
            let name = sys::cstr(p);
            match unlinkat(CWD, &name, false) {
                Ok(_) => self.removed(display, false),
                Err(EISDIR) if self.dirs => self.erase(CWD, &name, display, true, None),
                Err(e) => self.fail(display, e),
            };
            return;
        }
        let (dir, leaf) = match parent(p) { Ok(t) => t, Err(e) => { self.fail(display, e); return; } };
        let name = sys::cstr(leaf);
        let s = match sys::stat_at(dir.0, &name, false) { Ok(s) => s, Err(e) => { self.fail(display, e); return; } };
        if slash && s.mode & sys::S_IFMT != sys::S_IFDIR {
            let e = if s.mode & sys::S_IFMT == S_IFLNK && (self.prompt != Prompt::Never || !self.dirs && !self.recursive) {
                match sys::stat_at(CWD, &sys::cstr(display), true) {
                    Ok(_) if !self.dirs && !self.recursive => EISDIR,
                    Err(e) if self.prompt != Prompt::Never => e,
                    _ => ENOTDIR,
                }
            } else { ENOTDIR };
            self.fail(display, e); return;
        }
        if self.recursive && s.mode & sys::S_IFMT == sys::S_IFDIR {
            if dot(&name) {
                say(&[b"refusing to remove '.' or '..' directory: skipping ", &named(display)]); self.failed = true; return;
            }
            if self.preserve_all && !sys::stat_at(dir.0, b".\0", true).is_ok_and(|parent| parent.dev == s.dev) {
                say(&[b"skipping ", &named(display), b", since it's on a different device"]);
                say(&[b"and --preserve-root=all is in effect"]); self.failed = true; return;
            }
        }
        let mut active = BTreeSet::new();
        let Step::Enter(root) = self.visit(dir.0, &name, display, s, s.dev, &mut active) else { return; };
        let mut stack = vec![root];
        let mut path = display.to_vec();
        // Every child name is relative to the still-open directory it came from.
        while let Some(frame) = stack.last_mut() {
            path.truncate(frame.len);
            let d = frame.fd.0;
            let step = if let Some((ty, name)) = frame.next() {
                if !path.ends_with(b"/") { path.push(b'/'); }
                path.extend_from_slice(&name[..name.len()-1]);
                if name.len() < 2 || name.contains(&b'/') { self.fail(&path, 5) }
                else if self.prompt == Prompt::Never && !matches!(ty, 0 | 4) { self.erase(d, name, &path, false, None) }
                else {
                    match sys::stat_at(d, name, false) {
                        Ok(st) => self.visit(d, name, &path, st, s.dev, &mut active),
                        Err(e) if self.prompt != Prompt::Never => { self.fail(&path, e); Step::Done }
                        Err(e) => self.fail(&path, e),
                    }
                }
            } else {
                let frame = stack.pop().unwrap();
                active.remove(&frame.id);
                if frame.complete && stack.is_empty() && dir.0 != CWD {
                    // A component of the original operand may itself have been removed.
                    if let Err(e) = self.verify(CWD, &sys::cstr(p), frame.id) { self.fail(&path, e); return; }
                }
                let d = if let Some(up) = stack.last_mut() {
                    if up.fd.0 < 0 {
                        up.fd = match pin(frame.fd.0, b"..\0", up.id) {
                            Ok(fd) => fd,
                            Err(e) => { self.fail(&path[..up.len], e); return; }
                        };
                    }
                    up.fd.0
                } else { dir.0 };
                if !frame.complete { Step::Skip }
                else if frame.prompt && !self.input.prompt(b"remove ", frame.protected, b"directory", &path) { Step::Done }
                else { self.erase(d, &frame.name, &path, true, Some(frame.id)) }
            };
            match step {
                Step::Enter(frame) => {
                    // Keep only nearby ancestors. On ascent, check .. against the saved inode.
                    if let Some(i) = stack.len().checked_sub(3) { stack[i].fd = Fd(-1); }
                    stack.push(frame);
                }
                Step::Skip => if let Some(up) = stack.last_mut() { up.complete = false; },
                Step::Done => (),
            }
        }
    }
    fn visit(&mut self, d: i32, p: &[u8], path: &[u8], st: sys::Stat, dev: u64, active: &mut BTreeSet<Id>) -> Step {
        let dir = st.mode & sys::S_IFMT == sys::S_IFDIR;
        if dir && !self.recursive && !self.dirs { return self.fail(path, EISDIR); }
        let prot = self.prompt != Prompt::Never && protected(d, p, &st);
        let confirm = self.prompt == Prompt::Always || prot;
        if !dir || !self.recursive {
            let _hold = if confirm {
                match pin(d, p, id(&st)) { Ok(fd) => Some(fd), Err(e) => return self.fail(path, e) }
            } else { None };
            let mut inaccessible = false;
            if confirm && dir {
                match openat(d, p, O_DIRECTORY | O_NOFOLLOW, 0).and_then(|fd| nonempty(fd.0)) {
                    Ok(true) => return self.fail(path, EISDIR),
                    Err(_) => inaccessible = true,
                    _ => (),
                }
            }
            if confirm && !if inaccessible { self.input.ask(&[b"attempt removal of inaccessible directory ", &named(path)]) }
                else { self.input.prompt(b"remove ", prot, kind(&st), path) } { return Step::Done; }
            return self.erase(d, p, path, dir, confirm.then_some(id(&st)));
        }
        if self.root == Some(id(&st)) {
            let extra = if path == b"/" { b"".as_slice() } else { b" (same as '/')" };
            say(&[b"it is dangerous to operate recursively on ", &named(path), extra]);
            say(&[b"use --no-preserve-root to override this failsafe"]);
            self.failed = true; return Step::Skip;
        }
        if self.one_fs && st.dev != dev {
            say(&[b"skipping ", &named(path), b", since it's on a different device"]); self.failed = true; return Step::Skip;
        }
        if active.contains(&id(&st)) { return self.fail(path, 40); }
        let fd = match openat(d, p, O_DIRECTORY | O_NOFOLLOW, 0) {
            Ok(fd) => fd,
            Err(e) => {
                if !confirm && matches!(e, 1 | EACCES) && self.verify(d, p, id(&st)).is_ok() && unlinkat(d, p, true).is_ok() { return self.removed(path, true); }
                return self.fail(path, e);
            }
        };
        if !sys::do_fstat(fd.0).is_some_and(|s| same(&s, &st)) { return self.fail(path, ESTALE); }
        let mut entries = match sys::list(fd.0) { Ok(v) => v, Err((_, e)) => return self.fail(path, e) };
        if !sys::entries(&entries).any(|(_, _, name)| !dot(name)) {
            if confirm && !self.input.prompt(b"remove ", prot, b"directory", path) { return Step::Skip; }
            return self.erase(d, p, path, true, Some(id(&st)));
        }
        if confirm {
            if !self.input.prompt(b"descend into ", prot, b"directory", path) { return Step::Skip; }
            if let Err(e) = self.verify(d, p, id(&st)) { return self.fail(path, e); }
        }
        if entries.len() > 320_000 { sys::by_inode(fd.0, &mut entries); }
        entries.shrink_to_fit();
        active.insert(id(&st));
        Step::Enter(Frame { fd, name: p.to_vec(), id: id(&st), len: path.len(), entries, pos: 0, complete: true, prompt: confirm, protected: prot })
    }
}
