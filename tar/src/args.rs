use super::*;
use bare::{pattern::Pat, quote::Style};

#[derive(Default)]
pub struct Flags {
    pub op: u8, pub archive: Arg, pub dirs: Vec<Arg>, pub files: Vec<(Arg, usize)>,
    pub verbose: usize, pub stdout: bool, pub strip: usize, pub show: bool,
    pub numeric: bool, pub utc: bool, pub full: bool, pub quote: Option<Style>,
    pub preserve: bool, pub touch: bool, pub keep_dirs: bool, pub skip: bool, pub keep: bool,
    pub sort: bool, pub flat: bool, pub hard: bool, pub ustar: bool,
    pub record: usize, pub mtime: Option<i64>, pub uid: Option<u32>, pub gid: Option<u32>,
    pub zstd: bool, pub gzip: bool,
    pub input: Option<&'static Snapshot>,
    include: Vec<Rule>, exclude: Vec<Rule>,
}

struct Rule { name: Arg, pat: Option<Pat>, anchored: bool, found: bool }
impl Rule {
    fn new(name: Arg, anchored: bool, wild: bool, icase: bool) -> Self {
        let pat = (icase || wild && name.iter().any(|c| b"*?[".contains(c))).then(|| Pat::name(name, icase));
        Self { name, pat, anchored, found: false }
    }
    fn matches(&self, mut s: &[u8], recurse: bool) -> bool {
        loop {
            if let Some(p) = &self.pat {
                let mut a = s;
                loop {
                    if p.matches(a) { return true; }
                    if !recurse { break; }
                    let Some(i) = rt::memrchr(a, b'/') else { break };
                    a = &a[..i];
                }
            } else if s == self.name || recurse && s.strip_prefix(self.name).is_some_and(|r| r.starts_with(b"/")) {
                return true;
            }
            if self.anchored { return false; }
            let Some(i) = rt::memchr(s, b'/') else { return false };
            s = &s[i + 1..];
        }
    }
}
impl Flags {
    pub fn excluded(&self, s: &[u8]) -> bool { self.exclude.iter().any(|r| r.matches(s, !self.flat)) }
    pub fn whole(&self) -> bool { self.include.is_empty() && self.exclude.is_empty() && self.strip == 0 }
    pub fn selected(&mut self, s: &[u8]) -> bool {
        if !self.include.is_empty() {
            let Some(r) = self.include.iter_mut().find(|r| r.matches(s, !self.flat)) else { return false };
            r.found = true;
        }
        !self.excluded(s)
    }
    pub fn missing(&self) -> bool {
        let mut missing = false;
        for rule in self.include.iter().filter(|r| !r.found) {
            let mut name = Vec::new();
            quote_name(self, rule.name, &mut name);
            cli::say(&[&name, b": Not found in archive"]);
            missing = true;
        }
        missing
    }
}

pub fn decimal(s: &[u8]) -> Option<usize> {
    if s.is_empty() { return None; }
    s.iter().try_fold(0usize, |v, &c| v.checked_mul(10)?.checked_add(c.checked_sub(b'0').filter(|n| *n <= 9)? as usize))
}

// Operand lists live as long as argv. Keep stdin intact until the whole plan is safe.
#[derive(Default)]
struct Lists {
    seen: Vec<Id>, bytes: usize, names: bool, null: bool, verbatim: bool,
}
impl Lists {
    fn read(&mut self, f: &mut Flags, path: Arg) -> Option<Arg> {
        if self.seen.len() >= 64 { return None; }
        let file;
        let fd = if path == b"-" { 0 } else {
            file = regular(CWD, path, false).ok()?;
            file.0
        };
        let key = id(&sys::do_fstat(fd)?);
        if self.seen.contains(&key) { return None; }
        self.seen.push(key);
        let batch = Box::leak(Box::new(Snapshot::read(fd, (4 << 20) - self.bytes)?));
        self.bytes += batch.data.len();
        if fd == 0 { f.input = Some(batch); }
        Some(&batch.data)
    }
}

