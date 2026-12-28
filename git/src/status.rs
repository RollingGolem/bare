// git status, and files that Git doesn't know.
use crate::{log, other, pairs::*, repo::*, show::quote};
use alloc::{collections::BTreeMap, sync::Arc};
use bare::{prelude::*, rt, sys, thread};

// ---- .gitignore ----
struct Rule { not: bool, dir: bool, /** Only the name counts. */ name: bool, pat: Vec<u8> }
struct Rules { up: Option<Arc<Rules>>, /** Length of the folder's path that they are for, with a slash. */ base: usize, list: Vec<Rule> }
fn rules(t: &[u8], base: usize, up: Option<Arc<Rules>>) -> Arc<Rules> {
    let mut list = vec![];
    for l in t.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(t).split(|c| *c == b'\n') {
        let mut l = l.strip_suffix(b"\r").unwrap_or(l);
        while l.last() == Some(&b' ') && !(l.len() > 1 && l[l.len() - 2] == b'\\') { l = &l[..l.len() - 1]; }
        if l.is_empty() || l[0] == b'#' { continue; }
        let not = l[0] == b'!';
        if not { l = &l[1..]; }
        let dir = l.len() > 1 && l.ends_with(b"/");
        if dir { l = &l[..l.len() - 1]; }
        let name = !l.contains(&b'/');
        list.push(Rule { not, dir, name, pat: l.strip_prefix(b"/").unwrap_or(l).to_vec() });
    }
    Arc::new(Rules { up, base, list })
}
/// Shell patterns in which only `**` goes beyond a slash.
pub fn wild(p: &[u8], t: &[u8], fold: bool) -> bool {
    let low = |c: u8| if fold { c.to_ascii_lowercase() } else { c };
    let (mut i, mut k) = (0, 0);
    while i < p.len() {
        match p[i] {
            b'*' => {
                let from = i;
                while p.get(i) == Some(&b'*') { i += 1; }
                let deep = i - from == 2 && (from == 0 || p[from - 1] == b'/') && (i == p.len() || p[i] == b'/');
                if deep && i == p.len() { return true; }
                if deep { if wild(&p[i + 1..], &t[k..], fold) { return true; } return (k..t.len()).any(|j| t[j] == b'/' && wild(&p[i + 1..], &t[j + 1..], fold)); }
                let end = k + sys::find_byte(&t[k..], b'/').unwrap_or(t.len() - k);
                if i == p.len() { return end == t.len(); }
                return (k..=end).any(|j| wild(&p[i..], &t[j..], fold));
            }
            _ if k >= t.len() => return false,
            b'?' => { if t[k] == b'/' { return false; } i += 1; k += 1; }
            b'[' => {
                let c = t[k];
                if c == b'/' { return false; }
                i += 1;
                let not = matches!(p.get(i), Some(b'!' | b'^'));
                if not { i += 1; }
                let (from, mut hit) = (i, false);
                loop {
                    let Some(&x) = p.get(i) else { return false };
                    if x == b']' && i > from { i += 1; break; }
                    if x == b'[' && p.get(i + 1) == Some(&b':') {
                        let Some(e) = sys::find(&p[i..], b":]") else { return false };
                        hit |= match &p[i + 2..i + e] { b"alpha" => c.is_ascii_alphabetic(), b"digit" => c.is_ascii_digit(), b"alnum" => c.is_ascii_alphanumeric(), b"upper" => c.is_ascii_uppercase() || fold && c.is_ascii_lowercase(), b"lower" => c.is_ascii_lowercase() || fold && c.is_ascii_uppercase(), b"space" => c.is_ascii_whitespace() || c == 11, b"punct" => c.is_ascii_punctuation(), b"xdigit" => c.is_ascii_hexdigit(), _ => return false };
                        i += e + 2;
                        continue;
                    }
                    let mut a = x;
                    if a == b'\\' { i += 1; match p.get(i) { Some(x) => a = *x, None => return false } }
                    i += 1;
                    let mut b = a;
                    if p.get(i) == Some(&b'-') && p.get(i + 1).is_some_and(|x| *x != b']') { i += 1; b = p[i]; if b == b'\\' { i += 1; match p.get(i) { Some(x) => b = *x, None => return false } } i += 1; }
                    hit |= a <= c && c <= b || fold && (a <= c.to_ascii_lowercase() && c.to_ascii_lowercase() <= b || a <= c.to_ascii_uppercase() && c.to_ascii_uppercase() <= b);
                }
                if hit == not { return false; }
                k += 1;
            }
            mut c => { if c == b'\\' { i += 1; match p.get(i) { Some(x) => c = *x, None => return false } } if low(c) != low(t[k]) { return false; } i += 1; k += 1; }
        }
    }
    k == t.len()
}
fn ignored(mut r: Option<&Arc<Rules>>, path: &[u8], dir: bool, fold: bool) -> bool {
    let name = &path[rt::memrchr(path, b'/').map_or(0, |k| k + 1)..];
    while let Some(x) = r {
        if let Some(l) = x.list.iter().rev().find(|l| (dir || !l.dir) && if l.name { wild(&l.pat, name, fold) } else { path.len() > x.base && wild(&l.pat, &path[x.base..], fold) }) { return !l.not; }
        r = x.up.as_ref();
    }
    false
}
// ---- files that aren't in the index ----
struct Seek<'a> { r: &'a Repo, ix: &'a Index, want: &'a Paths, /** Every file, not whole folders. */ all: bool, fold: bool, root: i32 }
struct Folder { path: Vec<u8>, rules: Arc<Rules>, /** Has files that Git knows. */ known: bool, found: Vec<Vec<u8>>, more: Vec<Folder> }
impl Seek<'_> {
    fn list(&self, d: &[u8]) -> Option<Vec<u8>> {
        let fd = unsafe { rt::call(257, self.root as usize, if d.is_empty() { b".\0".to_vec() } else { sys::cstr(d) }.as_ptr() as usize, 0o200000 | sys::O_CLOEXEC as usize, 0, 0, 0) as i32 }; // openat
        if fd < 0 { return None; }
        let l = sys::list(fd).ok();
        unsafe { sys::close(fd) };
        l
    }
    fn rules_in(&self, d: &[u8], list: &[u8], up: &Arc<Rules>) -> Arc<Rules> {
        if !sys::entries(list).any(|e| e.2 == b".gitignore\0") { return up.clone(); }
        match sys::read_file(&[&self.r.root[..], b"/", d, b".gitignore"].concat()) { Ok(t) => rules(&t, d.len(), Some(up.clone())), Err(_) => up.clone() }
    }
    fn is_known(&self, p: &[u8], dir: bool) -> bool {
        let q = if dir { [p, b"/"].concat() } else { p.to_vec() };
        let (a, b) = self.ix.under(&q);
        if a < b && (dir || self.ix.files[a].path == p) { return true; }
        self.fold && self.ix.files.iter().any(|f| f.path.len() >= q.len() && f.path[..q.len()].eq_ignore_ascii_case(&q) && (dir || f.path.len() == q.len()))
    }
    fn kind(&self, k: u8, p: &[u8]) -> u8 { if k != 0 { return k; } match sys::stat_at(self.root, &sys::cstr(p), false) { Ok(s) => (s.mode >> 12) as u8, Err(_) => 0 } }
    /// Whether there is anything in an unknown folder that isn't ignored.
    fn filled(&self, d: &[u8], up: &Arc<Rules>) -> bool {
        let Some(l) = self.list(d) else { return false };
        let ru = self.rules_in(d, &l, up);
        let mut dirs = vec![];
        for (_, k, n) in sys::entries(&l) {
            let n = &n[..n.len() - 1];
            if matches!(n, b"." | b".." | b".git") { continue; }
            let p = [d, n].concat();
            match self.kind(k, &p) { 4 => dirs.push(p), 8 | 10 => if !ignored(Some(&ru), &p, false, self.fold) { return true; }, _ => {} }
        }
        dirs.into_iter().any(|p| !ignored(Some(&ru), &p, true, self.fold) && (self.nested(&p) || self.filled(&[&p[..], b"/"].concat(), &ru)))
    }
    /// Whether it's a repository of its own.
    fn nested(&self, p: &[u8]) -> bool { let s = |n: &[u8]| sys::stat_at(self.root, &sys::cstr(&[p, b"/.git", n].concat()), true); s(b"").is_ok_and(|x| x.mode & 0o170000 == sys::S_IFREG || [&b"/HEAD"[..], b"/objects", b"/refs"].iter().all(|n| s(n).is_ok())) }
    fn look(&self, f: &mut Folder) {
        let Some(l) = self.list(&f.path) else { return };
        let ru = self.rules_in(&f.path, &l, &f.rules);
        for (_, k, n) in sys::entries(&l) {
            let n = &n[..n.len() - 1];
            if matches!(n, b"." | b".." | b".git") { continue; }
            let p = [&f.path[..], n].concat();
            match self.kind(k, &p) {
                4 => {
                    let known = f.known && self.is_known(&p, true);
                    if !inside(self.want, &p) || ignored(Some(&ru), &p, true, self.fold) { continue; }
                    let q = [&p[..], b"/"].concat();
                    // A submodule, or, as in Git, a folder where a file used to be, doesn't count as unknown itself.
                    let taken = f.known && !known && self.is_known(&p, false);
                    if taken && self.ix.files.get(self.ix.under(&p).0).is_some_and(|x| x.path == p && x.mode == 0o160000) { continue; }
                    if !known && self.nested(&p) { if !taken && wanted(self.want, &p) { f.found.push(q); } }
                    else if known || self.all || !wanted(self.want, &p) { f.more.push(Folder { path: q, rules: ru.clone(), known, found: vec![], more: vec![] }); }
                    else if !taken && self.filled(&q, &ru) { f.found.push(q); }
                }
                8 | 10 => if wanted(self.want, &p) && !(f.known && self.is_known(&p, false)) && !ignored(Some(&ru), &p, false, self.fold) { f.found.push(p); },
                _ => {}
            }
        }
    }
}
pub fn unknown(r: &Repo, ix: &Index, want: &Paths, all: bool) -> Vec<Vec<u8>> {
    // Git has something to say about paths that aren't there.
    if want.iter().any(|p| sys::do_stat(&[&r.root[..], b"/", p].concat(), false).is_none()) { other() }
    let home = rt::getenv(b"HOME").unwrap_or(b"");
    let file = match r.get("core.excludesfile") { Some(f) => match f.strip_prefix(b"~/") { Some(f) => [home, b"/", f].concat(), None => f.to_vec() }, None => match rt::getenv(b"XDG_CONFIG_HOME").filter(|x| !x.is_empty()) { Some(x) => [x, b"/git/ignore"].concat(), None => [home, b"/.config/git/ignore"].concat() } };
    let a = rules(&sys::read_file(&file).unwrap_or_default(), 0, None);
    let b = rules(&sys::read_file(&[&r.common[..], b"/info/exclude"].concat()).unwrap_or_default(), 0, Some(a));
    let root = unsafe { sys::open(sys::cstr(&r.root).as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) };
    let s = Seek { r, ix, want, all, fold: r.is("core.ignorecase", false), root };
    let mut out = vec![];
    let mut now = vec![Folder { path: vec![], rules: b, known: true, found: vec![], more: vec![] }];
    while !now.is_empty() {
        thread::each(&mut now, 40, &|f| s.look(f));
        let mut next = vec![];
        for f in now { out.extend(f.found); next.extend(f.more); }
        now = next;
    }
    unsafe { sys::close(root) };
    out.sort();
    out
}
/// A path as seen from a folder.
pub fn from_here(prefix: &[u8], p: &[u8]) -> Vec<u8> {
    if prefix.is_empty() { return p.to_vec(); }
    let same = prefix.iter().zip(p).take_while(|(a, b)| a == b).count();
    let k = rt::memrchr(&prefix[..same], b'/').map_or(0, |k| k + 1);
    let o = [b"../".repeat(rt::count(&prefix[k..], b'/')), p[k..].to_vec()].concat();
    if o.is_empty() { b"./".to_vec() } else { o }
}
#[derive(Default)]
struct Line { x: u8, y: u8, from: Option<Vec<u8>>, stages: u8 }
pub fn main(r: &Repo, args: &[&[u8]], o: &mut Vec<u8>) -> i32 {
    let (mut short, mut plain, mut branch, mut files, mut null, mut names, mut dashes) = (false, false, false, 1, false, vec![], false);
    for a in args {
        if dashes { names.push(*a); continue; }
        match *a {
            b"--" => dashes = true, b"-s" | b"--short" => (short, plain) = (true, false), b"--porcelain" | b"--porcelain=v1" | b"--porcelain=1" => (short, plain) = (false, true), b"-b" | b"--branch" => branch = true, b"-sb" | b"-bs" => (short, plain, branch) = (true, false, true),
            b"-z" | b"--null" => null = true, b"--no-branch" => branch = false, b"--untracked-files" | b"-u" | b"-uall" | b"--untracked-files=all" => files = 2, b"-uno" | b"--untracked-files=no" => files = 0, b"-unormal" | b"--untracked-files=normal" => files = 1, b"-su" => (short, plain, files) = (true, false, 2), b"--long" => { short = false; plain = false; } b"--no-renames" => other(),
            a if a.first() == Some(&b'-') => other(),
            a => names.push(a),
        }
    }
    if null && !short { plain = true; }
    let want = crate::paths(r, &names);
    let ix = Index::read(r);
    if crate::attributes(r, &ix) { other() }
    let (head, tip) = r.head();
    let long = !short && !plain;
    let busy = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-apply", "rebase-merge", "BISECT_LOG", "sequencer"].iter().any(|f| r.has_file(f.as_bytes()));
    if long && (busy || head.is_none() || tip.is_none() || ix.conflicts()) { other() }
    let (disk, touched) = changed(r, &ix, &want);
    // The original writes the new times down, so that nobody has to read these files again.
    if touched > 0 { other() }
    let mut m: BTreeMap<Vec<u8>, Line> = BTreeMap::new();
    for f in &ix.files { if f.stage > 0 && wanted(&want, f.path) { m.entry(f.path.to_vec()).or_default().stages |= 1 << (f.stage - 1); } }
    let tree = tip.map(|t| r.commit(&t).tree);
    for p in renames(r, staged(r, tree, &ix, &want)) { if p.status == b'U' { continue; } let l = m.entry(p.path).or_default(); l.x = p.status; if p.status == b'R' { l.from = Some(p.from); } }
    for (i, mode) in &disk { let f = &ix.files[*i]; m.entry(f.path.to_vec()).or_default().y = if *mode == 0 { b'D' } else if (mode ^ f.mode) & 0o170000 != 0 { b'T' } else { b'M' }; }
    let new = if files == 0 { vec![] } else { unknown(r, &ix, &want, files == 2) };
    let here = |p: &[u8]| if plain { p.to_vec() } else { from_here(&r.prefix, p) };
    if long { return in_words(r, &head.unwrap(), &tip.unwrap(), &m, &new, files > 0, !disk.is_empty(), o); }
    let end = if null { 0 } else { b'\n' };
    if branch {
        o.extend_from_slice(b"## ");
        match &head {
            None => o.extend_from_slice(b"HEAD (no branch)"),
            Some(h) => {
                if tip.is_none() { o.extend_from_slice(b"No commits yet on "); }
                let b = h.strip_prefix(b"refs/heads/").unwrap_or(h);
                o.extend_from_slice(b);
                if let Some(u) = r.upstream(b) {
                    o.extend([b"...", brief(&u)].concat());
                    match (tip, r.follow(&u).and_then(|x| x.1)) {
                        (Some(a), Some(b)) => { let (x, y) = log::apart(r, a, b); o.extend(match (x, y) { (0, 0) => String::new(), (x, 0) => format!(" [ahead {}]", x), (0, y) => format!(" [behind {}]", y), (x, y) => format!(" [ahead {}, behind {}]", x, y) }.bytes()); }
                        (_, None) => o.extend_from_slice(b" [gone]"),
                        _ => other(),
                    }
                }
            }
        }
        o.push(end);
    }
    let name = |p: &[u8]| if null { p.to_vec() } else { quote(r, &here(p), true) };
    for (p, l) in &m {
        if l.stages > 0 { o.extend(["DD", "AU", "UD", "UA", "DU", "AA", "UU"][l.stages as usize - 1].bytes()); o.push(b' '); o.extend(name(p)); o.push(end); continue; }
        o.extend([if l.x == 0 { b' ' } else { l.x }, if l.y == 0 { b' ' } else { l.y }, b' ']);
        match &l.from { Some(f) if null => { o.extend_from_slice(p); o.push(0); o.extend_from_slice(f); } Some(f) => { o.extend(name(f)); o.extend_from_slice(b" -> "); o.extend(name(p)); } None => o.extend(name(p)) }
        o.push(end);
    }
    for p in &new { o.extend_from_slice(b"?? "); o.extend(name(p)); o.push(end); }
    0
}
/// A reference without what goes without saying.
pub fn brief(n: &[u8]) -> &[u8] { n.strip_prefix(b"refs/heads/").or_else(|| n.strip_prefix(b"refs/remotes/")).or_else(|| n.strip_prefix(b"refs/tags/")).unwrap_or(n) }
fn in_words(r: &Repo, head: &[u8], tip: &crate::store::Oid, m: &BTreeMap<Vec<u8>, Line>, new: &[Vec<u8>], files: bool, dirty: bool, o: &mut Vec<u8>) -> i32 {
    let b = head.strip_prefix(b"refs/heads/").unwrap_or(head);
    o.extend([b"On branch ", b, b"\n"].concat());
    if r.config.iter().any(|c| c.0.ends_with(b".pushremote") || c.0 == b"remote.pushdefault" || c.0 == b"push.default") { other() }
    if let Some(u) = r.upstream(b) {
        let n = String::from_utf8_lossy(brief(&u)).into_owned();
        let s = |n: usize| if n == 1 { "" } else { "s" };
        o.extend(match r.follow(&u).and_then(|x| x.1) {
            None => format!("Your branch is based on '{}', but the upstream is gone.\n  (use \"git branch --unset-upstream\" to fixup)\n\n", n),
            Some(t) => match log::apart(r, *tip, t) {
                (0, 0) => format!("Your branch is up to date with '{}'.\n\n", n),
                (a, 0) => format!("Your branch is ahead of '{}' by {} commit{}.\n  (use \"git push\" to publish your local commits)\n\n", n, a, s(a)),
                (0, a) => format!("Your branch is behind '{}' by {} commit{}, and can be fast-forwarded.\n  (use \"git pull\" to update your local branch)\n\n", n, a, s(a)),
                (a, c) => format!("Your branch and '{}' have diverged,\nand have {} and {} different commits each, respectively.\n  (use \"git pull\" if you want to integrate the remote branch with yours)\n\n", n, a, c),
            },
        }.bytes());
    }
    let name = |p: &[u8]| quote(r, &from_here(&r.prefix, p), false);
    let word = |c: u8| match c { b'A' => "new file:   ", b'D' => "deleted:    ", b'M' => "modified:   ", b'R' => "renamed:    ", _ => "typechange: " };
    if m.values().any(|l| l.x != 0) {
        o.extend_from_slice(b"Changes to be committed:\n  (use \"git restore --staged <file>...\" to unstage)\n");
        for (p, l) in m.iter().filter(|x| x.1.x != 0) { o.push(b'\t'); o.extend(word(l.x).bytes()); if let Some(f) = &l.from { o.extend(name(f)); o.extend_from_slice(b" -> "); } o.extend(name(p)); o.push(b'\n'); }
        o.push(b'\n');
    }
    if dirty {
        let gone = m.values().any(|l| l.y == b'D');
        o.extend(format!("Changes not staged for commit:\n  (use \"git add{} <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes in working directory)\n", if gone { "/rm" } else { "" }).bytes());
        for (p, l) in m.iter().filter(|x| x.1.y != 0) { o.push(b'\t'); o.extend(word(l.y).bytes()); o.extend(name(p)); o.push(b'\n'); }
        o.push(b'\n');
    }
    if !new.is_empty() {
        o.extend_from_slice(b"Untracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n");
        for p in new { o.push(b'\t'); o.extend(name(p)); o.push(b'\n'); }
        o.push(b'\n');
    }
    let ready = m.values().any(|l| l.x != 0);
    if !files && ready { o.extend_from_slice(b"Untracked files not listed (use -u option to show untracked files)\n"); }
    if !ready { o.extend_from_slice(if dirty { b"no changes added to commit (use \"git add\" and/or \"git commit -a\")\n" } else if !new.is_empty() { b"nothing added to commit but untracked files present (use \"git add\" to track)\n" } else if !files { b"nothing to commit (use -u to show untracked files)\n" } else { b"nothing to commit, working tree clean\n" }); }
    0
}
