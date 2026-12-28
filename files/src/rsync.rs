//! Local rsync. Resolve the complete transfer before writing anything, including stdout.
use bare::{cli, fs::{self, Fd, Io, kind, CWD, PATH, SYM}, path, prelude::*, rt, sys};
use sys::{Stat, S_IFREG as REG, S_IFDIR as DIR};

mod args;
mod output;
mod source;
mod walk;
mod write;
use args::Flags;
use output::{Change, Output};
use source::{Pick, Root};
use write::{Action, Folder};

type Arg = &'static [u8];
const DEPTH: usize = 96;
const MAX_DIR: usize = 16 << 20;
const NOFOLLOW: i32 = 0o400000;

fn local(p: &[u8]) -> Option<()> {
    if matches!(p, b"" | b"-" | b"/") || p.len() >= 4096 || p.contains(&b':') || sys::find(p, b"//").is_some()
        || p.split(|&c| c == b'/').any(|s| s == b".." || s.len() > 255) { return None; }
    Some(())
}

fn directory(p: &[u8]) -> Option<Fd> {
    let dir = if let Some(name) = p.strip_prefix(b"/") {
        let root = fs::open(CWD, b"/", fs::DIRECTORY | PATH, 0).ok()?;
        if name.is_empty() { root } else { root.source_dir(name, PATH).ok()? }
    } else { Fd(CWD).source_dir(p, PATH).ok()? };
    // tmpfs, ext, XFS, btrfs. Descents below here cannot cross mount points.
    matches!(filesystem(&dir)?.kind, 0x01021994 | 0xef53 | 0x58465342 | 0x9123683e).then_some(dir)
}

fn filesystem(dir: &Fd) -> Option<sys::Fs> {
    let mut s = sys::Fs::default();
    let result = unsafe { rt::call(138, dir.0 as usize, &mut s as *mut _ as usize, 0, 0, 0, 0) };
    (result == 0).then_some(s)
}

fn at(dir: &Fd, name: &[u8]) -> Option<Option<Stat>> {
    let mut leaf = [0u8; 256];
    let path;
    let p = if name.len() < leaf.len() {
        leaf[..name.len()].copy_from_slice(name);
        &leaf[..]
    } else {
        path = sys::cstr(name);
        &path
    };
    match sys::stat_at(dir.0, p, false) {
        Ok(s) => Some(Some(s)), Err(sys::ENOENT) => Some(None), _ => None,
    }
}

fn stable(fd: &Fd, s: &Stat) -> bool {
    fd.stat().is_ok_and(|d| fs::id(s) == fs::id(&d) && d.mode == s.mode && d.size == s.size
        && (d.mtime, d.mtimensec, d.ctime, d.ctimensec) == (s.mtime, s.mtimensec, s.ctime, s.ctimensec))
}

fn environment() -> Option<()> {
    if fs::privileged() || (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) < 0 })
        || rt::getenv(b"POSIXLY_CORRECT").is_some() || rt::getenv(b"POSIX_ME_HARDER").is_some() { return None; }
    unsafe {
        let mut env = rt::ENVP;
        while !(*env).is_null() {
            if **env == b'R' && core::slice::from_raw_parts(*env, sys::strlen(*env)).starts_with(b"RSYNC_") { return None; }
            env = env.add(1);
        }
    }
    // popt aliases can redefine even -a.
    let home = rt::getenv(b"HOME")?;
    if at(&Fd(CWD), &[home, b"/.popt"].concat())?.is_some() || at(&Fd(CWD), b"/etc/popt")?.is_some() { return None; }
    match fs::open(CWD, b"/etc/popt.d", fs::DIRECTORY | NOFOLLOW, 0) {
        Ok(fd) if source::entries(&fd.entries(8192)?).next().is_none() => {}
        Err(sys::ENOENT) => {}
        _ => return None,
    }
    Some(())
}

struct Walk<'a> {
    f: &'a Flags, path: Vec<u8>, out: Output, files: u64, bytes: u64, count: usize, limit: u64,
    uid: u32, gid: u32, max_path: usize, mask: Option<u32>, depth: usize, remaining: usize,
}

