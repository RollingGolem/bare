// The repository: where it is, its settings, names of commits, and the index.
use crate::{other, store::*};
use bare::{fs::Fd, prelude::*, proc, rt, sys::{self, Stat}};
pub type Parents = alloc::collections::BTreeMap<Oid, Vec<Oid>>;

pub struct Repo { pub root: Vec<u8>, /** Of this worktree. */ pub dir: Vec<u8>, /** Of all worktrees. */ pub common: Vec<u8>, /** From the root to where we are, with a slash at the end. */ pub prefix: Vec<u8>, pub config: Vec<(Vec<u8>, Vec<u8>)>, pub store: Store, /** Line ends may have to be converted. */ pub text: core::sync::atomic::AtomicBool, packed: &'static [u8] }

fn exists(p: &[u8]) -> Option<Stat> { sys::do_stat(p, true) }
fn join(a: &[u8], b: &[u8]) -> Vec<u8> { if b.first() == Some(&b'/') { b.to_vec() } else { [a, b"/", b].concat() } }
/// Without `.`, `..` and double slashes.
pub fn tidy(p: &[u8]) -> Option<Vec<u8>> {
    let mut o: Vec<&[u8]> = vec![];
    for c in p.split(|c| *c == b'/') { match c { b"" | b"." => {} b".." => { o.pop()?; } c => o.push(c) } }
    Some(o.join(&b'/'))
}
/// `section.sub.key` in small letters but for sub, and the value.
fn settings(t: &[u8], out: &mut Vec<(Vec<u8>, Vec<u8>)>) -> Option<()> {
    let mut sec: Vec<u8> = vec![];
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        if c.is_ascii_whitespace() { i += 1; continue; }
        if c == b'#' || c == b';' { while i < t.len() && t[i] != b'\n' { i += 1; } continue; }
        if c == b'[' {
            let from = i + 1;
            i = from;
            while i < t.len() && (t[i].is_ascii_alphanumeric() || t[i] == b'-' || t[i] == b'.') { i += 1; }
            sec = t[from..i].to_ascii_lowercase();
            while t.get(i) == Some(&b' ') { i += 1; }
            if t.get(i) == Some(&b'"') { sec.push(b'.'); i += 1; while *t.get(i)? != b'"' { if t[i] == b'\\' { i += 1; } if *t.get(i)? == b'\n' { return None; } sec.push(t[i]); i += 1; } i += 1; }
            if t.get(i) != Some(&b']') { return None; }
            i += 1;
            sec.push(b'.');
            continue;
        }
        let from = i;
        while i < t.len() && (t[i].is_ascii_alphanumeric() || t[i] == b'-') { i += 1; }
        if from == i || sec.is_empty() { return None; }
        let key = [&sec[..], &t[from..i].to_ascii_lowercase()].concat();
        while matches!(t.get(i), Some(b' ' | b'\t')) { i += 1; }
        if t.get(i) != Some(&b'=') { if !matches!(t.get(i), None | Some(b'\n' | b'\r' | b'#' | b';')) { return None; } out.push((key, b"true".to_vec())); continue; }
        i += 1;
        while matches!(t.get(i), Some(b' ' | b'\t')) { i += 1; }
        let (mut v, mut keep, mut q) = (vec![], 0, false);
        while i < t.len() {
            match t[i] {
                b'\n' if q => return None,
                b'\n' => break,
                b'#' | b';' if !q => { while i < t.len() && t[i] != b'\n' { i += 1; } break; }
                b'"' => { q = !q; keep = v.len(); }
                b'\\' => { i += 1; match t.get(i)? { b'\n' => {} b'n' => v.push(b'\n'), b't' => v.push(b'\t'), b'b' => v.push(8), c @ (b'"' | b'\\') => v.push(*c), _ => return None } keep = v.len(); }
                c => { v.push(c); if q || !c.is_ascii_whitespace() { keep = v.len(); } }
            }
            i += 1;
        }
        v.truncate(keep);
        out.push((key, v));
    }
    Some(())
}
pub fn yes(v: &[u8]) -> bool { !matches!(&v.to_ascii_lowercase()[..], b"false" | b"no" | b"off" | b"0" | b"") }
/// Settings that change what we do, with the values that we know. Any others are for the original.
const KNOWN: &[(&str, &[&str])] = &[("core.repositoryformatversion", &["0", "1"]), ("core.bare", &["false"]), ("core.logallrefupdates", &[]), ("core.symlinks", &["true", "false"]), ("core.ignorecase", &["true", "false"]), ("core.filemode", &["true", "false"]), ("core.pager", &[]), ("core.editor", &[]), ("core.hookspath", &[]), ("core.excludesfile", &[]), ("core.untrackedcache", &[]), ("core.autocrlf", &["false"]), ("core.sshcommand", &[]), ("core.quotepath", &["true", "false"]), ("core.compression", &[]), ("core.preloadindex", &[]), ("core.fsync", &[]), ("core.fsyncmethod", &[]), ("core.commitgraph", &["true", "false", "yes", "no", "on", "off", "1", "0", ""]), ("core.multipackindex", &["true"]), ("core.longpaths", &[]), ("core.precomposeunicode", &[]), ("core.splitindex", &["false"]), ("core.fsmonitor", &["false"]), ("core.sparsecheckout", &["false"]), ("core.sparsecheckoutcone", &[]), ("core.packedgitlimit", &[]), ("core.packedgitwindowsize", &[]), ("core.deltabasecachelimit", &[]), ("core.bigfilethreshold", &[]), ("core.askpass", &[]), ("core.commentchar", &[]),
    ("diff.algorithm", &["histogram", "myers", "default"]), ("diff.renames", &["true"]), ("diff.colormoved", &[]), ("diff.colormovedws", &[]), ("diff.tool", &[]), ("diff.guitool", &[]), ("status.branch", &["false"]), ("status.short", &["false"]), ("extensions.worktreeconfig", &["true", "false"]), ("extensions.objectformat", &["sha1"]), ("extensions.relativeworktrees", &["true", "false"]), ("log.decorate", &["auto", "false", "no"]), ("log.date", &["default"]), ("color.ui", &["auto", "true", "false", "never"]), ("color.diff", &["auto", "false"]), ("color.status", &["auto", "false"]), ("color.branch", &["auto", "false"]),
    ("feature.manyfiles", &["false"]), ("index.version", &[]), ("index.threads", &[]), ("advice.detachedhead", &[])];
