use super::*;
use bare::path;

// Match bytes from left to right. Keep reachable offsets, because a later
// wildcard may need a previous one to stop at a different path separator.
fn glob(mut p: &[u8], text: &[u8], dir: bool, nocase: bool, suffix: bool) -> bool {
    let fold = |c: u8| if nocase { c.to_ascii_lowercase() } else { c };
    let mut offsets = vec![0usize];
    if suffix {
        for (j,&c) in text.iter().enumerate() { if c == b'/' { offsets.push(j+1); } }
    }
    let mut more = Vec::new();
    let mut prev = 0;
    while let Some((&token, rest)) = p.split_first() {
        p = rest;
        match token {
            b'/' if p.is_empty() => return dir && offsets.iter().any(|&j| matches!(&text[j..], b"" | b"/")),
            b'*' => {
                if p.is_empty() { return !text[*offsets.last().unwrap()..].contains(&b'/'); }
                if let Some(tail) = p.strip_prefix(b"*") {
                    p = tail;
                    if p.is_empty() { return true; }
                    if p == b"/" { return dir; }
                    let skip = prev == b'/' && p[0] == b'/';
                    p = &p[skip as usize..];
                    let mut next = offsets.iter().copied().peekable();
                    for j in offsets[0]..=text.len() {
                        let slash = j > offsets[0] + skip as usize && text.get(j - skip as usize) == Some(&b'/');
                        if next.next_if_eq(&j).is_some() || slash { more.push(j); }
                    }
                } else {
                    for &j in &offsets {
                        let start = more.last().map_or(j, |&k| j.max(k+1));
                        if start <= j+1 {
                            let end = if j == text.len() { j }
                                else { rt::memchr(&text[j+1..], b'/').map_or(text.len(), |n| j+1+n) };
                            more.extend(start..=end);
                        }
                    }
                }
                core::mem::swap(&mut more, &mut offsets);
                more.clear();
            }
            _ => {
                let mut set = [false;256];
                let mut neg = false;
                let mut value = token;
                if token == b'[' {
                    neg = p.starts_with(b"^");
                    p = &p[neg as usize..];
                    loop {
                        let Some((&c, tail)) = p.split_first() else { return true };
                        p = tail;
                        if c == b']' { break; }
                        let start = if c == b'\\' && !p.is_empty() { let c = p[0]; p = &p[1..]; c } else { c };
                        let end = if p.len() >= 2 && p[0] == b'-' { let c = p[1]; p = &p[2..]; c } else { start };
                        for c in fold(start)..=fold(end) { set[c as usize] = true; }
                    }
                } else if token == b'\\' {
                    let Some((&c, tail)) = p.split_first() else { return false };
                    value = c;
                    p = tail;
                }
                if neg && offsets.last() == Some(&text.len()) && p.iter().all(|&c| c == b'*') { return true; }
                offsets.retain_mut(|j| {
                    let Some(&c) = text.get(*j) else { return false };
                    *j += 1;
                    match token {
                        b'?' => true,
                        b'[' => set[fold(c) as usize] != neg,
                        _ => fold(value) == fold(c),
                    }
                });
                if offsets.is_empty() { return false; }
            }
        }
        prev = token;
    }
    offsets.last() == Some(&text.len())
}

fn matches(mut patterns: &[u8], path: &[u8], dir: bool, nocase: bool, suffix: bool) -> bool {
    let alternatives = !patterns.is_empty();
    loop {
        let k = rt::memchr(patterns, b'|').unwrap_or(patterns.len());
        if k == 0 && alternatives { return true; }
        let p = &patterns[..k];
        let lead = p.starts_with(b"*");
        let tail = p.len() > lead as usize && p.ends_with(b"*");
        let literal = &p[lead as usize..p.len()-tail as usize];
        if !literal.iter().any(|c| b"\\?[/*".contains(c)) && (suffix || !path.contains(&b'/')) {
            let s = if suffix { cli::base(path) } else { path };
            let eq = |b: &[u8]| if nocase { literal.eq_ignore_ascii_case(b) } else { literal == b };
            if s.len() >= literal.len() && match (lead, tail) {
                (true,true) => literal.is_empty() || s.windows(literal.len()).any(eq),
                (true,false) => eq(&s[s.len()-literal.len()..]),
                (false,true) => eq(&s[..literal.len()]),
                _ => eq(s),
            } { return true; }
        } else if glob(p, path, dir, nocase, suffix) { return true; }
        if k == patterns.len() { return false; }
        patterns = &patterns[k+1..];
    }
}

