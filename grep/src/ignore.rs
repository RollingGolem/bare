// Which files not to look at: --include, --exclude and the like, and .gitignore files.
use alloc::sync::Arc;
use bare::{locale, pattern::{Pat, PO}, prelude::*, rt::memrchr};

#[derive(Default)]
pub struct Rules { /** In order, with whether each includes. */ globs: Vec<(Pat, bool)>, pub dirs: Vec<Pat>, /** -D */ pub devices: Option<bool>, pub git: bool }
/// Whether a glob matches the whole name or, for one from the command line, its end after some slash.
fn hits(p: &Pat, name: &[u8], ends: bool) -> bool { p.matches(name) || ends && name.iter().enumerate().any(|(i, &c)| c == b'/' && name.get(i + 1).map_or(false, |&c| c != b'/') && p.matches(&name[i + 1..])) }
impl Rules {
    pub fn pat(g: &[u8]) -> Pat { Pat::new(g, PO { utf8: locale::cur(0).utf8, ..Default::default() }) }
    pub fn add(&mut self, g: &[u8], include: bool) { self.globs.push((Rules::pat(g), include)); }
    /// The last glob that matches decides. If none does, a file is left out only if the first one includes.
    pub fn skips(&self, name: &[u8], given: bool) -> bool { self.globs.iter().rev().find(|g| hits(&g.0, name, given)).map_or(self.globs.first().map_or(false, |g| g.1), |g| !g.1) }
    pub fn skips_dir(&self, name: &[u8], given: bool) -> bool { let name = match name { [n @ .., b'/'] if !n.is_empty() => n, n => n }; self.dirs.iter().any(|p| hits(p, name, given)) }
}

/// One .gitignore, and those of the folders above.
pub struct Git { up: Option<Arc<Git>>, /** Length of its folder's path. */ at: usize, lines: Vec<Line> }
struct Line { keep: bool, dir: bool, /** Only the last part of the path counts. */ name: bool, /** None is `**`. */ parts: Vec<Option<Pat>> }
impl Git {
    pub fn new(up: Option<Arc<Git>>, at: usize, text: &[u8]) -> Git {
        let mut lines = vec![];
        for mut l in text.split(|&c| c == b'\n') {
            if let [r @ .., b'\r'] = l { l = r; }
            while let [r @ .., b' '] = l { if r.last() == Some(&b'\\') { break; } l = r; }
            if l.is_empty() || l[0] == b'#' { continue; }
            let keep = l[0] == b'!';
            if keep { l = &l[1..]; }
            let dir = l.last() == Some(&b'/');
            if dir { l = &l[..l.len() - 1]; }
            let name = !l.contains(&b'/');
            if l.first() == Some(&b'/') { l = &l[1..]; }
            if !l.is_empty() { lines.push(Line { keep, dir, name, parts: l.split(|&c| c == b'/').map(|p| if p == b"**" { None } else { Some(Rules::pat(p)) }).collect() }); }
        }
        Git { up, at, lines }
    }
    pub fn skips(&self, path: &[u8], dir: bool) -> bool {
        let rel = &path[self.at..];
        let base = &rel[memrchr(rel, b'/').map_or(0, |k| k + 1)..];
        for l in self.lines.iter().rev() {
            if l.dir && !dir { continue; }
            if if l.name { l.parts[0].as_ref().map_or(true, |p| p.matches(base)) } else { under(&l.parts, &rel.split(|&c| c == b'/').collect::<Vec<_>>()) } { return !l.keep; }
        }
        self.up.as_ref().map_or(false, |u| u.skips(path, dir))
    }
}
fn under(p: &[Option<Pat>], s: &[&[u8]]) -> bool {
    match p {
        [] => s.is_empty(),
        [None] => !s.is_empty(),
        [None, r @ ..] => (0..s.len()).any(|i| under(r, &s[i..])),
        [Some(g), r @ ..] => !s.is_empty() && g.matches(s[0]) && under(r, &s[1..]),
    }
}