fn allowed(k: &[u8], v: &[u8]) -> bool {
    let sec = &k[..sys::find_byte(k, b'.').unwrap_or(0)];
    if matches!(sec, b"include" | b"includeif" | b"mailmap" | b"notes") { return false; }
    if !matches!(sec, b"core" | b"diff" | b"status" | b"extensions" | b"log" | b"color" | b"feature" | b"index" | b"advice" | b"format" | b"i18n" | b"submodule" | b"showbranch" | b"versionsort" | b"pretty") { return true; }
    if sec == b"submodule" && (k.ends_with(b".active") || k.ends_with(b".url")) { return true; }
    KNOWN.iter().any(|x| x.0.as_bytes() == k && (x.1.is_empty() || x.1.iter().any(|y| y.as_bytes().eq_ignore_ascii_case(v))))
}
impl Repo {
    pub fn open(given: Vec<(Vec<u8>, Vec<u8>)>) -> Repo { Repo::find(given).unwrap_or_else(|| other()) }
    fn find(given: Vec<(Vec<u8>, Vec<u8>)>) -> Option<Repo> {
        let cwd = sys::cwd()?;
        let mut root = cwd.clone();
        if root.split(|c| *c == b'/').any(|c| c == b".git") { return None; }
        let dev = exists(b".")?.dev;
        let dot = loop {
            let g = [&root[..], b"/.git"].concat();
            if let Some(s) = exists(&g) { if s.uid != sys::geteuid() || s.mode & 0o170000 != sys::S_IFREG && exists(&[&g[..], b"/HEAD"].concat()).is_none() { return None; } break g; }
            // A bare one, perhaps.
            if exists(&[&root[..], b"/HEAD"].concat()).is_some() { return None; }
            root.truncate(rt::memrchr(&root, b'/')?);
            if root.is_empty() || exists(&root)?.dev != dev { return None; }
        };
        // Folders that the search mustn't leave.
        if root != cwd && rt::getenv(b"GIT_CEILING_DIRECTORIES").is_some_and(|c| !c.is_empty()) { return None; }
        let dir = if sys::is_dir(&dot) { dot } else { let t = sys::read_file(&dot).ok()?; [&b"/"[..], &tidy(&join(&root, t.strip_prefix(b"gitdir: ")?.trim_ascii_end()))?].concat() };
        let common = match sys::read_file(&join(&dir, b"commondir")) { Ok(t) => [&b"/"[..], &tidy(&join(&dir, t.trim_ascii_end()))?].concat(), Err(_) => dir.clone() };
        let mut config = vec![];
        let home = rt::getenv(b"HOME").unwrap_or(b"");
        let xdg = rt::getenv(b"XDG_CONFIG_HOME").filter(|x| !x.is_empty()).map_or_else(|| [home, b"/.config"].concat(), |x| x.to_vec());
        let system = if rt::getenv(b"GIT_CONFIG_NOSYSTEM").is_some_and(yes) { b"/dev/null".to_vec() } else { b"/etc/gitconfig".to_vec() };
        for f in [system, [&xdg[..], b"/git/config"].concat(), [home, b"/.gitconfig"].concat(), join(&common, b"config")] { match sys::read_file(&f) { Ok(t) => settings(&t, &mut config)?, Err(sys::ENOENT) => {} Err(_) => return None } }
        if config.iter().any(|c| c.0 == b"extensions.worktreeconfig" && yes(&c.1)) { if let Ok(t) = sys::read_file(&join(&dir, b"config.worktree")) { settings(&t, &mut config)?; } }
        config.extend(given);
        if !config.iter().all(|c| allowed(&c.0, &c.1)) { return None; }
        let prefix = if cwd.len() > root.len() { [&cwd[root.len() + 1..], b"/"].concat() } else { vec![] };
        let packed = map(&join(&common, b"packed-refs")).unwrap_or(&[]);
        // Replaced objects and cut histories are rare.
        if sys::find(packed, b" refs/replace/").is_some() || exists(&join(&common, b"refs/replace")).is_some() || exists(&join(&common, b"shallow")).is_some() || exists(&join(&common, b"info/grafts")).is_some() { return None; }
        if !exists(&join(&common, b"refs")).is_some() { return None; }
        let graph = config.iter().rev().find(|c| c.0 == b"core.commitgraph").is_none_or(|c| yes(&c.1));
        let store = Store::open(join(&common, b"objects"), graph)?;
        Some(Repo { root, dir, common, prefix, config, store, text: core::sync::atomic::AtomicBool::new(false), packed })
    }
    pub fn get(&self, k: &str) -> Option<&[u8]> { self.config.iter().rev().find(|c| c.0 == k.as_bytes()).map(|c| &c.1[..]) }
    pub fn is(&self, k: &str, or: bool) -> bool { self.get(k).map_or(or, yes) }
    pub fn has_file(&self, n: &[u8]) -> bool { exists(&join(&self.dir, n)).is_some() }
    pub fn raw_ref(&self, n: &[u8]) -> Option<Vec<u8>> {
        let own = !n.starts_with(b"refs/") || n.starts_with(b"refs/bisect/") || n.starts_with(b"refs/worktree/") || n.starts_with(b"refs/rewritten/");
        if let Ok(t) = sys::read_file(&join(if own { &self.dir } else { &self.common }, n)) { return Some(t.trim_ascii_end().to_vec()); }
        let at = sys::find(self.packed, &[b" ", n, b"\n"].concat())?;
        Some(self.packed[at.checked_sub(40)?..at].to_vec())
    }
    /// The full name that a reference leads to, and the commit.
    pub fn follow(&self, n: &[u8]) -> Option<(Vec<u8>, Option<Oid>)> {
        let mut n = n.to_vec();
        for _ in 0..6 { match self.raw_ref(&n) { Some(t) if t.starts_with(b"ref: ") => n = t[5..].trim_ascii().to_vec(), Some(t) => { let o = unhex(t.get(..40)?)?; return Some((n, Some(o))); } None => return Some((n, None)) } }
        None
    }
    /// The branch we're on, in full, and its last commit.
    pub fn head(&self) -> (Option<Vec<u8>>, Option<Oid>) { let t = self.raw_ref(b"HEAD").unwrap_or_else(|| other()); if t.starts_with(b"ref: ") { let (n, o) = self.follow(b"HEAD").unwrap_or_else(|| other()); (Some(n), o) } else { (None, unhex(&t)) } }
    /// What a branch was made from, as a full reference.
    pub fn upstream(&self, branch: &[u8]) -> Option<Vec<u8>> {
        let k = |s: &[u8]| { let k = [b"branch.", branch, s].concat(); self.config.iter().rev().find(|c| c.0 == k).map(|c| c.1.clone()) };
        let (r, m) = (k(b".remote")?, k(b".merge")?);
        if r == b"." { return Some(m); }
        let f = [b"remote.", &r[..], b".fetch"].concat();
        for (_, v) in self.config.iter().filter(|c| c.0 == f) {
            let v = v.strip_prefix(b"+").unwrap_or(v);
            let c = sys::find_byte(v, b':')?;
            let (a, b) = (&v[..c], &v[c + 1..]);
            if a == &m[..] { return Some(b.to_vec()); }
            if let (Some(a), Some(b)) = (a.strip_suffix(b"*"), b.strip_suffix(b"*")) { if let Some(x) = m.strip_prefix(a) { return Some([b, x].concat()); } } else if a.contains(&b'*') { other() }
        }
        None
    }
    /// The object that a name stands for. None if there is none, or for the original to say what's wrong.
    pub fn rev(&self, s: &[u8]) -> Option<Oid> { self.resolve(s, None) }
    /// Exclusions follow parents already visited while resolving names such as HEAD~3.
    pub fn resolve(&self, s: &[u8], mut known: Option<&mut Parents>) -> Option<Oid> {
        if s.is_empty() || s.contains(&b' ') { return None; }
        if let Some(k) = s.iter().position(|c| *c == b':') { if k == 0 { other() } return self.rev(&s[..k]).and_then(|o| self.at_path(self.tree(&o)?, &s[k + 1..])).map(|x| x.1); }
        let n = s.iter().position(|c| *c == b'^' || *c == b'~').unwrap_or(s.len());
        let mut o = self.name(&s[..n])?;
        let mut i = n;
        while i < s.len() {
            let c = s[i];
            if c != b'^' && c != b'~' { other() }
            i += 1;
            if c == b'^' && s.get(i) == Some(&b'{') {
                let e = i + sys::find_byte(&s[i..], b'}')?;
                match &s[i + 1..e] { b"" => while let (Kind::Tag, d) = self.store.read(&o)? { o = target(&d)?; }, b"commit" => o = self.commit_id(&o)?, b"tree" => o = self.tree(&o)?, _ => other() }
                i = e + 1;
                continue;
            }
            let from = i;
            while i < s.len() && s[i].is_ascii_digit() { i += 1; }
            let k: usize = if from == i { 1 } else { core::str::from_utf8(&s[from..i]).ok()?.parse().ok()? };
            o = self.commit_id(&o)?;
            if k == 0 { continue; }
            let jump = c == b'~' && k >= self.store.graph.threshold() && (known.is_none() || self.store.graph.ordered(&[(o, false)]));
            let (steps, parent) = if c == b'~' { (k, 0) } else { (1, k - 1) };
            let mut ahead = Ahead::default();
            for left in (1..=steps).rev() {
                if jump { if let Some(a) = self.store.graph.ancestor(&o, left) { o = a; break; } }
                let mut read = || self.parents(&o, &mut ahead, steps >= 512);
                o = match &mut known {
                    Some(m) => *m.entry(o).or_insert_with(read).get(parent)?,
                    None => *read().get(parent)?,
                };
            }
        }
        Some(o)
    }
    fn name(&self, s: &[u8]) -> Option<Oid> {
        if s.starts_with(b"main-worktree/") || s.starts_with(b"worktrees/") { other() }
        if let Some(o) = unhex(s) { if [&b"refs/heads/"[..], b"refs/tags/"].iter().any(|k| self.raw_ref(&[k, s].concat()).is_some()) { other() } return Some(o); }
        if s == b"@" { return self.follow(b"HEAD")?.1; }
        if let Some(b) = s.strip_suffix(b"@{u}").or_else(|| s.strip_suffix(b"@{upstream}")) {
            let b = if b.is_empty() || b == b"HEAD" { self.head().0?.strip_prefix(b"refs/heads/")?.to_vec() } else { b.to_vec() };
            return self.follow(&self.upstream(&b)?)?.1;
        }
        if s.windows(2).any(|w| w == b"@{" || w == b"..") || s.iter().any(|c| b"*?[\\".contains(c)) { other() }
        let mut hits = vec![];
        for (a, b) in [("", ""), ("refs/", ""), ("refs/tags/", ""), ("refs/heads/", ""), ("refs/remotes/", ""), ("refs/remotes/", "/HEAD")] {
            // Only names like HEAD are looked for right there.
            if a.is_empty() && !s.starts_with(b"refs/") && !s.iter().all(|c| c.is_ascii_uppercase() || *c == b'_') { continue; }
            let n = [a.as_bytes(), s, b.as_bytes()].concat();
            if let Some((_, Some(o))) = self.follow(&n) { hits.push(o); }
        }
        // Git warns about this.
        if hits.len() > 1 { other() }
        let hash = s.len() >= 4 && s.len() < 40 && s.iter().all(|c| nibble(*c).is_some());
        if let Some(o) = hits.pop() { if hash && self.store.starting(s) != Ok(None) { other() } return Some(o); }
        if hash { return self.store.starting(s).unwrap_or_else(|_| other()); }
        if s.windows(2).any(|w| w == b"-g") { other() }
        None
    }
    pub fn commit_id(&self, o: &Oid) -> Option<Oid> { let mut o = *o; loop { match self.store.read(&o)? { (Kind::Commit, _) => return Some(o), (Kind::Tag, d) => o = target(&d)?, _ => return None } } }
    pub fn tree(&self, o: &Oid) -> Option<Oid> { match self.store.read(o)? { (Kind::Tree, _) => Some(*o), (Kind::Commit, d) => unhex(d.get(5..45)?), (Kind::Tag, d) => self.tree(&target(&d)?), _ => None } }
    pub fn commit(&self, o: &Oid) -> Commit { self.store.read(o).filter(|x| x.0 == Kind::Commit).and_then(|x| Commit::new(*o, x.1)).unwrap_or_else(|| other()) }
    pub fn parents(&self, o: &Oid, ahead: &mut Ahead, many: bool) -> Vec<Oid> {
        if many { if let Some(c) = ahead.read(&self.store, o) { return c.parents; } }
        self.commit(o).parents
    }
    /// Mode and id of what is at a path in a tree.
    pub fn at_path(&self, tree: Oid, p: &[u8]) -> Option<(u32, Oid)> {
        if p.starts_with(b"./") || p.starts_with(b"../") || p == b"." || p == b".." { other() }
        let mut at = (0o40000, tree);
        for c in p.split(|c| *c == b'/').filter(|c| !c.is_empty()) { if at.0 != 0o40000 { return None; } let d = self.store.read(&at.1)?.1; let e = entries(&d).find(|e| e.name == c)?; at = (e.mode, *e.oid); }
        Some(at)
    }
}
fn target(d: &[u8]) -> Option<Oid> { unhex(d.strip_prefix(b"object ")?.get(..40)?) }

