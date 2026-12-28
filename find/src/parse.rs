// Reads find's arguments.
use crate::{named, print, tests::{birth, since}, walk::{Dir, Find, Opts, CWD}, Cmp, Exec, Field, Time, E};
use bare::{cli, date, ids, locale::{self, Coll}, pattern::Pat, prelude::*, proc::Batch, regex::{Mode, Regex, Syn, Whole}, rt, sys, thread, time as clock};
use alloc::sync::Arc;

const HELP: &[u8] = b"Usage: find [-H | -L] [PATH]... [EXPRESSION]
Goes through each PATH, by default the working folder, and prints what EXPRESSION is true of.

Tests:
  -name GLOB  -iname       the file's name; -i... ignores case
  -path GLOB  -ipath       the whole path, whose slashes * matches too; also -wholename
  -regex RE   -iregex      the whole path; -regextype TYPE sets the syntax of those after it
  -type LETTERS            f file, d folder, l link, b c p s; several with commas; -xtype follows links
  -size N[ckMGwb]          bytes with c; otherwise rounded up to the unit, of 512 bytes by default
  -empty                   no content
  -mtime N  -atime  -ctime    changed, read, status changed N days ago; -mmin  -amin  -cmin  minutes
  -newer FILE  -newermt DATE  changed after FILE was, or after DATE; -newerXY in general, of a B c m t
  -anewer FILE  -cnewer FILE  -used N  -daystart
  -perm MODE               exactly; -MODE all of these bits, /MODE any
  -user NAME  -group NAME  -uid N  -gid N  -nouser  -nogroup
  -readable  -writable  -executable  -links N  -inum N  -samefile FILE
  -lname GLOB  -ilname     what a link holds; -fstype TYPE  -context GLOB  -true  -false
  N is exact, +N is more, -N is less.
Actions:
  -print  -print0  -ls     the path, by default; ended by a 0 byte; with details
  -printf FORMAT           %p path, %f name, %h folder, %P without PATH, %s size, %m mode, %y type, %l link,
                           %u user, %g group, %TY-%Tm-%Td change date, %T@ in seconds, \\n line end, ...
  -fprint FILE  -fprint0 FILE  -fprintf FILE FORMAT  -fls FILE
  -exec COMMAND ;          runs it with the path for {}; true if it went well
  -exec COMMAND {} +       runs it with many paths; -execdir in the file's folder; -ok, -okdir ask first
  -delete  -prune          removes; doesn't go into this folder;  -quit  ends
Operators: ( X )   ! X   X Y   X -o Y   X , Y
Options: -maxdepth N  -mindepth N  -depth  -xdev  -mount  -follow  -files0-from FILE  -warn  -nowarn
         -ignore_readdir_race  -noignore_readdir_race  -xautofs  -noleaf
";
/// Numbers: 0 emacs, 1 that with . for line ends too, 2 basic, 3 without \+ \? \|, 4 extended, 5 without \w and the like, 6 and without {}.
const TYPES: &[(&str, u8)] = &[("findutils-default", 1), ("awk", 6), ("ed", 2), ("egrep", 4), ("emacs", 0), ("gnu-awk", 4), ("grep", 2), ("posix-awk", 5), ("posix-basic", 2), ("posix-egrep", 4), ("posix-extended", 4), ("posix-minimal-basic", 3), ("sed", 2)];
/// Options that count wherever they are.
const GLOBAL: &[&[u8]] = &[b"-depth", b"-d", b"-files0-from", b"-ignore_readdir_race", b"-maxdepth", b"-mindepth", b"-mount", b"-noignore_readdir_race", b"-noleaf", b"-xautofs", b"-xdev"];
fn die(m: &[&[u8]]) -> ! { cli::die(1, m) }