fn unquote(line: &[u8]) -> Vec<u8> {
    let mut s = Vec::with_capacity(line.len());
    let mut last = 0;
    let mut src = line.strip_suffix(b"\r").unwrap_or(line).iter();
    while let Some(&b) = src.next() {
        let escape = b == b'\\';
        let b = if escape { let Some(&c) = src.next() else { break }; c } else { b };
        s.push(b);
        if escape || b != b' ' { last = s.len(); }
    }
    s.truncate(last);
    s
}

struct Rule {
    pattern: Box<[u8]>, anchored: bool, negate: bool, note: Option<Arc<[u8]>>,
}

struct RuleFile {
    info: bool, base: Option<Box<[u8]>>, rules: Vec<Rule>,
}

pub(super) struct Filter {
    pub active: bool,
    git: bool, info: bool,
    files: Vec<RuleFile>,
}

impl Filter {
    pub fn new(o: &Options) -> Self {
        let git = o.git || o.rules.iter().any(|r| !r.1);
        let info = o.info || o.rules.iter().any(|r| r.1);
        let mut f = Self { active: git || info || !o.include.is_empty() || !o.exclude.is_empty(), git, info, files: vec![] };
        for &(name, note) in &o.rules {
            let Ok(data) = sys::read_file(name) else {
                fail(&[if note { b"Could not load infofile\n" } else { b"Could not load gitignore file\n" }])
            };
            f.parse(&data, note, None);
        }
        if git {
            if let Some(p) = rt::getenv(b"GIT_DIR") { f.read(p, b"info/exclude", false, None); }
        }
        if info { f.read(b"/usr/share/finfo", b"global_info", true, None); }
        f
    }
    pub fn mark(&self) -> usize { self.files.len() }
    pub fn restore(&mut self, n: usize) { self.files.truncate(n); }
    // Empty buffered directories leave their rules active. A nonempty one
    // pops the most recent file of each kind it loaded.
    pub fn leave(&mut self, begin: usize, end: usize) {
        if self.files.len() == end { return self.restore(begin); }
        for i in (begin..end).rev() {
            let k = self.files.iter().rposition(|f| f.info == self.files[i].info).unwrap();
            self.files.remove(k);
        }
    }
    fn read(&mut self, dir: &[u8], file: &[u8], info: bool, base: Option<&[u8]>) -> bool {
        let mut p = dir.to_vec();
        join(&mut p, file);
        if sys::do_stat(&p, true).is_some_and(|s| s.mode & sys::S_IFMT == FILE) {
            if let Ok(data) = sys::read_file(&p) { self.parse(&data, info, base); return true; }
        }
        false
    }
    fn parse(&mut self, data: &[u8], info: bool, base: Option<&[u8]>) {
        let mut lines = data.split(|&c| c == b'\n').filter(|s| !s.starts_with(b"#")).peekable();
        let mut pending = vec![];
        let mut rules = vec![];
        while let Some(raw) = lines.next() {
            let negate = !info && raw.starts_with(b"!");
            let p = unquote(&raw[negate as usize..]);
            if p.is_empty() { continue; }
            if !info {
                let anchored = p.strip_suffix(b"/").unwrap_or(&p).contains(&b'/');
                if anchored && base.is_none() { continue; }
                rules.push(Rule { pattern: p.into(), anchored, negate, note: None });
            } else if let Some(text) = p.strip_prefix(b"\t") {
                let mut note = text.to_vec();
                while let Some(t) = lines.next_if(|s| s.starts_with(b"\t")) {
                    note.push(b'\n');
                    note.extend(unquote(&t[1..]));
                }
                let note: Arc<[u8]> = note.into();
                for pattern in pending.drain(..) {
                    rules.push(Rule { pattern, anchored: false, negate: false, note: Some(note.clone()) });
                }
            } else { pending.push(p.into()); }
        }
        if info {
            for pattern in pending { rules.push(Rule { pattern, anchored: false, negate: false, note: None }); }
            rules.reverse();
        }
        self.files.push(RuleFile { info, base: base.map(Into::into), rules });
    }
    pub fn parents(&mut self, dir: &[u8]) {
        if !self.git { return; }
        let Ok(full) = path::resolve(dir, path::Require::All, path::Links::Physical) else { return };
        let mut d = &full[..];
        loop {
            if sys::is_dir(&[d, b"/.git"].concat()) {
                self.read(d, b".git/info/exclude", false, None);
                break;
            }
            if d == b"/" { break; }
            d = path::dir(d);
            self.read(d, b".gitignore", false, None);
        }
    }
    pub fn enter(&mut self, dir: &[u8], depth: usize, carry: bool) {
        if self.git { self.read(dir, b".gitignore", false, (depth != 0).then_some(dir)); }
        if self.info && !self.read(dir, b".info", true, Some(dir)) && depth == 0 {
            // Only a later root can see patterns read from a file operand.
            if carry && self.read(b"", dir, true, None) { return; }
            if let Ok(full) = path::resolve(dir, path::Require::All, path::Links::Physical) {
                let mut d = &full[..];
                while d != b"/" {
                    d = path::dir(d);
                    if self.read(d, b".info", true, Some(dir)) { break; }
                }
            }
        }
    }
    pub fn directory(&self, o: &Options, path: &[u8]) -> bool {
        o.eager() && o.include.iter().any(|p| matches(p, path, true, o.nocase, true))
    }
    pub fn preserve(&self, o: &Options, e: &Entry) -> bool {
        o.include.iter().any(|p| matches(p, &e.name, true, o.nocase, false))
    }
    pub fn keep(&self, o: &Options, e: &mut Entry, path: &[u8], matched: bool) -> bool {
        let hit = |p: &&[u8]| matches(p, path, e.dir(), o.nocase, true);
        if !matched && !o.include.is_empty() && !(e.dir() && (o.input != Input::Disk || e.traversable(o))) && !o.include.iter().any(hit) { return false; }
        if (!matched || o.input == Input::Disk) && o.exclude.iter().any(hit) { return false; }
        let path = if self.info && o.input != Input::Disk {
            &path[..path.len().saturating_sub(e.name.len()+1)]
        } else { path };
        let (mut ignore, mut allow, mut note) = (false, false, None);
        for file in &self.files {
            let rel = file.base.as_deref().and_then(|base| {
                let s = path.strip_prefix(base)?;
                s.strip_prefix(b"/").or_else(|| (base.ends_with(b"/") && s == &*e.name).then_some(s))
            });
            for rule in &file.rules {
                let p = rule.pattern.strip_prefix(b"/").unwrap_or(&rule.pattern);
                let test = |p, s| matches(p, s, e.dir(), o.nocase, false);
                if file.info {
                    if rel.is_some_and(|s| test(p, s)) || test(p, path) { note = Some(&rule.note); }
                } else {
                    let Some(s) = (if rule.anchored { rel } else { Some(&*e.name) }) else { continue };
                    if test(p, s) || p.strip_prefix(b"**/").is_some_and(|q| test(q, s)) {
                        if rule.negate { allow = true; } else { ignore = true; }
                    }
                }
            }
        }
        if let Some(n) = note {
            if n.is_some() || o.format != Format::Text { e.meta.get_or_insert_default().note = Some(n.clone().unwrap_or_default()); }
        }
        !ignore || allow
    }
}