pub struct Commit { pub oid: Oid, pub tree: Oid, pub parents: Vec<Oid>, pub time: i64, /** Its text isn't UTF-8 but what this says. */ pub coded: Option<Vec<u8>>, pub data: Data, /** Where the author, the committer and the message are. */ pub at: [(usize, usize); 3], /** Row in the largest pack, if known. */ pub row: u32 }
impl Commit {
    pub fn new(oid: Oid, data: Data) -> Option<Commit> {
        let d = &data[..];
        let tree = unhex(d.strip_prefix(b"tree ")?.get(..40)?)?;
        let (mut i, mut parents, mut at, mut coded) = (46, Vec::with_capacity(1), [(0, 0); 3], None);
        while i < d.len() && d[i] != b'\n' {
            let e = i + sys::find_byte(&d[i..], b'\n')?;
            let l = &d[i..e];
            if let Some(p) = l.strip_prefix(b"parent ") { parents.push(unhex(p)?); } else if l.starts_with(b"author ") { at[0] = (i + 7, e); } else if l.starts_with(b"committer ") { at[1] = (i + 10, e); }
            else if l.starts_with(b"encoding ") && !l[9..].eq_ignore_ascii_case(b"utf-8") { coded = Some(l[9..].to_vec()); }
            i = e + 1;
        }
        at[2] = ((i + 1).min(d.len()), d.len());
        // Some old ones have no date that makes sense.
        let time = Person::new(&d[at[1].0..at[1].1]).map_or(0, |p| p.time);
        Some(Commit { oid, tree, parents, time, coded, at, data, row: u32::MAX })
    }
    /// The same in UTF-8, for printing.
    pub fn plain(self) -> Commit {
        let Some(c) = &self.coded else { return self };
        let d: Vec<u8> = if [&b"iso-8859-1"[..], b"iso8859-1", b"iso8859_1", b"latin1", b"latin-1"].iter().any(|x| c.eq_ignore_ascii_case(x)) { self.data.iter().flat_map(|b| { let mut u = [0; 4]; let n = (*b as char).encode_utf8(&mut u).len(); u.into_iter().take(n) }).collect() } else { convert(c, &self.data).unwrap_or_else(|| other()) };
        Commit { coded: None, ..Commit::new(self.oid, alloc::sync::Arc::new(d)).unwrap_or_else(|| other()) }
    }
    pub fn author(&self) -> Person<'_> { Person::new(&self.data[self.at[0].0..self.at[0].1]).unwrap_or_else(|| other()) }
    pub fn committer(&self) -> Person<'_> { Person::new(&self.data[self.at[1].0..self.at[1].1]).unwrap_or_else(|| other()) }
    pub fn message(&self) -> &[u8] { &self.data[self.at[2].0..] }
}
/// Convert uncommon encodings with iconv.
fn convert(from: &[u8], d: &[u8]) -> Option<Vec<u8>> {
    if d.len() > 60_000 { return None; }
    // Staging a whole message in a pipe can block before iconv has even started.
    let input = Fd(sys::high(sys::memfd_create(c"commit", 9)));
    if input.0 < 3 { return None; }
    sys::write_all(input.0, d).ok()?;
    if sys::lseek(input.0, 0, 0) != 0 { return None; }
    let (r, w) = sys::pipe()?;
    let (r, w) = (Fd(r), Fd(w));
    let args = [b"iconv\0".as_slice(), b"-f\0", from, b"-t\0", b"UTF-8\0"];
    let pid = proc::start(args.into_iter(), None, -1, [input.0, w.0]).ok()?;
    drop(w);
    let mut o = vec![];
    let ok = sys::read_all(r.0, &mut o).is_ok();
    drop(r);
    if proc::wait(pid).1 == 0 && ok { Some(o) } else { None }
}
pub struct Person<'a> { pub name: &'a [u8], pub mail: &'a [u8], pub time: i64, /** As written: -600 is six hours behind. */ pub zone: i64 }
impl<'a> Person<'a> {
    fn new(l: &'a [u8]) -> Option<Person<'a>> {
        let (a, b) = (sys::find_byte(l, b'<')?, rt::memrchr(l, b'>')?);
        let mut w = core::str::from_utf8(&l[b + 1..]).ok()?.split_ascii_whitespace();
        Some(Person { name: l[..a].trim_ascii(), mail: l.get(a + 1..a + sys::find_byte(&l[a..], b'>')?)?.trim_ascii(), time: w.next()?.parse().ok()?, zone: w.next()?.parse().ok()? })
    }
}

// ---- trees ----
pub struct Entry<'a> { pub mode: u32, pub name: &'a [u8], pub oid: &'a Oid }
pub fn entries(d: &[u8]) -> impl Iterator<Item = Entry<'_>> {
    let mut i = 0;
    core::iter::from_fn(move || {
        if i >= d.len() { return None; }
        let sp = i + sys::find_byte(&d[i..], b' ')?;
        let mode = d[i..sp].iter().fold(0, |m, c| m * 8 + (c - b'0') as u32);
        let z = sp + sys::find_byte(&d[sp..], 0)?;
        i = z + 21;
        Some(Entry { mode, name: &d[sp + 1..z], oid: d.get(z + 1..i)?.try_into().ok()? })
    })
}

