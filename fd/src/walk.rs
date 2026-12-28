use alloc::sync::Arc;
use crate::{ignore::{self, Level}, pattern::{extension, Patterns}, Options};
use bare::{cli, fs::{self, Fd, Id, CWD, DIRECTORY}, path::{self, Links, Require}, prelude::*, rt, sys};

const NOFOLLOW: i32 = 0o400000;
const SORT: usize = 1000;
const LIMIT: usize = 16 << 20;

fn slash(mut p: Vec<u8>) -> Vec<u8> {
    if !p.is_empty() && !p.ends_with(b"/") { p.push(b'/'); }
    p
}

fn components(p: &[u8], strip: bool) -> impl Iterator<Item = (u8, &[u8])> {
    let p = if strip { p.strip_prefix(b"./").unwrap_or(p) } else { p };
    p.split(|&c| c == b'/').enumerate().filter_map(|(i, part)| Some(match part {
        b"" if i == 0 => (0, part),
        b"." if i == 0 => (1, part),
        b"" | b"." => return None,
        b".." => (2, part),
        _ => (3, part),
    }))
}

fn write(bytes: &[u8]) -> i32 {
    let Err(e) = sys::write_all(1, bytes) else { return 0 };
    // A broken pipe or a failed final buffer flush is silent.
    if e != 32 && bytes.len() > 8192 {
        let msg = format!("[fd error]: Could not write to output: {} (os error {e})\n", String::from_utf8_lossy(&sys::strerr(e)));
        let _ = sys::write_all(2, msg.as_bytes());
    }
    1
}

#[derive(Default)]
struct Results { bytes: Vec<u8>, count: usize }

impl Results {
    fn add(&mut self, prefix: &[u8], relative: &[u8], dir: bool) -> Option<()> {
        // Keep the protective ./ on leading dashes, even with --strip-cwd-prefix.
        let prefix = if prefix.is_empty() && relative.starts_with(b"-") { b"./" } else { prefix };
        if self.bytes.len() + prefix.len() + relative.len() + dir as usize + 1 > LIMIT { return None; }
        self.bytes.extend_from_slice(prefix);
        self.bytes.extend_from_slice(relative);
        if dir { self.bytes.push(b'/'); }
        self.bytes.push(0);
        self.count += 1;
        Some(())
    }

    fn write(mut self, o: &Options) -> i32 {
        let end = if o.null { 0 } else { b'\n' };
        if self.count > SORT && o.separator.is_none() && o.format.is_none() {
            if !o.null { for b in &mut self.bytes { if *b == 0 { *b = end; } } }
            return write(&self.bytes);
        }
        let mut records: Vec<_> = self.bytes.split(|&b| b == 0).take(self.count).collect();
        if self.count <= SORT { records.sort_unstable_by(|a, b| components(a, o.strip).cmp(components(b, o.strip))); }
        let mut buf = Vec::with_capacity(self.bytes.len().min(64 << 10));
        for record in records {
            if let Some(template) = o.format {
                format_path(template, record.strip_suffix(b"/").unwrap_or(record), &mut buf);
            } else if let Some(sep) = o.separator {
                let path = String::from_utf8_lossy(record);
                for (i, part) in path.as_bytes().split(|&c| c == b'/').enumerate() {
                    if i > 0 { buf.extend_from_slice(sep); }
                    buf.extend_from_slice(part);
                }
            } else { buf.extend_from_slice(record); }
            buf.push(end);
            if buf.len() >= 64 << 10 {
                if write(&buf) != 0 { return 1; }
                buf.clear();
            }
        }
        write(&buf)
    }
}

fn format_path(mut fmt: &[u8], path: &[u8], buf: &mut Vec<u8>) {
    let name = cli::base(path);
    let stem = rt::memrchr(name, b'.').filter(|&k| k != 0).map_or(name, |k| &name[..k]);
    while !fmt.is_empty() {
        let (value, rest) = match fmt {
            [b'{', b'}', rest @ ..] => (path, rest),
            [b'{', b'/', b'}', rest @ ..] => (name, rest),
            [b'{', b'/', b'.', b'}', rest @ ..] => (if stem == b"." { &b""[..] } else { stem }, rest),
            [b'{', b'/', b'/', b'}', rest @ ..] => (path::dir(path), rest),
            [b'{', b'.', b'}', rest @ ..] => {
                let parent = &path[..path.len() - name.len()];
                if parent.starts_with(b"/") { buf.push(b'/'); }
                for part in parent.split(|&b| b == b'/').filter(|s| !matches!(*s, b"" | b".")) {
                    buf.extend_from_slice(part);
                    buf.push(b'/');
                }
                (if matches!(parent, b"" | b"./") && stem == b"." { &b""[..] } else { stem }, rest)
            }
            [b'{', b'{', rest @ ..] | [b'}', b'}', rest @ ..] => (&fmt[..1], rest),
            _ => fmt.split_at(1),
        };
        buf.extend_from_slice(value);
        fmt = rest;
    }
}

