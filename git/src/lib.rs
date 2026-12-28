// Git's commands that read. All others, and any option that isn't known here, go to the original git before anything is printed.
#![no_std]
#[macro_use]
extern crate alloc;
mod graph;
pub mod lines;
pub mod log;
pub mod pairs;
pub mod repo;
pub mod show;
pub mod status;
pub mod store;

use bare::{cli, prelude::*, rt, sys, thread::Lock};
use pairs::Paths;
use repo::{Index, Repo};
use store::*;

/// Where the original may be. The last is for before it's moved out of the way.
const ORIGINALS: &[&str] = &["/usr/libexec/bare/git", "/usr/bin/git"];
static ARGS: Lock<Vec<&'static [u8]>> = Lock::new(vec![]);
/// The folder we were called in, open, once we've left it.
static HOME: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(-1);
/// Bytes of output so far.
static PRINTED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
/// Lets the original do it, whatever it is.
pub fn other() -> ! {
    if rt::getenv(b"BARE_GIT_ONLY").is_some() { cli::die(125, &[b"not done here"]); }
    let args = ARGS.with(|a| a.clone());
    // It starts where we did, before any -C.
    let home = HOME.load(core::sync::atomic::Ordering::Relaxed);
    if home >= 0 { unsafe { rt::call(81, home as usize, 0, 0, 0, 0, 0) }; } // fchdir
    let v: Vec<Vec<u8>> = args.iter().map(|a| sys::cstr(a)).collect();
    let mut p: Vec<*const u8> = v.iter().map(|a| a.as_ptr()).collect();
    p.push(core::ptr::null());
    // Some of it may be printed already. The original's output goes on from there.
    let mut skip = PRINTED.load(core::sync::atomic::Ordering::Relaxed);
    if skip > 0 {
        let Some((from, to)) = sys::pipe() else { cli::exit(128) };
        let pid = unsafe { rt::call(57, 0, 0, 0, 0, 0, 0) }; // fork
        if pid != 0 {
            unsafe { sys::close(to) };
            let mut b = vec![0u8; 64 << 10];
            loop {
                let n = unsafe { rt::call(0, from as usize, b.as_mut_ptr() as usize, b.len(), 0, 0, 0) }.max(0) as usize; // read
                if n == 0 { break; }
                let k = skip.min(n);
                skip -= k;
                cli::write(&b[k..n]);
            }
            let st = bare::proc::wait(pid as i32).1;
            cli::exit(if st & 127 != 0 { 128 + (st & 127) } else { st >> 8 & 255 });
        }
        unsafe { rt::call(33, to as usize, 1, 0, 0, 0, 0) }; // dup2
    }
    // BARE_GIT names another one, for tests.
    for g in rt::getenv(b"BARE_GIT").into_iter().chain(ORIGINALS.iter().map(|g| g.as_bytes())) { let g = sys::cstr(g); unsafe { rt::call(59, g.as_ptr() as usize, p.as_ptr() as usize, rt::ENVP as usize, 0, 0, 0) }; } // execve
    cli::die(127, &[b"the original git isn't there"])
}
/// Output, written once there is much of it.
pub struct Paper(pub Vec<u8>);
impl Paper { pub fn flow(&mut self) { if self.0.len() > 128 << 10 { PRINTED.fetch_add(self.0.len(), core::sync::atomic::Ordering::Relaxed); cli::write(&self.0); self.0.clear(); } } }