pub fn parse(args: &[Arg]) -> Option<Flags> {
    let mut f = Flags { record: 20 * BLOCK, ..Flags::default() };
    let mut lists = Lists::default();
    let mut it = args.get(1..)?.iter().copied().peekable();
    // Old-style option letters each take a separate following word, even before another letter.
    let old = it.peek().is_some_and(|a| !a.starts_with(b"-"));
    let mut letters = if old { it.next()? } else { &[] };
    let mut separate = old;
    let (mut end, mut force, mut auto, mut short_o) = (false, false, false, false);
    let (mut anchored, mut wild, mut icase) = (None, true, false);
    let mut unquote = true;
    let mut positional = false;
    let mut later_dir = false;
    let mut format = false;
    let mut app = None;
    loop {
        let mut value = None;
        let name;
        if letters.is_empty() {
            let Some(word) = it.next() else { break };
            if end || !word.starts_with(b"-") || word == b"-" {
                if word.is_empty() || unquote && word.contains(&b'\\') { return None; }
                f.files.push((word, f.dirs.len()));
                continue;
            }
            if word == b"--" { end = true; continue; }
            if let Some(long) = word.strip_prefix(b"--") {
                let k = rt::memchr(long, b'=').unwrap_or(long.len());
                if k < 2 { return None; }
                name = &long[..k];
                value = long.get(k + 1..);
            } else {
                separate = false;
                letters = &word[1..];
                continue;
            }
        } else {
            name = &letters[..1];
            letters = &letters[1..];
            if !separate && !letters.is_empty() && b"fCbHTX".contains(&name[0]) { value = Some(core::mem::take(&mut letters)); }
        }
        let mut arg = || value.take().or_else(|| it.next());
        let have_names = !f.files.is_empty();
        let exclude = |s: Arg| Rule::new(s, anchored.unwrap_or(false), wild, icase);
        match name {
            b"c" | b"create" => { if f.op != 0 { return None; } f.op = b'c'; }
            b"t" | b"list" => { if f.op != 0 { return None; } f.op = b't'; }
            b"x" | b"extract" | b"get" => { if f.op != 0 { return None; } f.op = b'x'; }
            b"f" | b"file" => { if app.replace(arg()?).is_some() { return None; } }
            b"C" | b"directory" => { later_dir |= have_names; f.dirs.push(arg()?); }
            b"null" | b"no-null" if !have_names => {
                lists.null = name == b"null";
                lists.verbatim = lists.null;
            }
            b"verbatim-files-from" | b"no-verbatim-files-from" if !have_names && !lists.null => {
                lists.verbatim = name == b"verbatim-files-from";
            }
            b"add-file" => {
                let word = arg()?;
                if word.is_empty() || word.contains(&b'\\') { return None; }
                f.files.push((word, f.dirs.len()));
            }
            b"T" | b"files-from" => {
                let data = lists.read(&mut f, arg()?)?;
                lists.names = true;
                if !lists.null && data.contains(&0) { return None; }
                let sep = if lists.null { 0 } else { b'\n' };
                for word in data.split(|&c| c == sep).filter(|s| !s.is_empty()) {
                    if f.files.len() >= 65536 || !lists.verbatim && (word.trim_ascii_start().starts_with(b"-")
                        || unquote && word.contains(&b'\\')) { return None; }
                    f.files.push((word, f.dirs.len()));
                }
            }
            b"v" | b"verbose" => f.verbose += 1,
            b"O" | b"to-stdout" => f.stdout = true,
            b"p" | b"same-permissions" | b"preserve-permissions" => f.preserve = true,
            b"no-same-permissions" => f.preserve = false,
            b"m" | b"touch" => f.touch = true,
            b"o" => short_o = true,
            b"numeric-owner" => f.numeric = true,
            b"no-overwrite-dir" => f.keep_dirs = true,
            b"skip-old-files" => f.skip = true,
            b"k" | b"keep-old-files" => f.keep = true,
            b"no-same-owner" | b"delay-directory-restore" | b"no-selinux" | b"no-acls" | b"no-xattrs" => {}
            b"strip-components" => f.strip = decimal(arg()?)?,
            b"show-transformed-names" | b"show-stored-names" => f.show = true,
            b"utc" => { f.utc = true; f.verbose = 2; }
            b"full-time" => f.full = true,
            b"quoting-style" => f.quote = match arg()? {
                b"escape" => None, b"literal" => Some(Style::Literal), b"shell" => Some(Style::Shell),
                b"shell-always" => Some(Style::ShellAlways), b"shell-escape" => Some(Style::ShellEscape),
                b"shell-escape-always" => Some(Style::ShellEscapeAlways), b"c" => Some(Style::C),
                b"locale" => Some(Style::Locale), b"clocale" => Some(Style::Clocale), _ => return None,
            },
            b"no-recursion" | b"recursion" => { if have_names { return None; } f.flat = name == b"no-recursion"; }
            b"no-unquote" | b"unquote" => unquote = name == b"unquote",
            b"anchored" | b"no-anchored" => { if have_names { return None; } anchored = Some(name == b"anchored"); }
            b"wildcards" | b"no-wildcards" => { if have_names { return None; } wild = name == b"wildcards"; }
            b"wildcards-match-slash" => {}
            b"ignore-case" | b"no-ignore-case" => { if have_names { return None; } icase = name == b"ignore-case"; }
            b"exclude" => {
                let s = arg()?;
                if s.is_empty() || s.contains(&b'\\') { return None; }
                positional |= have_names;
                f.exclude.push(exclude(s));
            }
            b"X" | b"exclude-from" => {
                positional |= have_names;
                let data = lists.read(&mut f, arg()?)?;
                if data.contains(&0) { return None; }
                for line in data.split(|&c| c == b'\n') {
                    let s = line.trim_ascii_end();
                    if s.is_empty() { continue; }
                    if s.contains(&b'\\') || s.len() > 4096 || f.exclude.len() >= 4096 { return None; }
                    f.exclude.push(exclude(s));
                }
            }
            b"exclude-vcs" | b"exclude-backups" => {
                positional |= have_names;
                let names: Arg = if name == b"exclude-vcs" {
                    b"CVS RCS SCCS .git .gitignore .gitmodules .gitattributes .cvsignore .svn .arch-ids {arch} =RELEASE-ID =meta-update =update .bzr .bzrignore .bzrtags .hg .hgignore .hgtags _darcs"
                } else { b".#* *~ #*#" };
                f.exclude.extend(names.split(|&c| c == b' ').map(exclude));
            }
            b"H" | b"format" => {
                if format { return None; }
                format = true;
                f.ustar = match arg()? { b"gnu" => false, b"ustar" => true, _ => return None };
            }
            b"sort" => f.sort = match arg()? { b"name" => true, b"none" => false, _ => return None },
            b"b" | b"blocking-factor" => f.record = decimal(arg()?)?.checked_mul(BLOCK)?,
            b"record-size" => f.record = decimal(arg()?)?,
            b"hard-dereference" => f.hard = true,
            b"owner" | b"group" => {
                let word = arg()?;
                let user = name == b"owner";
                let id = if let Some(n) = decimal(word) { u32::try_from(n).ok()? }
                    else if !bare::ids::local(false) { return None; }
                    else if user { bare::ids::user(word)? } else { bare::ids::group(word)? };
                let value = (id != u32::MAX).then_some(id);
                if user { f.uid = value; } else { f.gid = value; }
            }
            b"mtime" => f.mtime = Some(stamp(arg()?.strip_prefix(b"@")?)?.sec),
            b"force-local" => force = true,
            b"a" | b"auto-compress" => auto = true,
            b"no-auto-compress" => auto = false,
            b"zstd" => f.zstd = true,
            b"z" | b"gzip" | b"gunzip" | b"ungzip" => f.gzip = true,
            _ => return None,
        }
        if value.is_some() || icase && !wild { return None; }
    }
    f.archive = app.or_else(|| rt::getenv(b"TAPE")).unwrap_or(b"-");
    if f.op == 0 || f.record == 0 || f.record > 1 << 20 || !f.record.is_multiple_of(BLOCK)
        || f.archive.is_empty() || !force && f.archive.contains(&b':')
        || f.gzip && f.zstd || f.skip && f.keep || (f.skip || f.keep) && f.keep_dirs || f.dirs.len() > 128 { return None; }
    if f.op == b'c' {
        if auto {
            if f.archive.ends_with(b".gz") || f.archive.ends_with(b".tgz") { f.gzip = true; }
            else if f.archive != b"-" && !f.archive.ends_with(b".tar") { return None; }
        }
        if positional || short_o || f.stdout || f.zstd || f.gzip && rt::getenv(b"GZIP").is_some()
            || f.mtime.is_some() && f.verbose > 0 || f.files.last().map_or(!lists.names || !f.dirs.is_empty(), |w| w.1 != f.dirs.len()) { return None; }
    } else {
        if later_dir || f.uid.is_some() || f.gid.is_some() || f.mtime.is_some() || f.input.is_some() && f.archive == b"-" { return None; }
        for &(word, _) in &f.files {
            if word.contains(&b'\\') { return None; }
            f.include.push(Rule::new(trim(word), anchored.unwrap_or(true), wild, icase));
        }
    }
    Some(f)
}
