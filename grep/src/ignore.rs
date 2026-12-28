// Which files not to look at: --include, --exclude and the like, ignore files, and ripgrep's globs and types.
use alloc::sync::Arc;
use bare::{pattern::{Pat, PO}, prelude::*, rt::{memchr, memrchr}, sys};

#[derive(Default)]
pub struct Rules { /** In order, with whether each includes. */ globs: Vec<(Pat, bool)>, pub dirs: Vec<Pat>, /** -D */ pub devices: Option<bool>, pub filter: Option<Filter> }
/// Whether a glob matches the whole name or, for one from the command line, its end after some slash.
fn hits(p: &Pat, name: &[u8], ends: bool) -> bool { p.matches(name) || ends && name.iter().enumerate().any(|(i, &c)| c == b'/' && name.get(i + 1).map_or(false, |&c| c != b'/') && p.matches(&name[i + 1..])) }
impl Rules {
    pub fn pat(g: &[u8]) -> Pat { Pat::name(g, false) }
    pub fn add(&mut self, g: &[u8], include: bool) { self.globs.push((Rules::pat(g), include)); }
    /// The last glob that matches decides. If none does, a file is left out only if the first one includes.
    pub fn skips(&self, name: &[u8], given: bool) -> bool { self.globs.iter().rev().find(|g| hits(&g.0, name, given)).map_or(self.globs.first().map_or(false, |g| g.1), |g| !g.1) }
    pub fn skips_dir(&self, name: &[u8], given: bool) -> bool { let name = match name { [n @ .., b'/'] if !n.is_empty() => n, n => n }; self.dirs.iter().any(|p| hits(p, name, given)) }
}

/// Lines as in a .gitignore, for paths below some folder.
#[derive(Default)]
pub struct Globs { lines: Vec<Line> }
struct Line { keep: bool, dir: bool, /** Only the last part of the path counts. */ name: bool, /** None is `**`. */ parts: Vec<Option<Pat>> }
/// Every way to choose from {a,b}. An error if a brace or bracket stays open.
fn braces(g: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
    let (mut i, mut depth, mut from, mut cuts) = (0, 0, 0, vec![]);
    while i < g.len() {
        match g[i] {
            b'\\' => i += 1,
            b'[' => { let mut k = i + 1; if matches!(g.get(k), Some(b'!' | b'^')) { k += 1; } k += 1; while k < g.len() && g[k] != b']' { k += 1; } if k >= g.len() { return Err("unclosed character class; missing ']'"); } i = k; }
            b'{' => { if depth == 0 { from = i; cuts = vec![i]; } depth += 1; }
            b',' if depth == 1 => cuts.push(i),
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    cuts.push(i);
                    let rest = braces(&g[i + 1..])?;
                    let mut o = vec![];
                    for w in cuts.windows(2) { for a in braces(&g[w[0] + 1..w[1]])? { for r in &rest { o.push([&g[..from], &a, r].concat()); } } }
                    return Ok(o);
                }
            }
            b'}' => return Err("unopened alternate group; missing '{' (maybe escape '}' with '[}]'?)"),
            _ => {}
        }
        i += 1;
    }
    if depth > 0 { return Err("unclosed alternate group; missing '}' (maybe escape '{' with '[{]'?)"); }
    Ok(vec![g.to_vec()])
}
impl Globs {
    pub fn read(text: &[u8], icase: bool) -> Globs { let mut g = Globs::default(); for l in text.split(|&c| c == b'\n') { let _ = g.add(l, icase); } g }
    pub fn add(&mut self, mut l: &[u8], icase: bool) -> Result<(), &'static str> {
        if let [r @ .., b'\r'] = l { l = r; }
        while let [r @ .., b' ' | b'\t'] = l { if r.last() == Some(&b'\\') { break; } l = r; }
        if l.is_empty() || l[0] == b'#' { return Ok(()); }
        let keep = l[0] == b'!';
        if keep { l = &l[1..]; }
        let dir = l.last() == Some(&b'/');
        if dir { l = &l[..l.len() - 1]; }
        let name = !l.contains(&b'/');
        if l.first() == Some(&b'/') { l = &l[1..]; }
        if l.is_empty() { return Ok(()); }
        for g in braces(l)? {
            self.lines.push(Line { keep, dir, name: name && !g.contains(&b'/'), parts: g.split(|&c| c == b'/').map(|p| if p == b"**" { None } else { Some(Pat::new(p, PO { utf8: true, nocase: icase, ..Default::default() })) }).collect() });
        }
        Ok(())
    }
    pub fn is_empty(&self) -> bool { self.lines.is_empty() }
    /// Whether the last line that matches ignores the path, or keeps it.
    pub fn says(&self, rel: &[u8], dir: bool) -> Option<bool> {
        let base = &rel[memrchr(rel, b'/').map_or(0, |k| k + 1)..];
        let mut parts: Option<Vec<&[u8]>> = None;
        self.lines.iter().rev().find(|l| (dir || !l.dir) && if l.name { l.parts[0].as_ref().map_or(true, |p| p.matches(base)) } else { under(&l.parts, parts.get_or_insert_with(|| rel.split(|&c| c == b'/').collect())) }).map(|l| !l.keep)
    }
    fn including(&self) -> bool { self.lines.iter().any(|l| !l.keep) }
}
fn under(p: &[Option<Pat>], s: &[&[u8]]) -> bool {
    match p {
        [] => s.is_empty(),
        [None] => !s.is_empty(),
        [None, r @ ..] => (0..s.len()).any(|i| under(r, &s[i..])),
        [Some(g), r @ ..] => !s.is_empty() && g.matches(s[0]) && under(r, &s[1..]),
    }
}

