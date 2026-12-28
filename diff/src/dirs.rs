use super::*;
use alloc::borrow::Cow;
use compare::{same, Stats};
use core::cmp::Ordering;
use sys::{Stat, S_IFDIR, S_IFMT, S_IFREG};

const LINK: u32 = 0o120000;
type Ancestors = Vec<[Option<(u64, u64)>; 2]>;

fn kind(s: &Stat) -> u32 { s.mode & S_IFMT }
fn description(s: &Stat) -> Arg {
    match kind(s) {
        S_IFREG if s.size == 0 => b"regular empty file",
        S_IFREG => b"regular file", S_IFDIR => b"directory", LINK => b"symbolic link",
        sys::S_IFIFO => b"fifo", 0o140000 => b"socket", 0o020000 => b"character special file",
        0o060000 => b"block special file", _ => b"weird file",
    }
}

fn join(dir: &[u8], name: &[u8]) -> Bytes {
    let end = dir.iter().rposition(|&b| b != b'/').map_or(0, |i| i + 1);
    [&dir[..end], b"/", name].concat()
}
fn list(path: &[u8]) -> Result<Bytes, i32> {
    let dir = Input::open(path)?;
    sys::list(dir.0).map_err(|(_, e)| e)
}
fn link(path: &[u8]) -> Result<Bytes, i32> {
    let mut b = Bytes::with_capacity(4096);
    let n = unsafe { rt::call(89, sys::cstr(path).as_ptr() as usize, b.as_mut_ptr() as usize, b.capacity(), 0, 0, 0) };
    if n < 0 { return Err(-n as i32); }
    unsafe { b.set_len(n as usize); }
    Ok(b)
}

fn folded(mut s: &[u8]) -> impl Iterator<Item = u32> + '_ {
    core::iter::from_fn(move || {
        let &c = s.first()?;
        if c < 128 || !locale::cur(0).utf8 { s = &s[1..]; return Some(c.to_ascii_lowercase() as u32); }
        let (c, n) = locale::decode(s, 0, true);
        s = &s[n..];
        Some(locale::lower(c))
    })
}

