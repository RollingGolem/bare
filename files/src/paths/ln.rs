use super::*;
use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};

const HELP: &[u8] = b"[OPTION]... TARGET [LINK_NAME]
  or:  ln [OPTION]... TARGET... DIRECTORY
  or:  ln [OPTION]... -t DIRECTORY TARGET...
Create hard links, using the current directory for a single operand.
  -s, --symbolic          make symbolic links
  -r, --relative          with -s, make targets relative to the link
  -L, --logical           follow source symlinks when hard linking
  -P, --physical          link the symlink itself (default)
  -d, -F, --directory     attempt hard links to directories
  -f, --force             replace existing destinations
  -i, --interactive       ask before replacing
  -b, --backup[=CONTROL]  back up destinations (none, simple, existing, numbered)
  -S, --suffix=SUFFIX     use SUFFIX for simple backups (default ~)
  -n, --no-dereference    do not treat a destination symlink as a directory
  -t, --target-directory=DIRECTORY  put all links in DIRECTORY
  -T, --no-target-directory         always use LINK_NAME as given
  -v, --verbose           print each link made
";
const SIMPLE: usize = 1;
const EXISTING: usize = 2;
const NUMBERED: usize = 3;
const PATH_MAX: usize = 4096;
fn valid_target(src: &[u8]) -> bool { !src.is_empty() && src.len() < PATH_MAX }

struct Links {
    symbolic: bool, relative: Option<Relative>, follow: bool, allow_dir: bool, force: bool, interactive: bool,
    backup: usize, suffix: &'static [u8], versions: BTreeMap<&'static [u8], Vec<u8>>, indexed: bool,
    verbose: Option<Verbose>, input: Questions,
}
fn backup_type(arg: Option<&[u8]>) -> usize {
    let explicit = arg.filter(|s| !s.is_empty());
    let Some(s) = explicit.or_else(|| rt::getenv(b"VERSION_CONTROL").filter(|s| !s.is_empty())) else { return EXISTING; };
    choice(s, if explicit.is_some() { b"backup type" } else { b"$VERSION_CONTROL" },
        &[&[b"none", b"off"], &[b"simple", b"never"], &[b"existing", b"nil"], &[b"numbered", b"t"]])
}
fn access_error(p: &[u8], e: i32) -> bool { say(&[b"failed to access ", &named(p), b": ", &sys::strerr(e)]); false }