/// Which ignore files count, and what else decides. As in ripgrep, they are asked in this order: globs, then .rgignore,
/// .ignore, .gitignore, .git/info/exclude, git's own list and further files, then types, then dots.
#[derive(Default)]
pub struct Filter {
    /** .ignore and .rgignore */ pub dot: bool, pub vcs: bool, pub exclude: bool, pub global: Globs, pub extra: Vec<Globs>, /** Folders above count too. */ pub parents: bool, /** .gitignore only counts within a repository. */ pub need_git: bool, pub icase: bool,
    pub hidden: bool, /** Here an ignored path is one to search. */ pub globs: Globs, pub types: Types, /** With a slash. */ pub cwd: Vec<u8>,
}
/// The ignore files of one folder, and of those above.
pub struct Level { up: Option<Arc<Level>>, /** Length of its folder's path. */ at: usize, git: bool, files: [Option<Globs>; 4] }
impl Filter {
    /// What a folder's own files add. `has`: whether there may be a file with a name.
    pub fn level(&self, up: Option<Arc<Level>>, path: &[u8], has: &dyn Fn(&[u8]) -> bool) -> Option<Arc<Level>> {
        let read = |n: &[u8]| -> Option<Globs> { let g = Globs::read(&sys::read_file(&[path, n].concat()).ok()?, self.icase); if g.is_empty() { None } else { Some(g) } };
        let git = (self.vcs || self.exclude) && has(b".git\0") && { let p = [path, b".git"].concat(); sys::do_stat(&p, true).is_some() };
        let files = [if self.dot && has(b".rgignore\0") { read(b".rgignore") } else { None }, if self.dot && has(b".ignore\0") { read(b".ignore") } else { None }, if self.vcs && has(b".gitignore\0") { read(b".gitignore") } else { None }, if self.exclude && git { read(b".git/info/exclude") } else { None }];
        if !git && files.iter().all(|f| f.is_none()) { return up; }
        Some(Arc::new(Level { up, at: path.len(), git, files }))
    }
    /// The files of all folders above one.
    pub fn above(&self, path: &[u8]) -> Option<Arc<Level>> {
        if !self.parents { return None; }
        let mut l = None;
        for (i, c) in path[..path.len() - 1].iter().enumerate() { if *c == b'/' { l = self.level(l, &path[..i + 1], &|_| true); } }
        l
    }
    /// `path` is absolute, `name` its last part.
    pub fn skips(&self, level: &Option<Arc<Level>>, path: &[u8], name: &[u8], dir: bool) -> bool {
        if !self.globs.is_empty() {
            match self.globs.says(path.strip_prefix(&self.cwd[..]).unwrap_or(path), dir) { Some(found) => return !found, None => if !dir && self.globs.including() { return true; } }
        }
        let mut said = [None; 4];
        let (mut l, mut repo) = (level.as_ref(), !self.need_git);
        let mut any = l;
        while let (Some(x), false) = (any, repo) { repo = x.git; any = x.up.as_ref(); }
        let mut below = true;
        while let Some(x) = l {
            for (k, f) in x.files.iter().enumerate() { if let (Some(g), None) = (f, said[k]) { if k < 2 || repo && below { said[k] = g.says(&path[x.at..], dir); } } }
            // What's above a repository doesn't count in it.
            below &= !x.git;
            l = x.up.as_ref();
        }
        let more = || if repo && !self.global.is_empty() { self.global.says(path.strip_prefix(&self.cwd[..]).unwrap_or(path), dir) } else { None }.or_else(|| self.extra.iter().rev().find_map(|g| g.says(path.strip_prefix(&self.cwd[..]).unwrap_or(path), dir)));
        let mut kept = match said.into_iter().flatten().next().or_else(more) { Some(true) => return true, Some(false) => true, None => false };
        if !dir { match self.types.says(name) { Some(false) => return true, Some(true) => kept = true, None => {} } }
        !kept && !self.hidden && name[0] == b'.'
    }
}