impl Diff {
    // In a list of comparisons GNU keeps each side's open directory
    // after looking up a file by basename. Display names do not change.
    pub fn path<'a>(&self, k: usize, name: &'a [u8], depth: usize) -> Cow<'a, [u8]> {
        let Some(root) = self.roots.as_ref().map(|r| &r[k]).filter(|r| !r.is_empty()) else { return Cow::Borrowed(name); };
        if name == b"-" { return Cow::Borrowed(name); }
        let i = name.iter().enumerate().rev().filter(|(_, b)| **b == b'/').nth(depth).map_or(0, |(i, _)| i + 1);
        Cow::Owned(join(root, &name[i..]))
    }

    pub fn compare(&mut self, names: [&[u8]; 2], out: &mut Out) -> i32 {
        let mut st = [None, None];
        let mut errors = [0; 2];
        let used = self.used_stdin;
        self.used_stdin |= names.contains(&&b"-"[..]);
        for k in 0..2 {
            // A subsequent open of the first file reuses standard input.
            if used && names[k] == b"-" {
                if k == 1 { st[1] = st[0]; }
                if st[k].is_none() { errors[k] = 9; }
                continue;
            }
            if k == 1 && names[0] == names[1] {
                if st[0].is_none() {
                    if self.new[0] && errors[0] == sys::ENOENT { cli::say(&[&shell(names[0])]); return 2; }
                    return error(names[0], errors[0]);
                }
                st[1] = st[0]; break;
            }
            st[k] = if names[k] == b"-" { sys::do_fstat(0) } else { sys::do_stat(&self.path(k, names[k], 0), !self.nofollow) };
            if st[k].is_none() { errors[k] = sys::errno(); }
        }
        let mut trouble = false;
        for k in 0..2 {
            if errors[k] != 0 && !(self.new[k] && errors[k] == sys::ENOENT && st[1 - k].is_some()) {
                error(names[k], errors[k]); trouble = true;
            }
        }
        if trouble { return 2; }
        let dirs = st.map(|s| s.is_some_and(|s| kind(&s) == S_IFDIR));
        if dirs[0] && dirs[1] || dirs[0] && st[1].is_none() {
            return self.directory(names, st, &mut vec![], out);
        }
        if st[0].is_none() {
            if dirs[1] { return error(names[1], 21); }
            if let Some(s) = &mut st[1] {
                if kind(s) == LINK { return error(names[1], 40); }
                s.mtime = 0; s.mtimensec = 0;
            }
        }
        if dirs[0] || dirs[1] {
            let k = dirs[1] as usize;
            let dir = names[k];
            if self.nodir { return error(dir, 21); }
            if names[1 - k] == b"-" { cli::say(&[b"cannot compare '-' to a directory"]); return 2; }
            let name = cli::base(names[1 - k]);
            let root = self.path(k, dir, 0);
            if let Some(roots) = &mut self.roots { roots[k] = root.into_owned(); }
            let mut path = join(dir, name);
            let mut info = sys::do_stat(&self.path(k, &path, 0), !self.nofollow);
            if info.is_none() && self.nocase {
                if let Ok(entries) = list(self.roots.as_ref().map_or(dir, |r| &r[k])) {
                    if let Some(entry) = sys::entries(&entries).map(|(_, _, n)| &n[..n.len() - 1]).find(|n| self.order(n, name).is_eq()) {
                        path = join(dir, entry); info = sys::do_stat(&self.path(k, &path, 0), !self.nofollow);
                    }
                }
            }
            if info.is_none() && !(self.new[k] && sys::errno() == sys::ENOENT) { return error(&path, sys::errno()); }
            if info.is_some_and(|s| kind(&s) == S_IFDIR) { cli::say(&[&path, b": Is a directory"]); return 2; }
            st[k] = info;
            let pair = if k == 0 { [&path[..], names[1]] } else { [names[0], &path] };
            self.pair(pair, st, &mut vec![], out)
        } else { self.pair(names, st, &mut vec![], out) }
    }

    fn pair(&mut self, names: [&[u8]; 2], st: Stats, parents: &mut Ancestors, out: &mut Out) -> i32 {
        let nested = !parents.is_empty();
        let Some(a) = st[0].or(st[1]) else { return 2; };
        let b = st[1].unwrap_or(a);
        if kind(&a) == S_IFDIR && kind(&b) == S_IFDIR {
            if self.recursive { return self.directory(names, st, parents, out); }
            if self.assist { out.put(b" "); }
            out.put(b"Common subdirectories: "); out.put(&shell(names[0])); out.put(b" and "); out.put(&shell(names[1])); out.put(b"\n");
            return 0;
        }
        if kind(&a) == LINK && kind(&b) == LINK {
            if let Some(k) = st.iter().position(Option::is_none) {
                return error(names[k], if parents.last().is_some_and(|p| p[k].is_none()) { 9 } else { sys::ENOENT });
            }
            let x = match link(&self.path(0, names[0], parents.len())) { Ok(x) => x, Err(e) => return error(names[0], e) };
            let y = match link(&self.path(1, names[1], parents.len())) { Ok(y) => y, Err(e) => return error(names[1], e) };
            if x == y { return self.report(out, names, false, false); }
            if self.assist { out.put(b" "); }
            out.put(b"Symbolic links "); out.put(&q(names[0])); out.put(b" -> "); out.put(&q(&x));
            out.put(b" and "); out.put(&q(names[1])); out.put(b" -> "); out.put(&q(&y)); out.put(b" differ\n");
            return 1;
        }
        if (nested || kind(&a) == LINK || kind(&b) == LINK) && (kind(&a) != S_IFREG || kind(&b) != S_IFREG) && !same(&st) {
            if self.assist { out.put(b" "); }
            for (k, s) in [a, b].iter().enumerate() {
                out.put(if k == 0 { b"File " } else { b" while file " });
                if let Some(label) = self.labels.get(k) { out.put(label); } else { out.put(&shell(names[k])); }
                out.put(b" is a "); out.put(description(s));
            }
            out.put(b"\n"); return 1;
        }
        self.regular(names, st, parents.len(), out)
    }

    fn order(&self, a: &[u8], b: &[u8]) -> Ordering {
        if self.nocase { folded(a).cmp(folded(b)) }
        else if locale::cur(1).iso { locale::compare(a, b, locale::cur(1)).then_with(|| a.cmp(b)) }
        else { a.cmp(b) }
    }

    fn directory(&mut self, dirs: [&[u8]; 2], st: Stats, parents: &mut Ancestors, out: &mut Out) -> i32 {
        if self.style == Layout::Format { cli::say(&[b"-D option not supported with directories"]); return 2; }
        if same(&st) && !(self.style == Layout::Side && (!self.skip || self.assist)) { return 0; }
        let ids = st.map(|s| s.map(|s| (s.dev, s.ino)));
        let mut raw = [vec![], vec![]];
        for k in 0..2 {
            if st[k].is_none() || k == 1 && dirs[0] == dirs[1] && same(&st) { continue; }
            if parents.iter().any(|id| id[k] == ids[k]) {
                cli::say(&[&shell(dirs[k]), b": recursive directory loop"]); return 2;
            }
            raw[k] = match list(&self.path(k, dirs[k], parents.len())) { Ok(v) => v, Err(e) => return error(dirs[k], e) };
        }
        let start = if parents.is_empty() { self.start } else { None };
        let mut names = raw.each_ref().map(|v| {
            let mut entries: Vec<_> = sys::entries(v).map(|(_, _, n)| &n[..n.len() - 1])
                .filter(|&n| n != b"." && n != b".." && start.is_none_or(|s| if self.nocase { !self.order(n, s).is_lt() } else { n >= s })
                    && !self.exclude.iter().any(|p| p.matches(n))).collect();
            if !self.nocase && !locale::cur(1).iso { entries.sort_unstable(); }
            else { entries.sort_by(|a, b| self.order(a, b)); }
            entries
        });
        parents.push(ids);
        let mut at = [0, 0];
        let mut result = 0;
        while at[0] < names[0].len() || at[1] < names[1].len() {
            let mut pair = [0, 1].map(|k| names[k].get(at[k]).copied());
            let ord = match pair { [Some(a), Some(b)] => self.order(a, b), [None, _] => Ordering::Greater, _ => Ordering::Less };
            if self.nocase && ord.is_eq() && pair[0] != pair[1] {
                // Prefer an exact spelling within a run of equivalent names.
                let k = (pair[0] > pair[1]) as usize;
                let target = pair[1 - k].unwrap();
                let rest = &mut names[k][at[k]..];
                if let Some(i) = rest.iter().position(|&n| n >= target || !self.order(n, target).is_eq()) {
                    if rest[i] == target { rest[..=i].rotate_right(1); pair[k] = Some(target); }
                }
            }
            let have = [!ord.is_gt(), !ord.is_lt()];
            for k in 0..2 { at[k] += have[k] as usize; }
            let k = ord.is_gt() as usize;
            let name = pair[k].unwrap();
            if !ord.is_eq() && !self.new[1 - k] {
                if self.assist { out.put(b" "); }
                out.put(b"Only in "); out.put(&shell(dirs[k])); out.put(b": "); out.put(&shell(name)); out.put(b"\n");
                result = result.max(1);
                continue;
            }
            let paths = [join(dirs[0], name), join(dirs[1], if ord.is_eq() { pair[1].unwrap() } else { name })];
            let mut info = [None, None];
            let mut failed = false;
            for i in 0..2 {
                if have[i] {
                    info[i] = sys::do_stat(&self.path(i, &paths[i], parents.len()), !self.nofollow);
                    if info[i].is_none() {
                        result = error(&paths[i], sys::errno()); failed = true; break;
                    }
                }
            }
            if !failed { result = result.max(self.pair([&paths[0], &paths[1]], info, parents, out)); }
        }
        parents.pop();
        result
    }
}
