// GNU which. Aliases and functions come from the shell's listing and are never executed.
use crate::*;
use bare::{cli::{Long, Options}, ids, path};

const LONG: &[Long] = &[
    Long("help", 256, 0), Long("version", 118, 0), Long("skip-dot", 257, 0), Long("skip-tilde", 258, 0),
    Long("show-dot", 259, 0), Long("show-tilde", 260, 0), Long("tty-only", 261, 0), Long("all", 97, 0),
    Long("read-alias", 105, 0), Long("skip-alias", 262, 0), Long("read-functions", 263, 0), Long("skip-functions", 264, 0),
];
fn help(fd: i32) -> i32 {
    let _ = sys::write_all(fd, &[b"Usage: ".as_slice(), cli::name(), b" [options] [--] COMMAND [...]
Show the executable found in PATH for each COMMAND.
  -a, --all             list every match
  -i, --read-alias      read aliases from standard input
      --read-functions  also recognize shell functions
      --skip-alias      ignore --read-alias
      --skip-functions  ignore --read-functions
      --skip-dot        skip relative directories
      --skip-tilde      skip ~ and paths in HOME
      --show-dot        keep ./ for dotted paths under the current directory
      --show-tilde      show HOME as ~ for ordinary users
      --tty-only        apply following path options only on a terminal
  -v, -V, --version     display version information
      --help            display this help
"].concat());
    if fd == 1 { 0 } else { 255 }
}

#[derive(Default)]
struct Which {
    all: bool, no_dot: bool, no_home: bool, dot: bool, tilde: bool, zsh: bool,
    cwd: Vec<u8>, home: Vec<u8>, path: Option<&'static [u8]>, users: ids::Names,
    candidate: Vec<u8>, output: Vec<u8>,
}
struct Function<'a> { name: &'a [u8], body: Vec<&'a [u8]> }

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut w = Which { path: rt::getenv(b"PATH"), ..Which::default() };
    let mut o = Options::new(args, b"", b"", LONG, || cli::exit(255));
    let (mut aliases, mut functions, mut no_aliases, mut no_functions, mut enabled) = (false, false, false, false, true);
    loop {
        let (c, _) = match o.try_next() { Ok(Some(pair)) => pair, Ok(None) => break, Err(()) => continue };
        match c {
            256 => return help(1),
            257 => w.no_dot = enabled, 258 => w.no_home = enabled, 259 => w.dot = enabled,
            260 => w.tilde = enabled && unsafe { sys::geteuid() } != 0,
            261 => enabled = unsafe { sys::isatty(1) } != 0,
            262 => no_aliases = true, 263 => functions = true, 264 => no_functions = true,
            97 => w.all = true, 105 => aliases = true,
            118 | 86 => { cli::write(concat!("which (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with GNU which 2.26\n").as_bytes()); return 0; }
            _ => cli::say(&[b"invalid option -- '", &[c as u8], b"'"]),
        }
    }
    if o.free.is_empty() { return help(2); }
    if w.dot { w.cwd(); }
    if w.tilde || w.no_home { w.home(); }
    let mut requests: Vec<_> = o.free.into_iter().map(Some).collect();
    let (aliases, functions) = (aliases && !no_aliases, functions && !no_functions);
    let (mut input, mut defs) = (vec![], vec![]);
    if aliases || functions {
        if unsafe { sys::isatty(0) } != 0 {
            let opt: &[u8] = if !functions { b"--read-alias, -i" } else if aliases { b"--read-functions, --read-alias, -i" } else { b"--read-functions" };
            cli::say(&[opt, b": Warning: stdin is a tty."]);
        }
        let _ = sys::read_all(0, &mut input);
        let mut lines = input.split_inclusive(|&c| c == b'\n').flat_map(|s| s.chunks(1023))
            .map(|s| &s[..rt::memchr(s, 0).unwrap_or(s.len())]);
        let mut names = vec![];
        while let Some(line) = lines.next() {
            let s = line.trim_ascii_end();
            if functions && (s.ends_with(b" ()") || s.ends_with(b" () {")) {
                w.zsh |= s.ends_with(b" () {");
                let head = s.strip_prefix(b"declare -").and_then(|d| d.splitn(2, |&c| c == b' ').nth(1)).unwrap_or(s);
                let name = head.split(|&c| c == b' ').next().unwrap();
                let mut body = vec![];
                for l in lines.by_ref() { body.push(l); if l == b"}\n" { break; } }
                defs.push(Function { name, body });
            } else if aliases && defs.is_empty() && !line.starts_with(b"declare -") { names.push(line); }
        }
        for line in names { w.alias(line, &mut requests, &defs); }
    }
    let mut failed = 0;
    for cmd in requests.into_iter().flatten() {
        if !w.lookup(cmd, &defs, false) { failed += 1; }
    }
    w.flush();
    failed
}

fn space(c: u8) -> bool { matches!(c, b' ' | b'\t') }
fn trim(mut s: &[u8]) -> &[u8] { while s.first().copied().is_some_and(space) { s = &s[1..]; } s }
impl Which {
    fn flush(&mut self) {
        let _ = sys::write_all(1, &self.output);
        self.output.clear();
    }
    fn emit(&mut self, data: &[u8]) {
        self.output.extend_from_slice(data);
        if self.output.len() >= 64 << 10 { self.flush(); }
    }
    fn alias(&mut self, line: &[u8], requests: &mut [Option<&[u8]>], defs: &[Function]) {
        let mut s = trim(line);
        if let Some(t) = s.strip_prefix(b"alias") { s = trim(t); }
        let end = s.iter().position(|&c| space(c) || c == b'=').unwrap_or(s.len());
        let Some(request) = requests.iter_mut().find(|r| **r == Some(&s[..end])) else { return };
        self.emit(line);
        if !self.all { *request = None; }
        s = trim(&s[end..]);
        if let Some(t) = s.strip_prefix(b"=") { s = trim(t); }
        let q = match s.first() { Some(&c @ (b'\'' | b'"')) => { s = &s[1..]; c }, _ => 0 };
        for part in s.split(|&c| c == b'|' || c == b'&') {
            let word = trim(part).split(|&c| c == q || space(c)).next().unwrap();
            if *request == Some(word) { *request = None; }
            if !word.is_empty() { self.lookup(word, defs, true); }
        }
    }
    fn lookup(&mut self, cmd: &[u8], defs: &[Function], indent: bool) -> bool {
        let mut found = false;
        let slash = rt::memrchr(cmd, b'/');
        if slash.is_none() {
            if let Some(f) = defs.iter().find(|f| f.name == cmd) {
                if indent { self.output.push(b'\t'); }
                self.emit(cmd);
                self.output.extend_from_slice(if self.zsh { b" () {\n" } else { b" ()\n" });
                for line in &f.body {
                    if indent { self.output.push(b'\t'); }
                    self.emit(line);
                }
                if !self.all { return true; }
                found = true;
            }
        }
        let paths = self.path.unwrap_or_default();
        let prefixed;
        let (name, dirs) = if let Some(i) = slash.filter(|_| !paths.is_empty()) {
            let dir = if matches!(cmd.first(), Some(b'.' | b'/' | b'~')) { &cmd[..i] }
                else { prefixed = [&b"./"[..], &cmd[..i]].concat(); &prefixed };
            (&cmd[i+1..], dir)
        } else { (cmd, paths) };
        let mut at = 0;
        while at < dirs.len() {
            let dir = if slash.is_some() { at = dirs.len(); dirs } else {
                if at > 0 && dirs[at] == b':' { at += 1; }
                let start = at;
                at += rt::memchr(&dirs[at..], b':').unwrap_or(dirs.len() - at);
                if at == start { at += 1; &b"."[..] } else { &dirs[start..at] }
            };
            if self.search(dir, name, indent) { found = true; if !self.all { break; } }
        }
        if !found && !indent { cli::say(&[b"no ", name, b" in (", if self.path.is_none() { b"(null)" } else { dirs }, b")"]); }
        found
    }

    fn home(&mut self) {
        if self.home.is_empty() {
            self.home.extend_from_slice(rt::getenv(b"HOME").unwrap_or_else(|| {
                self.users.account(unsafe { sys::getuid() }.to_string().as_bytes(), true).map_or(b"/", |a| a.home)
            }));
            if !self.home.ends_with(b"/") { self.home.push(b'/'); }
        }
    }
    fn cwd(&mut self) {
        if self.cwd.is_empty() {
            self.cwd = sys::cwd().unwrap_or_else(|| rt::getenv(b"PWD").unwrap_or_default().to_vec());
            if !self.cwd.starts_with(b"/") { let _ = sys::write_all(2, b"Can't get current working directory\n"); cli::exit(255); }
            if !self.cwd.ends_with(b"/") { self.cwd.push(b'/'); }
        }
    }
    fn search(&mut self, dir: &[u8], cmd: &[u8], indent: bool) -> bool {
        self.candidate.clear();
        let mut folder = dir;
        if let Some(rest) = dir.strip_prefix(b"~") {
            if self.no_home { return false; }
            let n = rt::memchr(rest, b'/').unwrap_or(rest.len());
            if n == 0 {
                self.home();
                self.candidate.extend_from_slice(&self.home[..self.home.len()-1]);
                folder = &rest[n..];
            } else if let Some(account) = self.users.account(&rest[..n], false) {
                self.candidate.extend_from_slice(account.home);
                folder = &rest[n..];
            }
        }
        let buf = &mut self.candidate;
        buf.extend_from_slice(folder);
        if self.no_dot && !buf.starts_with(b"/") { return false; }
        let dotted = buf.starts_with(b".");
        if !buf.is_empty() && !buf.ends_with(b"/") { buf.push(b'/'); }
        buf.extend_from_slice(cmd);
        buf.push(0);
        if unsafe { sys::access(buf.as_ptr(), 1) } != 0 { return false; }
        let mut st = unsafe { core::mem::zeroed::<sys::Stat>() };
        if unsafe { sys::stat(buf.as_ptr(), &mut st) } != 0 || st.mode & sys::S_IFMT == sys::S_IFDIR { return false; }
        buf.pop();
        if !buf.starts_with(b"/") { self.cwd(); }
        let p = clean(&self.cwd, &self.candidate);
        if indent { self.output.push(b'\t'); }
        let home = (self.tilde || self.no_home) && p.starts_with(&self.home);
        if home && self.no_home { return false; }
        let start = if self.dot && dotted && p.starts_with(&self.cwd) { self.output.extend(b"./"); self.cwd.len() }
            else if home { self.output.extend(b"~/"); self.home.len() } else { 0 };
        self.emit(&p[start..]);
        self.output.push(b'\n');
        true
    }
}

fn clean(cwd: &[u8], p: &[u8]) -> Vec<u8> {
    let mut out = if !p.starts_with(b"/") { cwd.to_vec() }
        else if p.starts_with(b"//") && !p.starts_with(b"///") { b"//".to_vec() } else { vec![b'/'] };
    for part in p.split(|&c| c == b'/') {
        match part {
            b"" | b"." => continue,
            b".." if out == b"/" => return p.to_vec(),
            b".." => { out.truncate(path::dir(&out).len()); continue; }
            _ => {}
        }
        if !out.ends_with(b"/") { out.push(b'/'); }
        out.extend_from_slice(part);
        if out.len() >= 4096 { let _ = sys::write_all(2, b"Can't create full path\n"); cli::exit(255); }
    }
    out
}