enum T { Open, Close, Not(&'static [u8]), And(&'static [u8]), Or(&'static [u8]), Comma, Leaf(E) }
struct Parser { args: Vec<&'static [u8]>, i: usize, o: Opts, regs: Vec<Regex>, files: Vec<(Vec<u8>, i32, Vec<u8>)>, batches: Vec<(Batch, Option<Arc<Dir>>, bool)>, syntax: u8, warn: bool, action: bool, now: i128, /** The first test, for a warning. */ first: Option<&'static [u8]>, list: Option<&'static [u8]>, prune: bool, delete: bool, given: bool }

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut o = Opts { follow: 0, depth: false, min: 0, max: usize::MAX, xdev: false, mount: false, autofs: false, race: false, tty: unsafe { sys::isatty(1) } == 1, serial: false, plain: false };
    let mut i = 1;
    while let Some(a) = args.get(i) {
        match *a {
            b"-P" => o.follow = 0, b"-H" => o.follow = 1, b"-L" => o.follow = 2, b"--" => { i += 1; break; }
            b"-D" => { i += 1; if args.get(i).is_none() { die(&[b"Missing argument after the -D option."]); } }
            [b'-', b'O', n @ ..] => if n.is_empty() || !n.iter().all(|c| c.is_ascii_digit()) { die(&[if n.is_empty() { b"The -O option must be immediately followed by a decimal integer" } else { b"Please specify a decimal number immediately after -O" }]); },
            _ => break,
        }
        i += 1;
    }
    let mut roots: Vec<&'static [u8]> = vec![];
    while let Some(a) = args.get(i) { if matches!(*a, b"(" | b"!") || a.len() > 1 && a[0] == b'-' { break; } roots.push(a); i += 1; }
    let now = sys::now(0);
    let mut p = Parser { args: args.to_vec(), i, o, regs: vec![], files: vec![(b"standard output".to_vec(), 1, vec![])], batches: vec![], syntax: 0, warn: rt::getenv(b"POSIXLY_CORRECT").is_none() && unsafe { sys::isatty(0) } == 1, action: false, now: since((now.sec, now.nsec)), first: None, list: None, prune: false, delete: false, given: false };
    let mut t = vec![];
    while let Some(a) = p.next() { t.push(p.token(a)); }
    let mut e = if t.is_empty() { E::True } else { let mut t = t.into_iter().peekable(); p.whole(&mut t) };
    if !p.action { e = and(vec![e, E::Print(0, b'\n')]); }
    if p.prune && p.delete && !p.given { die(&[b"The -delete action automatically turns on -depth, but -prune does nothing when -depth is in effect.  If you want to carry on anyway, just explicitly use the -depth option."]); }
    let e = tidy(e);
    if let Some(l) = p.list {
        if let Some(r) = roots.first() { cli::say(&[b"extra operand ", &named(r)]); die(&[b"file operands cannot be combined with -files0-from"]); }
        let t = if l == b"-" { let mut v = vec![]; sys::read_all(0, &mut v).map(|_| v) } else { sys::read_file(l) }.unwrap_or_else(|e| die(&[b"cannot open ", &named(l), b" for reading: ", &sys::strerr(e)]));
        roots = names(t.leak(), if l == b"-" { b"(standard input)" } else { l });
        if roots.is_empty() { return unsafe { BAD as i32 }; }
    } else if roots.is_empty() { roots.push(b"."); }
    p.o.serial = e.any(&|e| matches!(e, E::Ls(_) | E::Delete | E::Exec(..)) || matches!(e, E::Batch(b) if p.batches[*b].2));
    p.o.plain = !e.any(&|e| !e.acts() && e.cost() > 10 && !matches!(e, E::Not(_) | E::And(_) | E::Or(_) | E::List(_)) || matches!(e, E::Printf(..)));
    // Read before there are threads.
    if !p.o.plain { clock::local(0); }
    let f: &'static Find = Box::leak(Box::new(Find::new(e, p.o, p.files, p.batches, p.regs, thread::cpus())));
    if unsafe { BAD } { f.failed.store(true, core::sync::atomic::Ordering::Relaxed); }
    f.run(&roots)
}
/// A list of starting points had an empty one.
static mut BAD: bool = false;
fn names(t: &'static [u8], from: &[u8]) -> Vec<&'static [u8]> {
    let mut v: Vec<&'static [u8]> = t.split(|c| *c == 0).collect();
    if v.last() == Some(&&b""[..]) { v.pop(); }
    for (k, n) in v.iter().enumerate() { if n.is_empty() { cli::say(&[&named(from), format!(":{}: invalid zero-length file name", k + 1).as_bytes()]); unsafe { BAD = true; } } }
    v.retain(|n| !n.is_empty());
    v
}
fn and(v: Vec<E>) -> E { let mut o = vec![]; for e in v { match e { E::And(x) => o.extend(x), E::True => {} e => o.push(e) } } match o.len() { 0 => E::True, 1 => o.pop().unwrap(), _ => E::And(o) } }
/// Puts quick tests before slow ones, wherever that changes nothing.
fn tidy(e: E) -> E {
    match e {
        E::And(v) => {
            let mut v: Vec<E> = v.into_iter().map(tidy).collect();
            let mut i = 0;
            while i < v.len() { let n = v[i..].iter().take_while(|e| !e.acts()).count(); v[i..i + n].sort_by_key(|e| e.cost()); i += n + 1; }
            E::And(v)
        }
        E::Or(v) => E::Or(v.into_iter().map(tidy).collect()),
        E::List(v) => E::List(v.into_iter().map(tidy).collect()),
        E::Not(e) => E::Not(Box::new(tidy(*e))),
        e => e,
    }
}
type Toks = core::iter::Peekable<alloc::vec::IntoIter<T>>;
impl Parser {
    fn next(&mut self) -> Option<&'static [u8]> { let a = self.args.get(self.i).copied(); self.i += 1; a }
    fn arg(&mut self, of: &[u8]) -> &'static [u8] { self.next().unwrap_or_else(|| die(&[b"missing argument to `", of, b"'"])) }
    fn bad(&self, of: &[u8], a: &[u8]) -> ! { die(&[b"invalid argument `", a, b"' to `", of, b"'"]) }

    // ---- structure ----
    fn whole(&self, t: &mut Toks) -> E {
        let e = self.list(t);
        match t.peek() { None => e, Some(_) => die(&[b"you have too many ')'"]) }
    }
    fn list(&self, t: &mut Toks) -> E {
        let mut v = vec![self.or(t)];
        while let Some(T::Comma) = t.peek() { t.next(); if t.peek().is_none() { die(&[b"expected an expression after ','"]); } v.push(self.or(t)); }
        if v.len() == 1 { v.pop().unwrap() } else { E::List(v) }
    }
    fn or(&self, t: &mut Toks) -> E {
        let mut v = vec![self.and(t)];
        while let Some(T::Or(n)) = t.peek() { let n = *n; t.next(); if t.peek().is_none() { die(&[b"expected an expression after '", n, b"'"]); } v.push(self.and(t)); }
        if v.len() == 1 { v.pop().unwrap() } else { E::Or(v) }
    }
    fn and(&self, t: &mut Toks) -> E {
        let mut v = vec![self.one(t)];
        loop {
            match t.peek() {
                Some(T::And(n)) => { let n = *n; t.next(); if t.peek().is_none() { die(&[b"expected an expression after '", n, b"'"]); } v.push(self.one(t)); }
                Some(T::Leaf(_) | T::Open | T::Not(_)) => v.push(self.one(t)),
                _ => return and(v),
            }
        }
    }
    fn one(&self, t: &mut Toks) -> E {
        match t.next() {
            Some(T::Leaf(e)) => e,
            Some(T::Not(n)) => { if t.peek().is_none() { die(&[b"expected an expression after '", n, b"'"]); } E::Not(Box::new(self.one(t))) }
            Some(T::Open) => {
                match t.peek() { None => die(&[b"invalid expression; expected to find a ')' but didn't see one. Perhaps you need an extra predicate after '('"]), Some(T::Close) => die(&[b"invalid expression; empty parentheses are not allowed."]), _ => {} }
                let e = self.list(t);
                match t.next() { Some(T::Close) => e, _ => die(&[b"invalid expression; I was expecting to find a ')' somewhere but did not see one."]) }
            }
            Some(T::And(n) | T::Or(n)) => die(&[b"invalid expression; you have used a binary operator '", n, b"' with nothing before it."]),
            Some(T::Comma) => die(&[b"invalid expression; you have used a binary operator ',' with nothing before it."]),
            Some(T::Close) => die(&[b"invalid expression; you have too many ')'"]),
            None => die(&[b"invalid expression"]),
        }
    }

    // ---- words ----
    fn path(&self, a: &[u8], g: &[u8], nocase: bool) -> E { if g.last() == Some(&b'/') { cli::say(&[b"warning: ", a, b" ", g, b" will not match anything because it ends with /."]); } E::Path(Pat::name(g, nocase)) }
    fn count(&mut self, a: &'static [u8]) -> (Cmp, u64) {
        let v = self.arg(a);
        let (c, n) = Cmp::of(v);
        if n.is_empty() || !n.iter().all(|c| c.is_ascii_digit()) { die(&[b"non-numeric argument to ", a, b": ", &named(v)]); }
        (c, n.iter().fold(0u64, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as u64)))
    }
    fn output(&mut self, a: &[u8]) -> usize {
        let f = self.arg(a);
        if f == b"/dev/stdout" { return 0; }
        if let Some(k) = self.files.iter().position(|x| x.0 == f) { return k; }
        let fd = if f == b"/dev/stderr" { 2 } else { unsafe { sys::open(sys::cstr(f).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o666) } };
        if fd < 0 { die(&[&named(f), b": ", &sys::strerr(sys::errno())]); }
        self.files.push((f.to_vec(), fd, vec![]));
        self.files.len() - 1
    }
    fn stat(&self, f: &[u8]) -> sys::Stat { let n = sys::cstr(f); sys::stat_at(CWD, &n, self.o.follow > 0).or_else(|e| if self.o.follow > 0 { sys::stat_at(CWD, &n, false).map_err(|_| e) } else { Err(e) }).unwrap_or_else(|e| die(&[&named(f), b": ", &sys::strerr(e)])) }
    fn newer(&mut self, a: &'static [u8], x: Time, y: u8) -> E {
        let f = self.arg(a);
        let now = self.now;
        let t = if y == b't' {
            let t = date::read(f, sys::Timespec { sec: now.div_euclid(1_000_000_000) as i64, nsec: now.rem_euclid(1_000_000_000) as i64 });
            t.map_or_else(|| die(&[b"I cannot figure out how to interpret ", &named(f), b" as a date or time"]), |t| (t.sec, t.nsec))
        } else {
            let s = self.stat(f);
            match y { b'a' => (s.atime, s.atimensec), b'c' => (s.ctime, s.ctimensec), b'm' => (s.mtime, s.mtimensec), _ => birth(CWD, &sys::cstr(f), self.o.follow > 0).unwrap_or_else(|| die(&[b"Cannot obtain birth time of file ", &named(f)])) }
        };
        E::When(x, Some(since(t)), None)
    }
    /// -mtime and the like: N units ago. Days are counted down, minutes up.
    fn ago(&mut self, a: &'static [u8], x: Time, unit: f64) -> E {
        let v = self.arg(a);
        let (c, n) = Cmp::of(v);
        let ok = !n.is_empty() && n.iter().all(|c| c.is_ascii_digit() || *c == b'.') && n.iter().filter(|c| **c == b'.').count() < 2 && n != b".";
        let Some(n) = core::str::from_utf8(n).ok().filter(|_| ok).and_then(|n| n.parse::<f64>().ok()) else { self.bad(a, v) };
        let at = |k: f64| Some(self.now - (k * unit * 1e9) as i128);
        let days = unit > 60.0;
        let start = if days { n } else { n - 1.0 };
        match c { Cmp::Less => E::When(x, at(n), None), Cmp::More => E::When(x, None, Some(at(if days { n + 1.0 } else { n }).unwrap() - !days as i128)), _ => E::When(x, at(start + 1.0), at(start)) }
    }
    fn types(&mut self, a: &'static [u8]) -> u16 {
        let v = self.arg(a);
        if v.is_empty() { die(&[b"Arguments to ", a, b" should contain at least one letter"]); }
        let (mut m, mut i) = (0u16, 0);
        while i < v.len() {
            let k = match v[i] { b'f' => 8, b'd' => 4, b'l' => 10, b'b' => 6, b'c' => 2, b'p' => 1, b's' => 12, b'D' => die(&[a, b" D is not supported because Solaris doors are not supported on the platform find was compiled on."]), c => die(&[b"Unknown argument to ", a, b": ", &[c]]) };
            if m >> k & 1 != 0 { die(&[b"Duplicate file type '", &v[i..i + 1], b"' in the argument list to ", a, b"."]); }
            m |= 1 << k;
            i += 1;
            if i == v.len() { break; }
            if v[i] != b',' { die(&[b"Must separate multiple arguments to ", a, b" using: ','"]); }
            i += 1;
            if i == v.len() { die(&[b"Last file type in list argument to ", a, b" is missing, i.e., list is ending on: ','"]); }
        }
        m
    }
    fn size(&mut self, a: &'static [u8]) -> E {
        let v = self.arg(a);
        if v.is_empty() { die(&[b"invalid null argument to -size"]); }
        let unit = match v[v.len() - 1] { b'b' | b'0'..=b'9' => 512, b'c' => 1, b'w' => 2, b'k' => 1 << 10, b'M' => 1 << 20, b'G' => 1 << 30, c => die(&[b"invalid -size type `", &[c], b"'"]) };
        let n = if v[v.len() - 1].is_ascii_digit() { v } else { &v[..v.len() - 1] };
        let (c, n) = Cmp::of(n);
        if n.is_empty() || !n.iter().all(|c| c.is_ascii_digit()) { die(&[b"Invalid argument `", v, b"' to -size"]); }
        E::Size(c, unit, n.iter().fold(0u64, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as u64)))
    }
    fn regex(&mut self, a: &'static [u8], icase: bool) -> E {
        let r = self.arg(a);
        let l = locale::cur(0);
        let (syn, text) = (if matches!(self.syntax, 2 | 3) { Syn::Bre } else { Syn::Posix }, plain(r, self.syntax));
        let r = Regex::any(&[&text], Mode { utf8: l.utf8, coll: if locale::cur(1).iso { Coll::Iso } else { Coll::Code }, icase }, syn, Whole::Line).unwrap_or_else(|e| die(&[b"failed to compile regular expression '", r, b"': ", e[0].1.as_bytes()]));
        self.regs.push(r);
        E::Regex(self.regs.len() - 1)
    }
    fn exec(&mut self, a: &'static [u8], dir: bool, ask: bool) -> E {
        let from = self.i;
        let mut k = from;
        let plus = loop {
            match self.args.get(k) { None => die(&[b"missing argument to `", a, b"'"]), Some(&b";") => break false, Some(&b"+") if !ask && k > from && self.args[k - 1] == b"{}" => break true, _ => k += 1 }
        };
        let v = self.args[from..k].to_vec();
        self.i = k + 1;
        if v.is_empty() { self.bad(a, self.args[k]); }
        if dir {
            for d in rt::getenv(b"PATH").unwrap_or(b"").split(|c| *c == b':') {
                if d.is_empty() || d == b"." { die(&[b"The current directory is included in the PATH environment variable, which is insecure in combination with the ", a, b" action of find.  Please remove the current directory from your $PATH (that is, remove \".\", doubled colons, or leading or trailing colons)"]); }
                if d[0] != b'/' { die(&[b"The relative path ", &named(d), b" is included in the PATH environment variable, which is insecure in combination with the ", a, b" action of find.  Please remove that entry from $PATH"]); }
            }
        }
        if !plus { return E::Exec(v, Exec { dir, ask }); }
        let v = &v[..v.len() - 1];
        if v.iter().any(|x| sys::find(x, b"{}").is_some()) { die(&[b"Only one instance of {} is supported with ", a, b" ... +"]); }
        self.batches.push((Batch::new(v.iter().map(|x| sys::cstr(x)).collect(), Batch::LIMIT), None, dir));
        E::Batch(self.batches.len() - 1)
    }
    fn user(&mut self, a: &'static [u8], group: bool) -> E {
        let v = self.arg(a);
        let what: &[u8] = if group { b"group name or GID" } else { b"user name or UID" };
        let id = if group { ids::group(v) } else { ids::user(v) };
        let id = id.map(|i| i as u64).or_else(|| core::str::from_utf8(v).ok().filter(|v| v.bytes().all(|c| c.is_ascii_digit())).and_then(|v| v.parse::<u32>().ok()).map(|n| n as u64));
        E::Num(if group { Field::Gid } else { Field::Uid }, Cmp::Same, id.unwrap_or_else(|| die(&[b"invalid ", what, b" argument to ", a, b": ", &named(v)])))
    }
    fn token(&mut self, a: &'static [u8]) -> T {
        match a { b"(" => return T::Open, b")" => return T::Close, b"!" | b"-not" => return T::Not(a), b"-a" | b"-and" => return T::And(a), b"-o" | b"-or" => return T::Or(a), b"," => return T::Comma, _ => {} }
        if a.first() != Some(&b'-') || a.len() < 2 { cli::say(&[b"paths must precede expression: `", a, b"'"]); if self.i > 3 && matches!(self.args[self.i - 3], b"-name" | b"-iname" | b"-path" | b"-ipath" | b"-wholename" | b"-iwholename" | b"-lname" | b"-ilname") && sys::do_stat(a, false).is_some() { cli::say(&[b"possible unquoted pattern after predicate `", self.args[self.i - 3], b"'?"]); } cli::exit(1) }
        let n = if a.starts_with(b"--") { &a[1..] } else { a };
        if GLOBAL.contains(&a) { if let (Some(f), true) = (self.first, self.warn) { cli::say(&[b"warning: you have specified the global option ", a, b" after the argument ", f, b", but global options are not positional, i.e., ", a, b" affects tests specified before it as well as those specified after it.  Please specify global options before other arguments."]); } }
        else if !matches!(a, b"-daystart" | b"-follow" | b"-nowarn" | b"-regextype" | b"-warn") && self.first.is_none() { self.first = Some(a); }
        let level = |s: &mut Self| { let v = s.arg(a); if v.is_empty() || !v.iter().all(|c| c.is_ascii_digit()) { die(&[b"Expected a positive decimal integer argument to ", a, b", but got ", &named(v)]); } v.iter().fold(0usize, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as usize)) };
        // -newerXY
        if let [b'-', b'n', b'e', b'w', b'e', b'r', x, y] = a {
            let k = match x { b'a' => Time::A, b'B' => Time::B, b'c' => Time::C, b'm' => Time::M, _ => die(&[b"invalid predicate `", a, b"'"]) };
            if !b"aBcmt".contains(y) { die(&[b"invalid predicate `", a, b"'"]); }
            return T::Leaf(self.newer(a, k, *y));
        }
        let e = match a {
            b"-true" => E::True, b"-false" => E::False,
            b"-name" | b"-iname" => {
                let v = self.arg(a);
                if self.warn && v.contains(&b'/') && v != b"/" { cli::say(&[b"warning: ", &named(a), b" matches against basenames only, but the given pattern contains a directory separator (", &named(b"/"), b"), thus the expression will evaluate to false all the time.  Did you mean ", &named(if a == b"-name" { b"-wholename" } else { b"-iwholename" }), b"?"]); }
                E::Name(Pat::name(v, a == b"-iname"))
            }
            b"-path" | b"-wholename" => { let v = self.arg(a); self.path(a, v, false) }
            b"-ipath" | b"-iwholename" => { let v = self.arg(a); self.path(a, v, true) }
            b"-lname" | b"-ilname" => { let v = self.arg(a); E::Link(Pat::name(v, a == b"-ilname")) }
            b"-context" => {
                let v = self.arg(a);
                if !sys::selinux() { die(&[b"invalid predicate -context: SELinux is not enabled."]); }
                E::Context(Pat::name(v, false))
            }
            b"-regex" => self.regex(a, false), b"-iregex" => self.regex(a, true),
            b"-regextype" => {
                let v = self.arg(a);
                let Some(t) = TYPES.iter().find(|t| t.0.as_bytes() == v) else { let l: Vec<Vec<u8>> = TYPES.iter().map(|t| named(t.0.as_bytes())).collect(); die(&[b"Unknown regular expression type ", &named(v), b"; valid types are ", &l.join(&b", "[..]), b"."]) };
                self.syntax = t.1;
                E::True
            }
            b"-type" => E::Type(self.types(a)), b"-xtype" => E::Xtype(self.types(a)),
            b"-size" => self.size(a), b"-empty" => E::Empty,
            b"-mtime" => self.ago(a, Time::M, 86400.0), b"-atime" => self.ago(a, Time::A, 86400.0), b"-ctime" => self.ago(a, Time::C, 86400.0),
            b"-mmin" => self.ago(a, Time::M, 60.0), b"-amin" => self.ago(a, Time::A, 60.0), b"-cmin" => self.ago(a, Time::C, 60.0),
            b"-newer" => self.newer(a, Time::M, b'm'), b"-anewer" => self.newer(a, Time::A, b'm'), b"-cnewer" => self.newer(a, Time::C, b'm'),
            b"-used" => { let v = self.arg(a); let (c, n) = Cmp::of(v); E::Used(c, core::str::from_utf8(n).ok().filter(|n| n.starts_with(|c: char| c.is_ascii_digit() || c == '.')).and_then(|n| n.parse().ok()).unwrap_or_else(|| die(&[b"Invalid argument ", v, b" to -used"]))) }
            b"-daystart" => { let t = clock::local(self.now.div_euclid(1_000_000_000) as i64); self.now = since((clock::epoch(t.year as i64 + 1900, t.mon as i64 + 1, t.mday as i64, 0) + 86400, 0)); E::True }
            b"-perm" => {
                let v = self.arg(a);
                let (how, m) = match v { [h @ (b'-' | b'/'), r @ ..] => (*h, r), _ => (0, v) };
                let (f, d) = mode(m).unwrap_or_else(|| die(&[b"invalid file mode ", &named(v)]));
                if how == b'/' && f == 0 && d == 0 { cli::say(&[b"warning: you have specified a mode pattern ", v, b" (which is equivalent to /000). The meaning of -perm /000 was changed in 2007 to be consistent with -perm -000; that is, while it used to match no files, it now matches all files. This warning message will be removed in a future findutils release."]); }
                E::Perm(how, f, d)
            }
            b"-links" => { let (c, n) = self.count(a); E::Num(Field::Links, c, n) } b"-inum" => { let (c, n) = self.count(a); E::Num(Field::Ino, c, n) }
            b"-uid" => { let (c, n) = self.count(a); E::Num(Field::Uid, c, n) } b"-gid" => { let (c, n) = self.count(a); E::Num(Field::Gid, c, n) }
            b"-user" => self.user(a, false), b"-group" => self.user(a, true), b"-nouser" => E::NoUser, b"-nogroup" => E::NoGroup,
            b"-readable" => E::Access(4), b"-writable" => E::Access(2), b"-executable" => E::Access(1),
            b"-samefile" => { let v = self.arg(a); let s = self.stat(v); E::Same(s.dev, s.ino) }
            b"-fstype" => E::Fs(self.arg(a)),
            b"-print" => E::Print(0, b'\n'), b"-print0" => E::Print(0, 0), b"-fprint" => E::Print(self.output(a), b'\n'), b"-fprint0" => E::Print(self.output(a), 0),
            b"-printf" => { let v = self.arg(a); E::Printf(0, print::compile(v)) }
            b"-fprintf" => { let f = self.args.get(self.i).copied(); let to = self.i + 1 < self.args.len(); if let (Some(f), false) = (f, to) { self.bad(a, f); } let k = self.output(a); let v = self.arg(a); E::Printf(k, print::compile(v)) }
            b"-ls" => E::Ls(0), b"-fls" => E::Ls(self.output(a)),
            b"-prune" => { self.prune = true; E::Prune } b"-quit" => E::Quit,
            b"-delete" => { self.delete = true; self.o.depth = true; E::Delete }
            b"-exec" => self.exec(a, false, false), b"-execdir" => self.exec(a, true, false), b"-ok" => self.exec(a, false, true), b"-okdir" => self.exec(a, true, true),
            b"-depth" | b"-d" => { if a == b"-d" && self.warn { cli::say(&[b"warning: the -d option is deprecated; please use -depth instead, because the latter is a POSIX-compliant feature."]); } self.given = true; self.o.depth = true; E::True }
            b"-maxdepth" => { self.o.max = level(self); E::True } b"-mindepth" => { self.o.min = level(self); E::True }
            b"-xdev" => { self.o.xdev = true; E::True } b"-mount" => { (self.o.xdev, self.o.mount) = (true, true); E::True } b"-xautofs" => { self.o.autofs = true; E::True }
            b"-follow" => { self.o.follow = 2; E::True } b"-files0-from" => { self.list = Some(self.arg(a)); E::True }
            b"-ignore_readdir_race" => { self.o.race = true; E::True } b"-noignore_readdir_race" => { self.o.race = false; E::True }
            b"-warn" => { self.warn = true; E::True } b"-nowarn" => { self.warn = false; E::True } b"-noleaf" => E::True,
            _ => match n { b"-help" => { cli::write(HELP); cli::exit(0) } b"-version" => { crate::about(); cli::exit(0) } _ => die(&[b"unknown predicate `", a, b"'"]) },
        };
        self.action |= matches!(e, E::Print(..) | E::Printf(..) | E::Ls(_) | E::Delete | E::Exec(..) | E::Batch(_));
        T::Leaf(e)
    }
}
/// A regex of some type in basic or extended syntax.
fn plain(r: &[u8], syntax: u8) -> Vec<u8> {
    let (mut o, mut i) = (vec![], 0);
    let emacs = syntax < 2;
    while i < r.len() {
        match r[i] {
            b'\\' => {
                i += 1;
                match r.get(i) {
                    Some(c @ (b'(' | b')' | b'|' | b'{' | b'}')) if emacs => o.push(*c),
                    Some(c @ (b'+' | b'?' | b'|')) if syntax == 3 => o.push(*c),
                    Some(c) if syntax > 4 && b"wWsSbB<>`'".contains(c) => o.push(*c),
                    Some(c) => o.extend([b'\\', *c]),
                    None => o.push(b'\\'),
                }
            }
            c @ (b'(' | b')' | b'|') if emacs => o.extend([b'\\', c]),
            c @ (b'{' | b'}') if emacs || syntax == 6 => o.extend([b'\\', c]),
            b'.' if syntax == 0 => o.extend(b"[^\n]"),
            b'[' => { let n = bare::pattern::bracket_len(&r[i..]).unwrap_or(r.len() - i); o.extend_from_slice(&r[i..i + n]); i += n; continue; }
            c => o.push(c),
        }
        i += 1;
    }
    o
}
/// Bits of a mode in digits or as in u+x,g=r: for files, and for folders.
fn mode(s: &[u8]) -> Option<(u32, u32)> {
    if s.first()?.is_ascii_digit() { let mut n = 0; for c in s { if !(b'0'..=b'7').contains(c) { return None; } n = n * 8 + (c - b'0') as u32; if n > 0o7777 { return None; } } return Some((n, n)); }
    let (mut f, mut d) = (0u32, 0u32);
    for c in s.split(|c| *c == b',') {
        let k = c.iter().take_while(|c| b"ugoa".contains(c)).count();
        let who = c[..k].iter().fold(0, |m, c| m | match c { b'u' => 0o4700, b'g' => 0o2070, b'o' => 0o1007, _ => 0o7777 });
        let who = if k == 0 { 0o7777 } else { who };
        let mut r = &c[k..];
        if r.is_empty() { return None; }
        while let [op @ (b'+' | b'-' | b'='), x @ ..] = r {
            let n = x.iter().take_while(|c| !b"+-=".contains(c)).count();
            for (m, folder) in [(&mut f, false), (&mut d, true)] {
                let mut b = 0;
                for c in &x[..n] {
                    let copy = |s: u32| (*m >> s & 7) * 0o111;
                    b |= match c { b'r' => 0o444, b'w' => 0o222, b'x' => 0o111, b'X' => if folder || *m & 0o111 != 0 { 0o111 } else { 0 }, b's' => 0o6000, b't' => 0o1000, b'u' if n == 1 => copy(6), b'g' if n == 1 => copy(3), b'o' if n == 1 => copy(0), _ => return None };
                }
                b &= who;
                match op { b'+' => *m |= b, b'-' => *m &= !b, _ => *m = *m & !who | b }
            }
            r = &x[n..];
        }
        if !r.is_empty() { return None; }
    }
    Some((f, d))
}