impl Walk<'_> {
    fn mode(&mut self, source: u32) -> Option<u32> {
        let mode = if self.f.perms && source != 0 { source & 0o777 } else {
            if self.mask.is_none() {
                let status = sys::read_file(b"/proc/self/status").ok()?;
                let mask = status.split(|&b| b == b'\n').find_map(|line| line.strip_prefix(b"Umask:\t"))?;
                self.mask = Some(u32::from_str_radix(core::str::from_utf8(mask).ok()?, 8).ok()?);
            }
            let perms = if source == 0 { 0o777 } else { source & 0o777 };
            perms & !self.mask?
        };
        if (source == 0 || source & sys::S_IFMT == DIR) && mode & 0o722 != 0o700 { return None; }
        Some(mode)
    }

    fn transfer(&mut self, roots: &[Root], dest: &[u8]) -> Option<Folder> {
        let mut base = Folder::existing(directory(path::dir(dest))?);
        let leaf = path::base(dest);
        let st = at(base.fd.as_ref()?, leaf)?;
        let slash = dest.ends_with(b"/");
        let dot = roots.first().is_some_and(|r| &*r.name == b".");
        let multiple = roots.len() > 1 || st.is_none() && !slash && roots.len() == 1 && roots[0].many(self.f)?;
        if st.is_some_and(|s| kind(&s) != DIR && (kind(&s) != REG || slash || multiple || dot)) { return None; }
        let create = st.is_none() && (slash || multiple);
        if create && self.f.itemize && !self.f.quiet { self.out.created(dest); }
        let nested = !dot && (create || st.is_some_and(|s| kind(&s) == DIR));
        let mut folder = Folder::default();
        if nested && st.is_some() {
            folder.fd = Some(base.fd.as_ref()?.dir(leaf).ok()?);
            if !stable(folder.fd.as_ref()?, &st?) { return None; }
        }
        for r in roots {
            let (parent, target) = if nested { (&mut folder, &*r.name) } else { (&mut base, leaf) };
            self.path.clear();
            if &*r.name != b"." { self.path.extend(&r.name); }
            self.visit(&r.parent, &r.name, &r.stat, &r.pick, parent, target, 0)?;
        }
        if nested && !self.f.dry {
            let mode = if create { self.mode(0)? } else { 0 };
            base.add(leaf, mode, None, Action::Folder(folder))?;
        }
        Some(base)
    }

    fn finish(self, plan: Folder) -> Option<i32> {
        if !self.f.dry && !plan.empty() {
            let space = filesystem(plan.fd.as_ref()?)?;
            if space.files != 0 && space.ffree < self.files || self.bytes > space.avail.saturating_mul(space.unit) { return None; }
            // Source files are pinned. Leave room for newly opened destination directories.
            let mut slots = vec![];
            for _ in 0..self.depth + 4 {
                let fd = unsafe { sys::fcntl(0, sys::F_DUPFD_CLOEXEC, 3) };
                if fd < 0 { return None; }
                slots.push(Fd(fd));
            }
            drop(slots);
            let mut first = if self.files > 0 { Some(plan.temporary()?) } else { None };
            // No path back to the original beyond this point.
            let mask = unsafe { sys::umask(0) };
            let result = plan.write(self.f, &mut first);
            unsafe { sys::umask(mask); }
            if let Err(e) = result {
                cli::say(&[b"local transfer failed: ", &sys::strerr(e)]);
                return Some(23);
            }
        }
        cli::write(&self.out.deletes);
        cli::write(&self.out.items);
        Some(0)
    }
}

fn run(args: &[Arg]) -> Option<i32> {
    let f = Flags::parse(args)?;
    environment()?;
    let cwd = sys::cwd()?;
    let mut max_path = 0;
    let dest = f.dest.map(|p| path::missing(&cwd, p));
    for &src in &f.src {
        let p = path::missing(&cwd, src);
        if let Some(d) = &dest {
            if !f.list && (path::below(d, &p) || path::below(&p, d)) { return None; }
            max_path = max_path.max(d.len());
        }
        max_path = max_path.max(p.len());
    }
    if max_path >= 4096 { return None; }
    let mut limit = [0; 2];
    if unsafe { sys::getrlimit(1, &mut limit) } != 0 { return None; }
    let roots = source::roots(&f)?;
    let mut walk = Walk { f: &f, path: vec![], out: Output::default(), files: 0, bytes: 0, count: 0, limit: limit[0],
        uid: unsafe { sys::geteuid() }, gid: unsafe { sys::getegid() }, max_path, mask: None, depth: 0, remaining: 32 << 20 };
    let plan = if f.list {
        for root in roots {
            walk.path.clear();
            if &*root.name != b"." { walk.path.extend(&root.name); }
            walk.visit(&root.parent, &root.name, &root.stat, &root.pick, &mut Folder::default(), b"", 0)?;
        }
        Folder::default()
    } else { walk.transfer(&roots, f.dest?)? };
    walk.finish(plan)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}