pub(super) fn main(args: Args) -> i32 {
    let mut o = opts!(args, b"St", "backup" b'b' 2, "directory" b'd' 0, "no-dereference" b'n' 0,
        "no-target-directory" b'T' 0, "force" b'f' 0, "interactive" b'i' 0, "suffix" b'S' 1, "target-directory" b't' 1,
        "logical" b'L' 0, "physical" b'P' 0, "relative" b'r' 0, "symbolic" b's' 0, "verbose" b'v' 0);
    let mut l = Links { symbolic: false, relative: None, follow: false, allow_dir: false, force: false, interactive: false,
        backup: 0, suffix: b"~", versions: BTreeMap::new(), indexed: false, verbose: None, input: Questions(0) };
    let mut relative = false;
    let (mut no_follow, mut literal, mut dir, mut backup, mut control, mut suffix) = (false, false, None, false, None, None);
    while let Some((c, a)) = option(&mut o, HELP) {
        match c as u8 {
            b'b' => { backup = true; if a.is_some() { control = a; } }
            b'S' => { backup = true; suffix = a; }
            b'd' | b'F' => l.allow_dir = true, b'L' => l.follow = true, b'P' => l.follow = false,
            b'f' => { l.force = true; l.interactive = false; }
            b'i' => { l.force = false; l.interactive = true; }
            b'n' => no_follow = true, b'T' => literal = true, b'r' => relative = true,
            b's' => l.symbolic = true, b'v' => l.verbose = Some(Verbose::new()),
            b't' => {
                if dir.is_some() { die(1, &[b"multiple target directories specified"]); }
                let p = a.unwrap();
                let Some(st) = sys::do_stat(p, true) else { access_error(p, sys::errno()); return 1; };
                if st.mode & sys::S_IFMT != sys::S_IFDIR { die(1, &[b"target ", &named(p), b" is not a directory"]); }
                dir = a;
            }
            _ => o.invalid(c),
        }
    }
    let mut sources = o.free;
    if sources.is_empty() { usage_error(&[b"missing file operand"]); }
    if relative && !l.symbolic { die(1, &[b"cannot do --relative without --symbolic"]); }
    if literal {
        if dir.is_some() { die(1, &[b"cannot combine --target-directory and --no-target-directory"]); }
        if sources.len() == 1 { usage_error(&[b"missing destination file operand after ", &named(sources[0])]); }
        if sources.len() > 2 { usage_error(&[b"extra operand ", &named(sources[2])]); }
    }
    if l.interactive && !english() { cli::original(args); }
    let required = dir.is_some() || sources.len() != 2;
    let dest = dir.unwrap_or_else(|| if sources.len() == 1 { b"." } else { sources.pop().unwrap() });
    let target = if literal || !required && !relative && !valid_target(sources[0]) { None } else {
        let flags = O_DIRECTORY | O_PATH | if no_follow { O_NOFOLLOW } else { 0 };
        match openat(CWD, &sys::cstr(dest), flags, 0) {
            Ok(fd) => Some(fd),
            Err(e) if required => die(1, &[b"target ", &named(dest), b": ", &sys::strerr(e)]),
            Err(_) => None,
        }
    };
    if backup {
        l.backup = backup_type(control);
        l.suffix = suffix.or_else(|| rt::getenv(b"SIMPLE_BACKUP_SUFFIX")).filter(|s| !s.is_empty() && !s.contains(&b'/')).unwrap_or(b"~");
    }
    let (dir, leaf) = if let Some(fd) = target { (fd, None) }
        else if relative || l.force || l.interactive || l.backup != 0 {
            let (fd, name) = parent(dest).unwrap_or((Fd(CWD), dest));
            (fd, Some(name))
        } else { (Fd(CWD), Some(dest)) };
    if relative { l.relative = Some(Relative::new(dir.0, leaf.unwrap_or_default()).unwrap_or_else(|| cli::original(args))); }
    let basename = |s: &'static [u8]| leaf.unwrap_or_else(|| cli::base(trim(s)));
    if matches!(l.backup, EXISTING | NUMBERED) {
        for &src in &sources { l.versions.entry(basename(src)).or_default(); }
    }
    let protect = sources.len() > 1 && l.force && !l.symbolic && l.backup != NUMBERED;
    let mut made = BTreeSet::new();
    let mut failed = false;
    for src in sources {
        let base = basename(src);
        let joined = leaf.is_none().then(|| join(trim(dest), base));
        if !l.make(src, dir.0, base, joined.as_deref().unwrap_or(dest), protect && made.contains(base)) { failed = true; }
        else if protect { made.insert(base); }
    }
    (l.input.failed() || failed) as i32
}