// ---- the index ----
pub struct File { pub path: &'static [u8], pub mode: u32, pub oid: &'static Oid, /** The file's times, inode and so on when it was added. */ pub stat: &'static [u8], /** 0, or 1 to 3 in a conflict. */ pub stage: u8, /** Never looked at on disk. */ pub fixed: bool }
/// A folder whose tree is known.
pub struct Known { pub name: &'static [u8], pub files: usize, pub oid: Option<&'static Oid>, pub subs: Vec<Known> }
impl Known {
    // Git orders siblings by length, then by name.
    fn key(&self) -> (usize, &'static [u8]) { (self.name.len(), self.name) }
    pub fn child(&self, name: &[u8]) -> Option<&Known> { self.subs.binary_search_by(|s| s.key().cmp(&(name.len(), name))).ok().map(|i| &self.subs[i]) }
}
pub struct Index { pub files: Vec<File>, pub root: Option<Known>, pub time: (u32, u32) }
impl Index {
    pub fn read(r: &Repo) -> Index { Index::load(r).unwrap_or_else(|| other()) }
    fn load(r: &Repo) -> Option<Index> {
        let path = join(&r.dir, b"index");
        let Some(s) = exists(&path) else { return Some(Index { files: vec![], root: None, time: (0, 0) }); };
        let d = map(&path)?;
        if d.len() < 32 || &d[..4] != b"DIRC" { return None; }
        let d = &d[..d.len() - 20];
        let (v, n) = (be32(&d[4..]), be32(&d[8..]) as usize);
        if !(2..=4).contains(&v) || n > (d.len() - 12) / 64 { return None; }
        let mut files: Vec<File> = Vec::with_capacity(n);
        let mut i = 12;
        for _ in 0..n {
            let e = d.get(i..)?;
            let flags = u16::from_be_bytes(e.get(60..62)?.try_into().ok()?);
            let more = if flags & 0x4000 != 0 { u16::from_be_bytes(e.get(62..64)?.try_into().ok()?) } else { 0 };
            // Only skip-worktree is understood among the extended flags.
            if flags & 0x4000 != 0 && v == 2 || more & !0x4000 != 0 { return None; }
            let mut at = if flags & 0x4000 != 0 { 64 } else { 62 };
            let path: &'static [u8] = if v == 4 {
                let mut c = *e.get(at)?; at += 1;
                let mut k = (c & 127) as usize;
                while c & 128 != 0 { c = *e.get(at)?; at += 1; k = (k + 1) << 7 | (c & 127) as usize; }
                let z = sys::find_byte(&e[at..], 0)?;
                let old = files.last().map_or(&b""[..], |f| f.path);
                let p = [old.get(..old.len().checked_sub(k)?)?, &e[at..at + z]].concat();
                i += at + z + 1;
                Box::leak(p.into_boxed_slice())
            } else {
                let z = if flags & 0xFFF < 0xFFF { (flags & 0xFFF) as usize } else { sys::find_byte(&e[at..], 0)? };
                if *e.get(at + z)? != 0 { return None; }
                i += (at + z + 8) & !7;
                e.get(at..at + z)?
            };
            files.push(File { path, mode: be32(&e[24..]), oid: e[40..60].try_into().ok()?, stat: &e[..40], stage: (flags >> 12 & 3) as u8, fixed: flags & 0x8000 != 0 || more & 0x4000 != 0 });
        }
        let mut root = None;
        while i + 8 <= d.len() {
            let (name, size) = (&d[i..i + 4], be32(&d[i + 4..]) as usize);
            let x = d.get(i + 8..i + 8 + size)?;
            match name {
                b"TREE" if root.is_none() => {
                    let mut at = 0;
                    let tree = known(x, &mut at, 0)?;
                    if at != x.len() || tree.oid.is_some() && tree.files != n { return None; }
                    root = Some(tree);
                }
                b"REUC" | b"UNTR" | b"FSMN" | b"EOIE" | b"IEOT" => {}
                _ => return None,
            }
            i += 8 + size;
        }
        if i != d.len() { return None; }
        Some(Index { files, root, time: (s.mtime as u32, s.mtimensec as u32) })
    }
    /// The files whose paths start like this.
    pub fn under(&self, p: &[u8]) -> (usize, usize) { let a = self.files.partition_point(|f| f.path < p); (a, a + self.files[a..].partition_point(|f| f.path.starts_with(p))) }
    pub fn conflicts(&self) -> bool { self.files.iter().any(|f| f.stage > 0) }
}
fn known(d: &'static [u8], i: &mut usize, depth: usize) -> Option<Known> {
    if depth > 128 { return None; }
    let z = *i + sys::find_byte(&d[*i..], 0)?;
    let e = z + sys::find_byte(&d[z..], b'\n')?;
    let name = &d[*i..z];
    if name.is_empty() != (depth == 0) || matches!(name, b"." | b"..") || name.contains(&b'/') { return None; }
    let (n, k) = core::str::from_utf8(&d[z + 1..e]).ok()?.split_once(' ')?;
    let (n, k): (i32, usize) = (n.parse().ok()?, k.parse().ok()?);
    *i = e + 1;
    if n < -1 || n == 0 && depth != 0 || k > (d.len() - *i) / 6 { return None; }
    let oid = if n >= 0 { *i += 20; Some(d.get(*i - 20..*i)?.try_into().ok()?) } else { None };
    let subs = (0..k).map(|_| known(d, i, depth + 1)).collect::<Option<Vec<_>>>()?;
    if subs.windows(2).any(|w| w[0].key() >= w[1].key()) || n >= 0 && subs.iter().map(|s| s.files).sum::<usize>() > n as usize { return None; }
    Some(Known { name, files: n.max(0) as usize, oid, subs })
}
