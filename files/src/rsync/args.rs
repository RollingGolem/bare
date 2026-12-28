use super::*;
use bare::pattern::{bracket_len, Pat};

#[derive(Default)]
pub(super) struct Flags {
    pub src: Vec<Arg>, pub dest: Option<Arg>, pub files: Option<Arg>,
    pub recursive: bool, pub dirs: bool, pub times: bool, pub perms: bool, pub group: bool,
    pub links: bool, pub omit_dirs: bool, pub dry: bool, pub list: bool, pub delete: bool,
    pub null: bool, pub ignore_missing: bool, pub ignore_existing: bool, pub checksum: bool,
    pub size_only: bool, pub force: bool, pub nanos: bool,
    pub quiet: bool, pub itemize: bool, pub unchanged: bool, pub names: bool, pub targets: bool,
    rules: Vec<Rule>,
}

impl Flags {
    pub fn parse(args: &[Arg]) -> Option<Self> {
        let mut f = Self::default();
        let mut words = args[1..].iter().copied();
        let (mut options, mut archive, mut format) = (true, false, None);
        while let Some(word) = words.next() {
            if options && word == b"--" { options = false; continue; }
            if !options || !word.starts_with(b"-") {
                local(word)?;
                f.src.push(word);
                continue;
            }
            if word == b"-" { return None; }
            let letters: &[u8] = if let Some(long) = word.strip_prefix(b"--") {
                let mut split = long.splitn(2, |&c| c == b'=');
                let key = split.next()?;
                let value = split.next();
                let mut arg = || value.or_else(|| words.next());
                match key {
                    b"exclude" | b"include" => {
                        if f.rules.len() == 256 { return None; }
                        f.rules.push(Rule::parse(arg()?, key == b"include")?);
                        continue;
                    }
                    b"files-from" if f.files.is_none() => {
                        let p = arg()?;
                        local(p)?;
                        f.files = Some(p);
                        continue;
                    }
                    b"modify-window" => { f.nanos = match arg()? { b"-1" => true, b"0" => false, _ => return None }; continue; }
                    b"out-format" => { format = Some(arg()?); continue; }
                    _ if value.is_some() => return None,
                    b"archive" => b"a", b"recursive" => b"r", b"dirs" => b"d", b"times" => b"t",
                    b"perms" => b"p", b"links" => b"l", b"group" => b"g", b"owner" => b"o",
                    b"dry-run" => b"n", b"quiet" => b"q", b"itemize-changes" => b"i",
                    b"omit-dir-times" => b"O", b"checksum" => b"c", b"ignore-times" => b"I",
                    b"from0" => b"0", b"whole-file" => b"W",
                    b"list-only" => { f.list = true; continue; }
                    b"delete" | b"delete-during" => { f.delete = true; continue; }
                    b"ignore-missing-args" => { f.ignore_missing = true; continue; }
                    b"ignore-existing" => { f.ignore_existing = true; continue; }
                    b"size-only" => { f.size_only = true; continue; }
                    b"no-group" | b"no-g" => { f.group = false; continue; }
                    b"no-perms" | b"no-p" => { f.perms = false; continue; }
                    b"no-times" | b"no-t" => { f.times = false; continue; }
                    b"no-links" | b"no-l" => { f.links = false; continue; }
                    b"no-owner" | b"no-o" | b"numeric-ids" | b"no-D" => continue,
                    _ => return None,
                }
            } else { &word[1..] };
            for &c in letters {
                match c {
                    b'a' => { archive = true; f.links = true; f.times = true; f.group = true; f.perms = true; }
                    b'r' => f.recursive = true, b'd' => f.dirs = true, b'p' => f.perms = true,
                    b'g' => f.group = true, b't' => f.times = true, b'l' => f.links = true,
                    b'O' => f.omit_dirs = true, b'c' => f.checksum = true, b'I' => f.force = true,
                    b'n' => f.dry = true, b'q' => f.quiet = true, b'0' => f.null = true,
                    b'i' => { f.unchanged = f.itemize; f.itemize = true; }
                    b'o' | b'D' | b'W' => {}
                    _ => return None,
                }
            }
        }
        if f.src.len() == 1 { f.list = true; } else { f.dest = Some(f.src.pop()?); }
        f.recursive |= archive && f.files.is_none();
        f.dirs |= f.recursive || f.list || f.files.is_some();
        f.dry |= f.list;
        if f.delete && !f.dirs || f.files.is_some() && f.src.len() != 1 || f.src.len() > 256
            || (f.checksum as u8 + f.size_only as u8 + f.force as u8) > 1 { return None; }
        f.targets = f.itemize;
        if let Some(fmt) = format {
            if f.list { return None; }
            f.itemize = fmt.starts_with(b"%i ");
            f.unchanged &= f.itemize;
            f.targets = match fmt.strip_prefix(b"%i ").unwrap_or(fmt) { b"%n" => false, b"%n%L" => true, _ => return None };
        }
        f.names = !f.quiet && (f.itemize || format.is_some() || f.list);
        Some(f)
    }