fn same_entry(src: &[u8], d: i32, leaf: &[u8], old: &sys::Stat, new: &sys::Stat) -> bool {
    if !same(old, new) { return false; }
    if old.nlink == 1 { return true; }
    let Ok((from, name)) = parent(trim(src)) else { return true; };
    if name != leaf { return false; }
    if from.0 == d { return true; }
    match (sys::stat_at(from.0, b".\0", true), sys::stat_at(d, b".\0", true)) {
        (Ok(a), Ok(b)) => same(&a, &b),
        _ => true,
    }
}
// With -Lb, moving a destination out of the way must not break the source chain.
fn through(src: &[u8], d: i32, leaf: &[u8], old: &sys::Stat) -> bool {
    let mut p = src.to_vec();
    for _ in 0..=40 {
        if sys::do_stat(&p, false).is_some_and(|s| same_entry(&p, d, leaf, old, &s)) { return true; }
        let Some(target) = readlink(&p) else { break; };
        let end = if target.starts_with(b"/") { 0 } else { rt::memrchr(&p, b'/').map_or(0, |i| i + 1) };
        p.truncate(end);
        p.extend(target);
    }
    false
}
impl Links {
    fn arrow(&self) -> &'static [u8] { if self.symbolic { b" -> " } else { b" => " } }
    fn error(&self, src: &[u8], path: &[u8], e: i32) -> bool {
        let mut msg = if self.symbolic { b"failed to create symbolic link ".to_vec() } else { b"failed to create hard link ".to_vec() };
        msg.extend(named(path));
        if e != EEXIST && (!self.symbolic || src.is_empty() || e == 36) { msg.extend(self.arrow()); msg.extend(named(src)); }
        say(&[&msg, b": ", &sys::strerr(e)]);
        false
    }
    fn make(&mut self, original: &[u8], d: i32, leaf: &[u8], path: &[u8], made: bool) -> bool {
        let relative = self.relative.as_ref().and_then(|r| r.path(original));
        let src = relative.as_deref().unwrap_or(original);
        let (from, to) = (sys::cstr(src), sys::cstr(leaf));
        let source = if self.symbolic { None } else {
            match sys::stat_at(CWD, &from, self.follow) {
                Err(e) => return access_error(src, e),
                Ok(s) if s.mode & sys::S_IFMT == sys::S_IFDIR && !self.allow_dir => {
                    say(&[&prefix(src), b": hard link not allowed for directory"]); return false;
                }
                Ok(s) => Some(s),
            }
        };
        let (symbolic, follow) = (self.symbolic, self.follow);
        let make = |p: &[u8]| linkat(&from, d, p, symbolic, follow);
        let replaceable = self.force || self.interactive || self.backup != 0;
        let existing = if symbolic && replaceable && (self.relative.is_some() || valid_target(src)) && !leaf.contains(&b'/') {
            sys::stat_at(d, &to, false).ok()
        } else { None };
        let first = if existing.is_some() { Err(EEXIST) } else { make(&to) };
        if let Err(e) = first {
            if !replaceable { return self.error(src, path, e); }
            if made { say(&[b"will not overwrite just-created ", &named(path), b" with ", &named(src)]); return false; }
            let old = match existing.map_or_else(|| sys::stat_at(d, &to, false), Ok) {
                Err(sys::ENOENT) => return self.error(src, path, e),
                Err(e) => return access_error(path, e),
                Ok(s) => s,
            };
            if old.mode & sys::S_IFMT == sys::S_IFDIR { say(&[&prefix(path), b": cannot overwrite directory"]); return false; }
            if e != EEXIST || leaf.contains(&b'/') { return self.error(src, path, e); }
            if (self.force && self.backup == 0 || self.backup != 0 && !self.symbolic)
                && (!self.symbolic || old.mode & sys::S_IFMT != S_IFLNK) {
                let is_same = |p: &[u8]| source.or_else(|| sys::do_stat(p, true)).is_some_and(|s| same_entry(p, d, leaf, &old, &s));
                if is_same(src) || src != original && is_same(original) {
                    say(&[&named(src), b" and ", &named(path), b" are the same file"]); return false;
                }
            }
            let _hold = if self.interactive {
                match pin(d, &to, id(&old)) { Ok(fd) => Some(fd), Err(e) => return access_error(path, e) }
            } else { None };
            if self.interactive && !self.input.ask(&[b"replace ", &named(path)]) { return false; }
            if self.backup != 0 && self.follow && !self.symbolic && through(src, d, leaf, &old) {
                return self.error(src, path, sys::ENOENT);
            }
            let backup = self.backup_name(d, leaf);
            let full = |name: &[u8]| [&path[..path.len() - leaf.len()], &name[..name.len() - 1]].concat();
            if let Some((name, false)) = &backup {
                if let Ok(st) = sys::stat_at(d, name, false) {
                    // A simple backup must never consume the source of the new link.
                    if through(original, d, &name[..name.len()-1], &st)
                        || self.symbolic && st.nlink == 1 && sys::stat_at(d, &from, true).is_ok_and(|s| same(&s, &st)) {
                        say(&[&named(original), b" and ", &named(&full(name)), b" are the same file"]);
                        self.indexed = false;
                        return false;
                    }
                }
            }
            let dst = Destination { d, dest: &to, old: &old, display: path };
            if let Err((e, saving)) = replace(dst, source.as_ref(), src, self.interactive, backup.as_ref(), make) {
                self.indexed = false;
                if !saving { return self.error(src, path, e); }
                say(&[b"cannot backup ", &named(path), b": ", &sys::strerr(e)]); return false;
            }
            if let Some((name, numbered)) = backup {
                if self.indexed && !numbered { remember(&mut self.versions, &name); }
                if let Some(v) = &mut self.verbose {
                    v.name(&full(&name));
                    v.out.put(b" ~ ");
                }
            }
        }
        if self.indexed { remember(&mut self.versions, &to); }
        let arrow = self.arrow();
        if let Some(v) = &mut self.verbose {
            v.name(path);
            v.out.put(arrow);
            v.name(src);
            v.newline();
        }
        true
    }
}