fn empty(dir: i32, name: &[u8], follow: bool) -> bool {
    let Ok(d) = fs::open(dir, name, DIRECTORY | if follow { 0 } else { NOFOLLOW }, 0) else { return false };
    let mut buf = [0; 512];
    loop {
        let n = unsafe { rt::call(217, d.0 as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) };
        if n <= 0 { return n == 0; }
        if sys::entries(&buf[..n as usize]).any(|(_, _, s)| !matches!(s, b".\0" | b"..\0")) { return false; }
    }
}

struct Walk<'a> {
    o: &'a Options, patterns: &'a mut Patterns, results: &'a mut Results,
    path: Vec<u8>, start: usize, shown: Vec<u8>, full: Vec<u8>,
    levels: Vec<Arc<Level>>, ancestors: Vec<Id>,
}

impl Walk<'_> {
    fn matches(&mut self, dir: i32, name0: &[u8], kind: u8) -> bool {
        let o = self.o;
        if o.types != 0 && (1 << kind) & o.types == 0 { return false; }
        let name = &name0[..name0.len() - 1];
        if !o.extensions.is_empty() && !o.extensions.iter().any(|s| extension(name, s)) { return false; }
        let hit = if o.full {
            let base = self.full.len();
            self.full.extend_from_slice(&self.path[self.start..]);
            let hit = self.patterns.matches(&self.full);
            self.full.truncate(base);
            hit
        } else { self.patterns.matches(name) };
        if !hit { return false; }
        if o.executable && kind != 4 && sys::faccessat(dir, name0, 1, 0) != 0 { return false; }
        if let Some((min, max)) = o.size {
            if kind != 8 && !(kind == 10 && sys::stat_at(dir, name0, true).is_ok_and(|s| fs::kind(&s) == sys::S_IFREG)) { return false; }
            let Ok(st) = sys::stat_at(dir, name0, o.follow) else { return false; };
            return (min..=max).contains(&(st.size as u64)) && (!o.empty || kind == 8 && st.size == 0);
        }
        !o.empty || match kind {
            4 => empty(dir, name, o.follow),
            8 => sys::stat_at(dir, name0, o.follow).is_ok_and(|s| s.size == 0),
            _ => false,
        }
    }

    fn visit(&mut self, dir: Fd, depth: usize, threads: usize) -> Option<()> {
        if depth > 128 { return None; }
        let o = self.o;
        let entries = dir.entries(8 << 20)?;
        let prev = self.levels.len();
        let at = self.path.len();
        ignore::enter(o, &mut self.levels, dir.0, at, Some(&entries))?;
        if o.follow || o.xdev { self.ancestors.push(fs::id(&dir.stat().ok()?)); }
        let count = threads.min(entries.len() / 2048);
        if count < 2 {
            self.scan(&dir, &entries, depth, threads)?;
        } else {
            // Share the first wide directory, with each worker walking its own subtrees.
            let mut jobs = vec![];
            let (mut begin, mut end) = (0, 0);
            let part = entries.len().div_ceil(count);
            while end < entries.len() {
                end += u16::from_le_bytes([entries[end + 16], entries[end + 17]]) as usize;
                if end - begin >= part || end == entries.len() {
                    jobs.push((&entries[begin..end], None));
                    begin = end;
                }
            }
            bare::thread::each(&mut jobs, 1, &|(list, out)| {
                let mut patterns = self.patterns.clone();
                let mut results = Results::default();
                let mut branch = Walk {
                    o, patterns: &mut patterns, results: &mut results, start: self.start, path: self.path.clone(),
                    shown: self.shown.clone(), full: self.full.clone(), levels: self.levels.clone(), ancestors: self.ancestors.clone(),
                };
                if branch.scan(&dir, list, depth, 1).is_some() { *out = Some(results); }
            });
            for (_, part) in jobs {
                let mut part = part?;
                if self.results.bytes.len() + part.bytes.len() > LIMIT { return None; }
                self.results.count += part.count;
                self.results.bytes.append(&mut part.bytes);
            }
        }
        self.levels.truncate(prev);
        self.ancestors.pop();
        Some(())
    }

    fn scan(&mut self, dir: &Fd, entries: &[u8], depth: usize, threads: usize) -> Option<()> {
        let o = self.o;
        let at = self.path.len();
        for (_, mut kind, name0) in sys::entries(entries) {
            if matches!(name0, b".\0" | b"..\0") { continue; }
            let name = &name0[..name0.len() - 1];
            self.path.truncate(at);
            self.path.extend_from_slice(name);
            if self.path.len() >= 4096 || !self.patterns.supported(name) { return None; }
            if kind == 0 { kind = (sys::stat_at(dir.0, name0, false).ok()?.mode >> 12) as u8; }
            let mut descend = depth < o.max;
            if kind == 10 && o.follow || kind == 4 && o.xdev {
                match sys::stat_at(dir.0, name0, true) {
                    Ok(st) => {
                        if kind == 10 && self.ancestors.contains(&fs::id(&st)) { continue; }
                        kind = (st.mode >> 12) as u8;
                        if o.xdev && self.ancestors[0].0 != st.dev { descend = false; }
                    }
                    Err(2) if kind == 10 => (),
                    Err(20 | 40) if kind == 10 => continue,
                    _ => return None,
                }
            }
            let folder = kind == 4;
            // fd handles a dangling link as an ENOENT record outside the ignore walker.
            if !(kind == 10 && o.follow) && ignore::skips(o, &self.levels, &self.path, self.start, name, folder) { continue; }
            if folder && o.markers.iter().any(|m| sys::stat_at(dir.0, &[name, b"/", m].concat(), true).is_ok()) { continue; }
            if depth >= o.min && self.matches(dir.0, name0, kind) {
                if o.quiet { self.results.count = 1; break; }
                self.results.add(&self.shown, &self.path[self.start..], folder)?;
                if o.prune { continue; }
            }
            if folder && descend {
                let child = match fs::open(dir.0, name, DIRECTORY | if o.follow { 0 } else { NOFOLLOW }, 0) {
                    Ok(d) => d,
                    Err(2 | 13) => continue,
                    Err(_) => return None,
                };
                self.path.push(b'/');
                self.visit(child, depth + 1, threads)?;
                if o.quiet && self.results.count > 0 { break; }
            }
        }
        Some(())
    }
}

