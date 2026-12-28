use alloc::sync::Arc;
use crate::{glob::Glob, Options};
use bare::{fs::{self, CWD}, path, prelude::*, rt, sys};

// Only read bounded regular files. In particular, never open a FIFO as an ignore file.
fn read(dir: i32, path: &[u8]) -> Option<Vec<u8>> {
    let file = match fs::regular(dir, path, dir != CWD) {
        Ok(f) => f,
        Err(2) => return Some(vec![]),
        Err(_) => return None,
    };
    let st = file.stat().ok()?;
    if file.0 < 3 || !(0..=65536).contains(&st.size) { return None; }
    let mut contents = vec![0; st.size as usize];
    fs::pread(file.0, 0, &mut contents).ok()?;
    Some(contents)
}

pub fn environment(o: &Options) -> Option<()> {
    if o.no_ignore { return Some(()); }
    let home = rt::getenv(b"HOME")?;
    let default = [home, b"/.config"].concat();
    let config = rt::getenv(b"XDG_CONFIG_HOME").unwrap_or(&default);
    if !config.starts_with(b"/") || !home.starts_with(b"/") { return None; }
    let absent = |p: &[u8]| sys::do_stat(p, false).is_none() && sys::errno() == 2;
    if !absent(&[config, b"/fd/ignore"].concat()) { return None; }
    if o.no_vcs { return Some(()); }
    if !absent(&[config, b"/git/ignore"].concat()) { return None; }
    for path in [&[home, b"/.gitconfig"].concat()[..], &[config, b"/git/config"].concat(), b"/etc/gitconfig"] {
        if absent(path) { continue; }
        let mut bytes = read(CWD, path)?;
        bytes.make_ascii_lowercase();
        if rt::memmem(&bytes, b"excludesfile").is_some() { return None; }
    }
    Some(())
}

#[derive(Default)]
pub struct Level {
    at: usize, repo: bool, files: [Vec<(Glob, bool)>; 4],
}

// Standard linked worktree, with a shared .git/info/exclude. Reject arbitrary redirects.
fn worktree(dir: i32) -> Option<Vec<u8>> {
    let pointer = read(dir, b".git")?;
    let gitdir = pointer.strip_prefix(b"gitdir: /")?;
    let gitdir = gitdir.strip_suffix(b"\n").unwrap_or(gitdir);
    if gitdir.iter().any(|c| c.is_ascii_control()) || gitdir.split(|&c| c == b'/').any(|p| matches!(p, b"" | b"." | b"..")) { return None; }
    let parent = path::dir(gitdir);
    if !parent.ends_with(b"/.git/worktrees") { return None; }
    let common = path::dir(parent);
    let root = fs::open(CWD, b"/", fs::DIRECTORY | fs::PATH, 0).ok()?;
    let git = root.source_dir(common, fs::PATH).ok()?;
    let link = [&gitdir[common.len() + 1..], b"/commondir"].concat();
    if !matches!(&read(git.0, &link)?[..], b"../.." | b"../..\n") { return None; }
    read(git.0, b"info/exclude")
}

fn lines(rules: &mut Vec<(Glob, bool)>, contents: &[u8]) -> Option<()> {
    core::str::from_utf8(contents).ok()?;
    for line in contents.split(|&c| c == b'\n') {
        let mut s = line.strip_suffix(b"\r").unwrap_or(line);
        if s.starts_with(b"#") { continue; }
        while s.last().is_some_and(u8::is_ascii_whitespace) { s = &s[..s.len() - 1]; }
        if s.is_empty() { continue; }
        let ignore = !s.starts_with(b"!");
        s = s.strip_prefix(b"!").unwrap_or(s);
        if rules.len() >= 1024 || s.contains(&0) { return None; }
        rules.push((Glob::exclude(s)?, ignore));
    }
    Some(())
}

// The parent path is canonical. Everything below the root keeps its spelling across symlinks.
pub fn parents(o: &Options, path: &[u8]) -> Option<Vec<Arc<Level>>> {
    let mut levels = vec![];
    if !o.no_ignore && (!o.no_parents || !o.no_vcs && !o.no_repo) {
        for (i, &c) in path[..path.len() - 1].iter().enumerate() {
            if c != b'/' { continue; }
            let dir = fs::open(CWD, &path[..=i], fs::PATH | fs::DIRECTORY, 0).ok()?;
            enter(o, &mut levels, dir.0, i + 1, None)?;
        }
    }
    Some(levels)
}

pub fn enter(o: &Options, levels: &mut Vec<Arc<Level>>, dir: i32, at: usize, list: Option<&[u8]>) -> Option<()> {
    if o.no_ignore { return Some(()); }
    let has = |name: &[u8]| list.is_none_or(|l| rt::memmem(l, name).is_some());
    let mut level = Level { at, ..Default::default() };
    let mut git = false;
    let local = list.is_some() || !o.no_parents;
    if !o.no_vcs {
        for name in [b".git\0".as_slice(), b".jj\0"] {
            if !has(name) { continue; }
            match sys::stat_at(dir, name, false) {
                Ok(s) if fs::kind(&s) == sys::S_IFDIR => {
                    level.repo = true;
                    git = name == b".git\0";
                    break;
                }
                Ok(s) if name == b".git\0" && fs::kind(&s) == sys::S_IFREG => {
                    level.repo = true;
                    if local { lines(&mut level.files[3], &worktree(dir)?)?; }
                    break;
                }
                Err(2) => (),
                _ => return None,
            }
        }
    }
    if local {
        let in_repo = level.repo || o.no_repo || levels.iter().any(|l| l.repo);
        for (i, name) in [b".fdignore\0".as_slice(), b".ignore\0", b".gitignore\0", b".git/info/exclude\0"].iter().enumerate() {
            if i >= 2 && (o.no_vcs || !in_repo) { break; }
            if if i == 3 { git } else { has(name) } {
                lines(&mut level.files[i], &read(dir, &name[..name.len() - 1])?)?;
            }
        }
    }
    if level.repo || level.files.iter().any(|f| !f.is_empty()) { levels.push(Arc::new(level)); }
    Some(())
}

pub fn skips(o: &Options, levels: &[Arc<Level>], path: &[u8], start: usize, name: &[u8], dir: bool) -> bool {
    if o.exclude.iter().any(|p| p.matches(&path[start..], name, dir)) { return true; }
    // File kind outranks proximity. Within a kind the closest file and then its last match win.
    for k in 0..4 {
        for level in levels.iter().rev() {
            for (glob, ignore) in level.files[k].iter().rev() {
                if glob.matches(&path[level.at..], name, dir) { return *ignore; }
            }
            if k >= 2 && level.repo && !o.no_repo { break; }
        }
    }
    !o.hidden && name.starts_with(b".") && !name.ends_with(b".")
}