type Backup = (Vec<u8>, bool); // NUL-terminated name, numbered
fn remember(found: &mut BTreeMap<&[u8], Vec<u8>>, p: &[u8]) {
    let Some(name) = p.strip_suffix(b"~\0") else { return; };
    let Some(i) = rt::memrchr(name, b'.') else { return; };
    let Some(n) = name[i+1..].strip_prefix(b"~") else { return; };
    if !n.is_empty() && !n.starts_with(b"0") && n.iter().all(u8::is_ascii_digit) {
        if let Some(max) = found.get_mut(&name[..i]) {
            if (n.len(), n) > (max.len(), &max[..]) { *max = n.to_vec(); }
        }
    }
}
fn versions(d: i32, found: &mut BTreeMap<&[u8], Vec<u8>>) {
    for n in found.values_mut() { n.clear(); }
    if let Ok(fd) = openat(d, b".\0", O_DIRECTORY, 0) {
        let _ = any_name(fd.0, |p| { remember(found, p); false });
    }
}
impl Links {
    fn backup_name(&mut self, d: i32, leaf: &[u8]) -> Option<Backup> {
        if self.backup == 0 { return None; }
        let mut simple = vec![];
        let max = if self.backup == SIMPLE { &mut simple } else {
            if !self.indexed { versions(d, &mut self.versions); self.indexed = true; }
            self.versions.get_mut(leaf).unwrap()
        };
        let numbered = self.backup == NUMBERED || !max.is_empty();
        let mut name = if numbered {
            if let Some(i) = max.iter().rposition(|&c| c != b'9') { max[i] += 1; max[i+1..].fill(b'0'); }
            else { max.fill(b'0'); max.insert(0, b'1'); }
            [leaf, b".~", max.as_slice(), b"~"].concat()
        } else { [leaf, self.suffix].concat() };
        if self.backup != SIMPLE && name.len() >= 255 { name = [&leaf[..leaf.len().min(253)], b"~"].concat(); }
        name.push(0);
        Some((name, numbered))
    }
}

fn rename(d: i32, a: &[u8], b: &[u8], flags: usize) -> Result<i32, i32> {
    result(unsafe { rt::call(316, d as usize, a.as_ptr() as usize, d as usize, b.as_ptr() as usize, flags, 0) })
}

struct Destination<'a> { d: i32, dest: &'a [u8], old: &'a sys::Stat, display: &'a [u8] }
// Publish a finished link atomically. An exchange keeps the old name available
// for rollback after a prompt or if the requested backup fails.
fn replace(dst: Destination, source: Option<&sys::Stat>, src: &[u8], interactive: bool, backup: Option<&Backup>,
           make: impl Fn(&[u8]) -> Result<i32, i32>) -> Result<(), (i32, bool)> {
    let Destination { d, dest, old, display } = dst;
    let matches = |p, s| sys::stat_at(d, p, false).is_ok_and(|cur| same(&cur, s));
    if backup.is_none() && source.is_some_and(|s| same(s, old)) {
        return if matches(dest, old) { Ok(()) } else { Err((ESTALE, false)) };
    }
    let mut tmp = [0u8; 18];
    tmp[0] = b'.';
    loop {
        temp::random(&mut tmp[1..17]).map_err(|e| (e, false))?;
        match make(&tmp) {
            Err(EEXIST) => continue, Err(e) => return Err((e, backup.is_some() && matches!(e, EACCES | EROFS))), Ok(_) => break,
        }
    }
    let new = sys::stat_at(d, &tmp, false).map_err(|e| (e, false))?;
    let cleanup = || { if matches(&tmp, &new) { let _ = unlinkat(d, &tmp, false); } };
    if let Some(s) = source {
        if !same(s, &new) { cleanup(); return Err((ESTALE, false)); }
    } else if new.mode & sys::S_IFMT != S_IFLNK || readlinkat(d, &tmp).as_deref() != Some(src) {
        return Err((ESTALE, false));
    }
    if !matches(dest, old) { cleanup(); return Err((ESTALE, false)); }
    let exchange = interactive || backup.is_some();
    if let Err(e) = rename(d, &tmp, dest, if exchange { 2 } else { 0 }) { cleanup(); return Err((e, false)); }
    if !exchange { return Ok(()); }
    let saved = if !matches(&tmp, old) || !matches(dest, &new) { Err(ESTALE) }
        else if let Some((name, numbered)) = backup {
            if name == dest { Err(EEXIST) } else { rename(d, &tmp, name, *numbered as usize) } // RENAME_NOREPLACE
        } else { unlinkat(d, &tmp, false) };
    if let Err(e) = saved {
        if matches(dest, &new) && rename(d, &tmp, dest, 2).is_ok() { cleanup(); }
        else {
            let kept = [&display[..display.len() + 1 - dest.len()], &tmp[..17]].concat();
            say(&[b"cannot restore ", &named(display), b"; previous file kept as ", &named(&kept)]);
        }
        return Err((e, backup.is_some()));
    }
    // A rename between two names for the same inode succeeds without moving it.
    if backup.is_some() && matches(&tmp, old) { let _ = unlinkat(d, &tmp, false); }
    Ok(())
}