    pub fn selected(&self, path: &[u8], dir: bool) -> bool {
        self.rules.iter().find(|rule| rule.matches(path, dir)).is_none_or(|r| r.include)
    }
}

// Patterns use bytes and match the last N components unless anchored. A trailing
// /** covers descendants, /*** includes the directory itself.
struct Rule { include: bool, anchored: bool, dir: bool, deep: bool, tree: bool, gap: Option<usize>, parts: Vec<Pat> }
impl Rule {
    fn parse(mut p: &[u8], include: bool) -> Option<Self> {
        if p.is_empty() || p.len() >= 1024 || p == b"!" || p.starts_with(b"+ ") || p.starts_with(b"- ")
            || p.contains(&b'\\') || sys::find(p, b"//").is_some() { return None; }
        let dir = p.ends_with(b"/");
        if dir { p = &p[..p.len() - 1]; }
        if matches!(p, b"/**" | b"/***" | b"***") { p = b"*"; }
        let anchored = p.starts_with(b"/");
        if anchored { p = &p[1..]; }
        else if let Some(rest) = p.strip_prefix(b"**/") { p = rest; }
        let tree = p.ends_with(b"/***");
        let deep = tree || p.ends_with(b"/**");
        if deep { p = &p[..p.len() - if tree { 4 } else { 3 }]; }
        if !anchored && p == b"**" && !deep { p = b"*"; }
        if p.is_empty() { return None; }
        let mut parts = vec![];
        let mut gap = None;
        for part in p.rsplit(|&c| c == b'/') {
            if part == b"**" && !deep && gap.is_none() { gap = Some(parts.len()); continue; }
            if sys::find(part, b"**").is_some() { return None; }
            let mut rest = part;
            while let Some(i) = sys::find_byte(rest, b'[') {
                let set = &rest[i+1..];
                let n = bracket_len(set)?;
                if set[..n].contains(&b'[') || !set[..n].is_ascii() { return None; }
                rest = &set[n..];
            }
            parts.push(Pat::new(part, Default::default()));
        }
        Some(Self { include, anchored, dir, deep, tree, gap, parts })
    }

    fn matches(&self, mut path: &[u8], dir: bool) -> bool {
        if self.dir && !dir { return false; }
        let mut parts = &self.parts[..];
        if let Some(n) = self.gap {
            // In a/**/b the two slashes require at least one intervening directory.
            for pat in &parts[..n] {
                let Some(i) = rt::memrchr(path, b'/') else { return false };
                if !pat.matches(&path[i+1..]) { return false; }
                path = &path[..i];
            }
            parts = &parts[n..];
            if parts.is_empty() { return true; }
        }
        let mut current = self.gap.is_none() && (!self.deep || self.tree && dir);
        loop {
            if current {
                let mut names = path.rsplit(|&c| c == b'/');
                if parts.iter().all(|pat| names.next().is_some_and(|n| pat.matches(n)))
                    && (!self.anchored || names.next().is_none()) { return true; }
            }
            if !self.deep && self.gap.is_none() { return false; }
            let Some(i) = rt::memrchr(path, b'/') else { return false };
            path = &path[..i];
            current = true;
        }
    }
}