pub fn run(o: Options, mut patterns: Patterns) -> Option<i32> {
    if o.roots.len() > 1 && o.exclude.iter().any(|g| !g.name) { return None; }
    if (o.roots.len() > 1 || o.format.is_some()) && o.roots.iter().any(|r| r.ends_with(b"/.") || rt::memmem(r, b"//").is_some() || rt::memmem(r, b"/./").is_some()) { return None; }
    let base = if let Some(p) = o.base {
        if !sys::is_dir(p) {
            let why = format!("[fd error]: The '--base-directory' path {:?} is not a directory.\n", core::str::from_utf8(p).ok()?);
            sys::set_signal(sys::SIGPIPE, sys::SIG_IGN);
            let _ = sys::write_all(2, why.as_bytes());
            return Some(1);
        }
        path::resolve(p, Require::All, Links::Physical).ok()?
    } else { sys::cwd()? };
    let base = slash(base);
    let mut errors = vec![];
    let mut results = Results::default();
    let mut valid = false;
    for &root in &o.roots {
        let target = if root.starts_with(b"/") { root.to_vec() } else { [&base[..], root].concat() };
        if !sys::is_dir(&target) {
            errors.extend_from_slice(format!("[fd error]: Search path {:?} is not a directory.\n", core::str::from_utf8(root).ok()?).as_bytes());
            continue;
        }
        valid = true;
        if !patterns.error.is_empty() || o.max == 0 || o.quiet && results.count > 0 { continue; }
        let dir = match fs::open(CWD, &target, DIRECTORY, 0) {
            Ok(d) => d,
            Err(13) => continue,
            _ => return None,
        };
        if o.markers.iter().any(|m| sys::stat_at(dir.0, m, true).is_ok()) { continue; }
        let path = if matches!(root, b"." | b"./") { base.clone() } else {
            slash(path::resolve(&target, Require::All, Links::Physical).ok()?)
        };
        let shown = if o.absolute { path.clone() } else if o.strip { vec![] } else { slash(root.to_vec()) };
        let full = if !o.full { vec![] } else if o.absolute { path.clone() } else if root.starts_with(b"/") { shown.clone() } else {
            let mut r = root;
            while let Some(tail) = r.strip_prefix(b"./") { r = tail; }
            if r == b"." { r = b""; }
            slash([&base[..], r].concat())
        };
        if !patterns.supported(&full) { return None; }
        let levels = ignore::parents(&o, &path)?;
        let mut walk = Walk { o: &o, patterns: &mut patterns, results: &mut results, start: path.len(), path, shown, full, ancestors: vec![], levels };
        walk.visit(dir, 1, o.threads.min(8))?;
    }
    if !valid { errors.extend_from_slice(b"[fd error]: No valid search paths given.\n"); }
    if valid { errors.extend_from_slice(&patterns.error); }
    sys::set_signal(sys::SIGPIPE, sys::SIG_IGN);
    let _ = sys::write_all(2, &errors);
    if !valid || !patterns.error.is_empty() || o.quiet { return Some((results.count == 0) as i32); }
    Some(results.write(&o))
}