/// ripgrep's file types: the table, and which of them are chosen or excluded, in order.
#[derive(Default)]
pub struct Types { all: Vec<(Vec<u8>, Vec<Vec<u8>>)>, picks: Vec<(bool, Vec<Pat>)>, only: bool }
impl Types {
    pub fn table(&mut self) -> &mut Vec<(Vec<u8>, Vec<Vec<u8>>)> {
        if self.all.is_empty() { self.all = include_bytes!("types.txt").split(|c| *c == b'\n').filter(|l| !l.is_empty()).map(|l| { let k = memchr(l, b':').unwrap(); let mut v = vec![]; let (mut a, mut depth) = (k + 2, 0); for i in a..=l.len() { match l.get(i) { Some(b'{') => depth += 1, Some(b'}') => depth -= 1, Some(b',') | None if depth == 0 => { v.push(l[a..i].to_vec()); a = i + 2; } _ => {} } } (l[..k].to_vec(), v) }).collect(); }
        &mut self.all
    }
    /// NAME:GLOB or NAME:include:OTHER,...
    pub fn define(&mut self, spec: &[u8]) -> bool {
        let Some(k) = memchr(spec, b':') else { return false };
        let (n, g) = (&spec[..k], &spec[k + 1..]);
        if n.is_empty() || g.is_empty() || n == b"all" || !n.iter().all(|c| c.is_ascii_alphanumeric() || *c > 127 || *c == b'_' || *c == b'-') { return false; }
        let t = self.table();
        let mut add = vec![];
        if let Some(l) = g.strip_prefix(b"include:") { for o in l.split(|c| *c == b',') { let Some(x) = t.iter().find(|x| x.0 == o) else { return false }; add.extend(x.1.clone()); } } else { add.push(g.to_vec()); }
        let i = t.iter().position(|x| x.0 == n).unwrap_or_else(|| { t.push((n.to_vec(), vec![])); t.len() - 1 });
        t[i].1.extend(add);
        true
    }
    /// -t or -T. False if there is no such type.
    pub fn pick(&mut self, name: &[u8], only: bool) -> bool {
        self.only |= only;
        let v: Vec<Pat> = self.table().iter().filter(|t| name == b"all" || t.0 == name).flat_map(|t| t.1.iter()).flat_map(|g| braces(g).unwrap_or_default()).map(|g| Pat::new(&g, PO { utf8: true, ..Default::default() })).collect();
        let ok = name == b"all" || self.all.iter().any(|t| t.0 == name);
        self.picks.push((only, v));
        ok
    }
    fn says(&self, name: &[u8]) -> Option<bool> { if self.picks.is_empty() { return None; } self.picks.iter().rev().find(|p| p.1.iter().any(|g| g.matches(name))).map(|p| p.0).or(if self.only { Some(false) } else { None }) }
}