fn readlink(p: &[u8]) -> Option<Vec<u8>> { readlinkat(CWD, &sys::cstr(p)) }
fn readlinkat(d: i32, p0: &[u8]) -> Option<Vec<u8>> {
    let mut b = [0u8; PATH_MAX];
    let n = unsafe { rt::call(267, d as usize, p0.as_ptr() as usize, b.as_mut_ptr() as usize, b.len(), 0, 0) };
    (n > 0 && n < b.len() as isize).then(|| b[..n as usize].to_vec())
}
// Like realpath -m, expand links before '..' and keep missing components literal.
fn resolve(src: &[u8], out: &mut Vec<u8>) {
    let (mut path, mut pos) = (Cow::Borrowed(src), 0);
    let (mut stack, mut active) = (Vec::new(), BTreeSet::new());
    let mut links = 0;
    loop {
        if pos == 0 && path.starts_with(b"/") { out.truncate(1); }
        if pos >= path.len() {
            let Some((prev, next, link)) = stack.pop() else { break; };
            if let Some(link) = link { active.remove(&link); }
            (path, pos) = (prev, next);
            continue;
        }
        let rest = &path[pos..];
        let part = &rest[..sys::find_byte(rest, b'/').unwrap_or(rest.len())];
        pos += part.len() + 1;
        if part.is_empty() || part == b"." { continue; }
        if part == b".." { out.truncate(rt::memrchr(out, b'/').unwrap_or(0).max(1)); continue; }
        let at = out.len();
        if at > 1 { out.push(b'/'); }
        out.extend_from_slice(part);
        if let Some(text) = readlink(out) {
            // GNU starts cycle detection after 20 expansions. Track only unfinished links.
            links += 1;
            let key = if links <= 20 { None } else {
                if !active.insert(out.clone()) { continue; }
                Some(out.clone())
            };
            stack.push((path, pos, key));
            (path, pos) = (Cow::Owned(text), 0);
            out.truncate(at);
        }
    }
}
struct Relative { cwd: Vec<u8>, dir: Vec<u8> }
impl Relative {
    fn new(d: i32, leaf: &[u8]) -> Option<Self> {
        let cwd = sys::cwd()?;
        let dir = if d == CWD {
            let mut dir = cwd.clone();
            if let Some(i) = rt::memrchr(trim(leaf), b'/') { resolve(&leaf[..=i], &mut dir); }
            dir
        } else { readlink(format!("/proc/self/fd/{}", d).as_bytes())? };
        (cwd.starts_with(b"/") && dir.starts_with(b"/")).then_some(Self { cwd, dir })
    }
    fn path(&self, src: &[u8]) -> Option<Vec<u8>> {
        if src.is_empty() { return None; }
        let mut target = if src.starts_with(b"/") { b"/".to_vec() } else { self.cwd.clone() };
        resolve(src, &mut target);
        fn parts(p: &[u8]) -> Vec<&[u8]> { p.split(|&c| c == b'/').filter(|s| !s.is_empty()).collect() }
        let (from, to) = (parts(&self.dir), parts(&target));
        let k = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
        let mut out = vec![b"..".as_slice(); from.len() - k];
        out.extend_from_slice(&to[k..]);
        let path = if out.is_empty() { b".".to_vec() } else { out.join(&b'/') };
        if path.len() >= PATH_MAX { say(&[b"generating relative path: ", &sys::strerr(36)]); None }
        else { Some(path) }
    }
}