/// Whether files have attributes that change how they are compared.
pub fn attributes(r: &Repo, ix: &Index) -> bool {
    let home = rt::getenv(b"HOME").unwrap_or(b"");
    let own = ix.files.iter().filter(|f| f.path.ends_with(b".gitattributes")).map(|f| [&r.root[..], b"/", f.path].concat());
    own.chain([[&r.root[..], b"/.gitattributes"].concat(), [&r.common[..], b"/info/attributes"].concat(), [home, b"/.config/git/attributes"].concat(), b"/etc/gitattributes".to_vec()]).any(|p| {
        let Ok(t) = sys::read_file(&p) else { return false };
        t.split(|c| *c == b'\n').any(|l| {
            let l = l.trim_ascii();
            if l.is_empty() || l[0] == b'#' { return false; }
            if l[0] == b'"' || l[0] == b'[' { return true; }
            l.split(|c| c.is_ascii_whitespace()).filter(|w| !w.is_empty()).skip(1).any(|w| {
                if matches!(w, b"text" | b"text=auto" | b"eol=lf") { r.text.store(true, core::sync::atomic::Ordering::Relaxed); return false; }
                !(matches!(w, b"-text" | b"!text" | b"!eol") || [&b"merge="[..], b"linguist-", b"-linguist-", b"export-", b"-export-", b"-merge", b"gitlab-"].iter().any(|k| w.starts_with(k)))
            })
        })
    })
}
pub fn plain_only(r: &Repo) { if attributes(r, &Index::read(r)) { other() } }
/// Paths from the root for paths from here.
pub fn paths(r: &Repo, v: &[&[u8]]) -> Paths {
    v.iter().map(|p| {
        if p.is_empty() || p[0] == b':' || p.iter().any(|c| b"*?[\\".contains(c)) { other() }
        let p = match p.strip_prefix(&r.root[..]) { Some(b"") => b"".to_vec(), Some(x) if x[0] == b'/' => x.to_vec(), _ if p[0] == b'/' => other(), _ => [&r.prefix[..], p].concat() };
        repo::tidy(&p).unwrap_or_else(|| other())
    }).collect()
}
fn file(a: &[u8]) -> bool { sys::do_stat(a, false).is_some() || !matches!(sys::errno(), sys::ENOENT | 20) }
/// Names of commits, and paths, which may come after `--`.
pub fn split<'a>(r: &Repo, v: &[&'a [u8]]) -> (Vec<&'a [u8]>, Vec<&'a [u8]>) {
    if v.iter().any(|a| a.is_empty()) { other() }
    if let Some(k) = v.iter().position(|a| *a == b"--") { return (v[..k].to_vec(), v[k + 1..].to_vec()); }
    let is = |a: &[u8]| { let a = a.strip_prefix(b"^").unwrap_or(a); match sys::find(a, b"..") { Some(k) => { let b = a[k + 2..].strip_prefix(b".").unwrap_or(&a[k + 2..]); [&a[..k], b].iter().all(|x| x.is_empty() || r.rev(x).is_some()) } None => r.rev(a).is_some() } };
    // Only the first path might be ambiguous. The caller resolves the revisions.
    for (n, &a) in v.iter().enumerate() {
        if a.strip_prefix(b"^").is_some_and(file) { other() }
        let path = a.starts_with(b"./") || a.starts_with(b"../") || matches!(a, b"." | b"..");
        if !file(a) { if path { other() } continue; }
        if !path && is(a) || v[n + 1..].iter().any(|a| !file(a)) { other() }
        return (v[..n].to_vec(), v[n..].to_vec());
    }
    (v.to_vec(), vec![])
}
/// Where to start from, and what to leave out: A, ^A, A..B.
fn tips(r: &Repo, v: &[&[u8]]) -> (Vec<(Oid, bool)>, repo::Parents) {
    let limited = v.iter().any(|a| a.starts_with(b"^") || sys::find(a, b"..").is_some());
    let mut known = repo::Parents::new();
    let mut id = |a: &[u8]| r.resolve(if a.is_empty() { b"HEAD" } else { a }, limited.then_some(&mut known)).and_then(|o| r.commit_id(&o)).unwrap_or_else(|| other());
    let mut t = vec![];
    for a in v {
        if a.is_empty() || *a == b"^" { other() }
        if let Some(k) = sys::find(a, b"..") { if a.get(k + 2) == Some(&b'.') { other() } t.push((id(&a[..k]), true)); t.push((id(&a[k + 2..]), false)); }
        else if a[0] == b'^' { t.push((id(&a[1..]), true)); } else { t.push((id(a), false)); }
    }
    if t.is_empty() { t.push((id(b"HEAD"), false)); }
    (t, known)
}
fn diff(r: &Repo, args: &[&'static [u8]], o: &mut Vec<u8>) -> i32 {
    let mut w = show::Want::new(r);
    let (mut cached, mut free, mut code) = (false, vec![], false);
    for (i, a) in args.iter().enumerate() {
        match *a {
            b"--" => { free.extend_from_slice(&args[i..]); break; }
            b"--cached" | b"--staged" => cached = true, b"--exit-code" => { code = true; w.code = true; } b"--quiet" => { w.quiet = true; code = true; }
            a if a.first() == Some(&b'-') => if !w.option(a) { other() },
            a => free.push(a),
        }
    }
    let (revs, names) = split(r, &free);
    let want = paths(r, &names);
    let ix = Index::read(r);
    if attributes(r, &ix) { other() }
    let tree = |a: &[u8]| r.rev(if a.is_empty() { b"HEAD" } else { a }).and_then(|o| r.tree(&o)).unwrap_or_else(|| other());
    let two = |a: Oid, b: Oid| { let mut v = vec![]; pairs::trees(r, Some(a), Some(b), &[], &want, &mut v); v };
    let v = match &revs[..] {
        [] if cached => pairs::staged(r, r.head().1.map(|t| r.commit(&t).tree), &ix, &want),
        [] => { if ix.conflicts() { other() } pairs::unstaged(r, &ix, None, &want) }
        [a] => if let Some(k) = sys::find(a, b"..") {
            if cached { other() }
            if a.get(k + 2) == Some(&b'.') {
                let id = |a: &[u8]| r.rev(if a.is_empty() { b"HEAD" } else { a }).and_then(|o| r.commit_id(&o)).unwrap_or_else(|| other());
                let (x, y) = (id(&a[..k]), id(&a[k + 3..]));
                two(r.commit(&log::base(r, x, y).unwrap_or_else(|| other())).tree, r.commit(&y).tree)
            } else { two(tree(&a[..k]), tree(&a[k + 2..])) }
        } else if a[0] == b'^' { other() } else if cached { pairs::staged(r, Some(tree(a)), &ix, &want) } else { if ix.conflicts() { other() } pairs::unstaged(r, &ix, Some(Some(tree(a))), &want) },
        [a, b] if !cached && ![a, b].iter().any(|x| x[0] == b'^' || sys::find(x, b"..").is_some()) => two(tree(a), tree(b)),
        _ => other(),
    };
    w.sound();
    // Git's answer to this is always the same.
    if code && (w.summary || w.raw) { other() }
    if !w.any() && !w.quiet { w.patch = true; }
    if w.quiet { let q = w; w = show::Want::new(r); w.quiet = true; w.renames = q.renames; w.filter = q.filter; }
    let res = show::show(r, &w, v, o);
    (code && res.any) as i32 | (res.bad as i32) << 1
}
fn rev_parse(r: &Repo, args: &[&'static [u8]], o: &mut Vec<u8>) -> i32 {
    let (mut whole, mut short, mut name, mut verify, mut quiet, mut n) = (false, None::<Option<usize>>, false, false, false, 0);
    // The order of the options matters, so only what can't be mistaken is done here.
    for a in args {
        let line = |o: &mut Vec<u8>, b: &[u8]| { o.extend_from_slice(b); o.push(b'\n'); };
        // From here, if it's here or above.
        let near = |p: &[u8]| -> Vec<u8> { if whole { return p.to_vec(); } if r.prefix.is_empty() && p == [&r.root[..], b"/.git"].concat() { return b".git".to_vec(); } p.to_vec() };
        match *a {
            b"--path-format=absolute" => whole = true, b"--verify" => verify = true, b"-q" | b"--quiet" => quiet = true, b"--abbrev-ref" => name = true, b"--short" => { short = Some(None); verify = true; }
            b"--show-toplevel" => line(o, &r.root), b"--is-inside-work-tree" => line(o, b"true"), b"--is-bare-repository" => line(o, b"false"), b"--show-prefix" => line(o, &r.prefix), b"--is-inside-git-dir" => line(o, b"false"), b"--is-shallow-repository" => line(o, b"false"),
            b"--absolute-git-dir" => line(o, &r.dir),
            b"--git-dir" => line(o, &near(&r.dir)),
            b"--git-common-dir" => { if !whole && !r.prefix.is_empty() { other() } line(o, &near(&r.common)) }
            a if let Some(k) = a.strip_prefix(b"--short=") => { short = Some(Some(core::str::from_utf8(k).ok().and_then(|k| k.parse().ok()).unwrap_or_else(|| other()))); if short < Some(Some(4)) { other() } verify = true; }
            a if a.first() == Some(&b'-') || a.is_empty() || a == b".." => other(),
            a => {
                n += 1;
                if name {
                    let b = if a == b"HEAD" || a == b"@" { let (h, t) = r.head(); if t.is_none() { other() } h.map_or(b"HEAD".to_vec(), |h| status::brief(&h).to_vec()) } else if a.ends_with(b"@{u}") || a.ends_with(b"@{upstream}") { let (h, _) = r.head(); if a[0] != b'@' { other() } let u = r.upstream(status::brief(&h.unwrap_or_else(|| other()))).unwrap_or_else(|| other()); if r.follow(&u).is_none_or(|x| x.1.is_none()) { other() } status::brief(&u).to_vec() } else { other() };
                    line(o, &b);
                    continue;
                }
                if sys::find(a, b"..").is_some() { let k = sys::find(a, b"..").unwrap(); if verify || a.get(k + 2) == Some(&b'.') { other() } let id = |x: &[u8]| r.rev(if x.is_empty() { b"HEAD" } else { x }).unwrap_or_else(|| other()); let (x, y) = (id(&a[..k]), id(&a[k + 2..])); line(o, &hex(&y)); line(o, &[b"^", &hex(&x)[..]].concat()); continue; }
                let (a, not) = match a.strip_prefix(b"^") { Some(a) => (a, "^"), None => (a, "") };
                let Some(id) = r.rev(a) else { if verify && quiet && args.len() == n + verify as usize + quiet as usize && short.is_none() { return 1; } other() };
                o.extend(not.bytes());
                line(o, &match short { Some(k) => r.store.short(&id, k), None => hex(&id) });
            }
        }
    }
    if verify && n != 1 { other() }
    0
}
fn ls_files(r: &Repo, args: &[&'static [u8]], o: &mut Vec<u8>) -> i32 {
    let (mut null, mut stage, mut others, mut standard, mut names, mut dashes) = (false, false, false, false, vec![], false);
    for a in args { if dashes { names.push(*a); continue; } match *a { b"--" => dashes = true, b"-z" => null = true, b"-s" | b"--stage" => stage = true, b"-o" | b"--others" => others = true, b"--exclude-standard" => standard = true, b"-c" | b"--cached" => {} a if a.first() == Some(&b'-') => other(), a => names.push(a) } }
    if others != standard || others && (stage || args.contains(&&b"-c"[..]) || args.contains(&&b"--cached"[..])) { other() }
    let mut want = paths(r, &names);
    // Only what is here and below.
    if want.is_empty() && !r.prefix.is_empty() { want.push(r.prefix[..r.prefix.len() - 1].to_vec()); }
    let ix = Index::read(r);
    let end = if null { 0 } else { b'\n' };
    let name = |p: &[u8]| { let p = status::from_here(&r.prefix, p); if null { p } else { show::quote(r, &p, false) } };
    if others { for p in status::unknown(r, &ix, &want, true) { o.extend(name(&p)); o.push(end); } return 0; }
    for f in &ix.files { if !pairs::wanted(&want, f.path) { continue; } if stage { o.extend([format!("{:06o} ", f.mode).as_bytes(), &hex(f.oid), format!(" {}\t", f.stage).as_bytes()].concat()); } o.extend(name(f.path)); o.push(end); }
    0
}
fn ls_tree(r: &Repo, args: &[&'static [u8]], o: &mut Vec<u8>) -> i32 {
    let (mut deep, mut names, mut long, mut null, mut free) = (false, false, false, false, vec![]);
    for a in args { match *a { b"-r" => deep = true, b"--name-only" | b"--name-status" => names = true, b"-l" | b"--long" => long = true, b"-rl" | b"-lr" => { deep = true; long = true; } b"-z" => null = true, b"--" => {} a if a.first() == Some(&b'-') => other(), a => free.push(a) } }
    if free.is_empty() || !r.prefix.is_empty() { other() }
    let t = r.rev(free[0]).and_then(|x| r.tree(&x)).unwrap_or_else(|| other());
    // A slash at the end means what is inside.
    let into: Vec<&[u8]> = free[1..].iter().filter(|p| p.ends_with(b"/")).copied().collect();
    let want = paths(r, &free[1..]);
    fn go(r: &Repo, t: Oid, base: &[u8], want: &Paths, f: &mut dyn FnMut(&repo::Entry, &[u8]) -> bool) {
        if base.len() > 4000 { other() }
        let d = r.store.read(&t).unwrap_or_else(|| other()).1;
        for e in repo::entries(&d) { let p = [base, e.name].concat(); if !pairs::inside(want, &p) { continue; } if f(&e, &p) { go(r, *e.oid, &[&p[..], b"/"].concat(), want, f); } }
    }
    go(r, t, &[], &want, &mut |e, p| {
        let dir = e.mode == 0o40000;
        if dir && (deep || !pairs::wanted(&want, p) || into.iter().any(|i| &i[..i.len() - 1] == p) || want.iter().any(|w| w.len() > p.len() && w[p.len()] == b'/' && w.starts_with(p))) { return true; }
        if !pairs::wanted(&want, p) || !dir && !want.is_empty() && !free[1..].iter().zip(&want).any(|(f, w)| !(f.ends_with(b"/") && w == p) && pairs::wanted(&vec![w.clone()], p)) { return false; }
        if !names {
            let k = if dir { "tree" } else if e.mode == 0o160000 { "commit" } else { "blob" };
            o.extend([format!("{:06o} {} ", e.mode, k).as_bytes(), &hex(e.oid)].concat());
            if long { o.extend(if k == "blob" { format!(" {:>7}", r.store.stat(e.oid).unwrap_or_else(|| other()).1) } else { format!(" {:>7}", "-") }.bytes()); }
            o.push(b'\t');
        }
        o.extend(if null { p.to_vec() } else { show::quote(r, p, false) });
        o.push(if null { 0 } else { b'\n' });
        false
    });
    0
}
fn run(r: &Repo, cmd: &[u8], args: &[&'static [u8]], out: &mut Paper) -> i32 {
    let id = |a: &[u8]| r.rev(a).and_then(|o| r.commit_id(&o)).unwrap_or_else(|| other());
    let o = &mut out.0;
    match cmd {
        b"status" => status::main(r, args, o),
        b"diff" => diff(r, args, o),
        b"log" => log::main(r, args, false, out),
        b"show" => log::main(r, args, true, out),
        b"rev-parse" => rev_parse(r, args, o),
        b"ls-files" => ls_files(r, args, o),
        b"ls-tree" => ls_tree(r, args, o),
        b"branch" if args == [b"--show-current"] => { if let Some(h) = r.head().0 { o.extend_from_slice(h.strip_prefix(b"refs/heads/").unwrap_or(&h)); o.push(b'\n'); } 0 }
        b"remote" if args == [b"-v"] => {
            // Settings for pushing elsewhere are rare.
            if r.config.iter().any(|c| c.0.starts_with(b"url.") || c.0.ends_with(b".pushurl") || c.0.starts_with(b"remote.") && c.0.ends_with(b".promisor")) || r.has_file(b"remotes") || r.has_file(b"branches") { other() }
            let mut v: Vec<(&[u8], &[u8])> = r.config.iter().filter_map(|c| Some((c.0.strip_prefix(b"remote.")?.strip_suffix(b".url")?, &c.1[..]))).collect();
            v.sort();
            if v.windows(2).any(|w| w[0].0 == w[1].0) || r.config.iter().any(|c| c.0.strip_prefix(b"remote.").is_some_and(|n| n.contains(&b'.') && !v.iter().any(|x| n.starts_with(x.0)))) { other() }
            for (n, u) in v { for k in ["fetch", "push"] { o.extend([n, b"\t", u, b" (", k.as_bytes(), b")\n"].concat()); } }
            0
        }
        b"merge-base" => match args {
            [b"--is-ancestor", a, b] => { let (a, b) = (id(a), id(b)); (log::base(r, a, b) != Some(a)) as i32 }
            [a, b] if a[0] != b'-' && b[0] != b'-' => match log::base(r, id(a), id(b)) { Some(x) => { o.extend(hex(&x)); o.push(b'\n'); 0 } None => 1 },
            _ => other(),
        },
        b"cat-file" => match args {
            [k @ (b"-t" | b"-s" | b"-p" | b"-e" | b"blob"), a] => {
                let x = r.rev(a).unwrap_or_else(|| other());
                let s = r.store.stat(&x).unwrap_or_else(|| other());
                match *k { b"-t" => o.extend([s.0.name().as_bytes(), b"\n"].concat()), b"-s" => o.extend(format!("{}\n", s.1).bytes()), b"-e" => {} _ if s.0 == Kind::Tree || *k == b"blob" && s.0 != Kind::Blob => other(), _ => o.extend_from_slice(&r.store.read(&x).unwrap_or_else(|| other()).1) }
                0
            }
            _ => other(),
        },
        b"rev-list" => match args {
            [b"--count", rest @ ..] if !rest.is_empty() && rest.iter().all(|a| !a.is_empty() && a[0] != b'-' && !file(a.strip_prefix(b"^").unwrap_or(a))) => {
                let n = log::count(r, tips(r, rest));
                o.extend(format!("{}\n", n).bytes());
                0
            }
            _ => other(),
        },
        _ => other(),
    }
}
pub fn main(args: &[&'static [u8]]) -> i32 {
    ARGS.with(|a| *a = args.to_vec());
    bare::RESCUE.with(|r| *r = Some(other));
    // On a terminal there are colours and a pager.
    if cli::base(args[0]) != b"git" || unsafe { sys::isatty(1) } == 1 { other() }
    // Variables that change what Git does, but for those that don't matter here.
    unsafe {
        let mut e = rt::ENVP;
        while !e.is_null() && !(*e).is_null() {
            let v = sys::from_c(*e);
            e = e.add(1);
            if v.starts_with(b"GIT_") && !["PAGER", "EDITOR", "SEQUENCE_EDITOR", "TERMINAL_PROMPT", "OPTIONAL_LOCKS", "ASKPASS", "SSH", "SSH_COMMAND", "AUTHOR_NAME", "AUTHOR_EMAIL", "AUTHOR_DATE", "COMMITTER_NAME", "COMMITTER_EMAIL", "COMMITTER_DATE", "MERGE_AUTOEDIT", "LFS_SKIP_SMUDGE", "CONFIG_NOSYSTEM", "ATTR_NOSYSTEM", "DEFAULT_HASH", "DEFAULT_REF_FORMAT", "MERGE_VERBOSITY", "EXEC_PATH", "TEMPLATE_DIR", "CEILING_DIRECTORIES", "TRACE_BARE", "TRACE2_EVENT_NESTING"].iter().any(|k| v[4..].starts_with(k.as_bytes()) && v[4 + k.len()..].starts_with(b"=")) && (!v.starts_with(b"GIT_TEST_") || v.starts_with(b"GIT_TEST_DATE")) { other() }
        }
    }
    // Git speaks other languages.
    let lang = [&b"LANGUAGE"[..], b"LC_ALL", b"LC_MESSAGES", b"LANG"].iter().filter_map(|n| rt::getenv(n)).find(|v| !v.is_empty()).unwrap_or(b"C");
    if !(lang.starts_with(b"en") || lang.starts_with(b"C") || lang == b"POSIX") { other() }
    let (mut i, mut config) = (1, vec![]);
    while i < args.len() && args[i].first() == Some(&b'-') {
        match args[i] {
            b"-C" => { if HOME.load(core::sync::atomic::Ordering::Relaxed) < 0 { HOME.store(unsafe { sys::open(b".\0".as_ptr(), 0o10200000 | sys::O_CLOEXEC, 0) }, core::sync::atomic::Ordering::Relaxed); } let d = args.get(i + 1).copied().unwrap_or_else(|| other()); if !d.is_empty() && unsafe { rt::call(80, sys::cstr(d).as_ptr() as usize, 0, 0, 0, 0, 0) } < 0 { other() } i += 1; } // chdir
            b"-c" => { let v = args.get(i + 1).copied().unwrap_or_else(|| other()); let k = sys::find_byte(v, b'=').unwrap_or_else(|| other()); if v[..k].iter().filter(|c| **c == b'.').count() != 1 { other() } config.push((v[..k].to_ascii_lowercase(), v[k + 1..].to_vec())); i += 1; }
            b"--no-pager" | b"--no-optional-locks" | b"-P" => {}
            _ => other(),
        }
        i += 1;
    }
    let Some(cmd) = args.get(i) else { other() };
    if !matches!(*cmd, b"status" | b"diff" | b"log" | b"show" | b"rev-parse" | b"ls-files" | b"ls-tree" | b"branch" | b"remote" | b"merge-base" | b"cat-file" | b"rev-list") { other() }
    let r = Repo::open(config);
    let mut out = Paper(vec![]);
    let st = run(&r, cmd, &args[i + 1..], &mut out);
    cli::write(&out.0);
    st
}
