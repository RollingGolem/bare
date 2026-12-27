// Builtin commands (printf and test live in fmt.rs).
use crate::prelude::*;
use crate::arith::{atoi, itoa};
use crate::ast::*;
use crate::exec::{on_signal, AV, T_DEBUG, T_ERR, T_RETURN};
use crate::expand::{attr_flags, quote_key};
use crate::parse::{is_keyword, is_name, P};
use crate::pattern::Pat;
use crate::shell::*;
use crate::sys;
use crate::vars::*;
use alloc::rc::Rc;

pub static BUILTINS: &[(&str, BFn)] = &[
    (".", source), (":", ok), ("[", crate::fmt::test), ("alias", alias), ("bg", no_job), ("bind", ok), ("break", brk), ("builtin", builtin), ("caller", caller), ("cd", cd),
    ("command", command), ("compgen", compgen), ("complete", ok), ("compopt", ok), ("continue", brk), ("declare", decl), ("dirs", dirs), ("disown", disown), ("echo", echo),
    ("enable", enable), ("eval", eval), ("exec", ok), ("exit", exit), ("export", decl), ("false", no), ("fc", ok), ("fg", no_job), ("getopts", getopts), ("hash", hash),
    ("help", help), ("history", ok), ("jobs", jobs), ("kill", kill), ("let", let_), ("local", decl), ("logout", no_job), ("mapfile", mapfile), ("popd", popd),
    ("printf", crate::fmt::printf), ("pushd", pushd), ("pwd", pwd), ("read", read), ("readarray", mapfile), ("readonly", decl), ("return", ret), ("set", set), ("shift", shift),
    ("shopt", shopt), ("source", source), ("suspend", no_job), ("test", crate::fmt::test), ("times", times), ("trap", trap), ("true", ok), ("type", type_), ("typeset", decl),
    ("ulimit", ulimit), ("umask", umask), ("unalias", unalias), ("unset", unset), ("wait", wait),
];
pub const SPECIAL: &[&[u8]] = &[b".", b":", b"break", b"continue", b"eval", b"exec", b"exit", b"export", b"readonly", b"return", b"set", b"shift", b"source", b"times", b"trap", b"unset"];

fn ok(_: &mut Shell, _: &[B]) -> i32 { 0 }
fn no(_: &mut Shell, _: &[B]) -> i32 { 1 }
fn bad(sh: &mut Shell, a: &[B], o: &[u8], usage: &str) -> i32 {
    sh.errf(&[&a[0], b": ", o, b": invalid option"]);
    let _ = sys::write_all(2, format!("{}: usage: {} {}\n", String::from_utf8_lossy(&a[0]), String::from_utf8_lossy(&a[0]), usage).as_bytes());
    2
}
fn decl(sh: &mut Shell, a: &[B]) -> i32 { declare(sh, a, vec![]) }

fn echo(sh: &mut Shell, a: &[B]) -> i32 {
    let (mut nl, mut esc) = (true, sh.so[so::xpg_echo]);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' && a[i][1..].iter().all(|c| matches!(c, b'n' | b'e' | b'E')) {
        for c in &a[i][1..] { match c { b'n' => nl = false, b'e' => esc = true, _ => esc = false } }
        i += 1;
    }
    let first = i;
    while i < a.len() {
        if i > first { sh.out.push(b' '); }
        if esc { let (s, stop) = crate::fmt::escapes(&a[i], true); sh.w(&s); if stop { return 0; } } else { sh.w(&a[i]); }
        i += 1;
    }
    if nl { sh.w(b"\n"); }
    0
}
fn count_arg(sh: &mut Shell, a: &[B], def: i64) -> Result<i64, i32> {
    match a[1..].iter().find(|x| *x != b"--") { None => Ok(def), Some(x) => match atoi(x) { Some(n) => Ok(n), None => { sh.errf(&[&a[0], b": ", x, b": numeric argument required"]); Err(2) } } }
}
fn exit(sh: &mut Shell, a: &[B]) -> i32 {
    let a: Vec<B> = a.iter().filter(|x| *x != b"--").cloned().collect();
    let st = sh.status as i64;
    let Ok(n) = count_arg(sh, &a, st) else { return 2 };
    if a.len() > 2 && atoi(&a[1]).is_some() { sh.err("exit: too many arguments"); return 1; }
    sh.uw = Uw::Exit;
    sh.exit_code = (n & 255) as i32;
    // The EXIT trap still sees the function that called exit.
    if sh.traps[0].is_some() && sh.in_func() { sh.uw = Uw::None; let c = sh.exit_code; sh.finish(c); }
    sh.exit_code
}
fn ret(sh: &mut Shell, a: &[B]) -> i32 {
    let a: Vec<B> = a.iter().filter(|x| *x != b"--").cloned().collect();
    if !sh.in_func() && sh.sourced == 0 && !sh.frames.iter().any(|f| *f.func == b"funsub") { sh.err("return: can only `return' from a function or sourced script"); return 2; }
    let st = sh.status as i64;
    let n = count_arg(sh, &a, st).unwrap_or(2);
    if a.len() > 2 && atoi(&a[1]).is_some() { sh.err("return: too many arguments"); return 1; }
    sh.uw = Uw::Return;
    (n & 255) as i32
}
fn brk(sh: &mut Shell, a: &[B]) -> i32 {
    if sh.loops == 0 { sh.errf(&[&a[0], b": only meaningful in a `for', `while', or `until' loop"]); return 0; }
    match count_arg(sh, a, 1) {
        Ok(n) if n > 0 => { let n = (n as u32).min(sh.loops); sh.uw = if a[0] == b"break" { Uw::Break(n) } else { Uw::Continue(n) }; 0 }
        Ok(n) => { sh.errf(&[&a[0], b": ", &itoa(n), b": loop count out of range"]); sh.uw = Uw::Break(sh.loops); 1 }
        Err(_) => { sh.uw = Uw::Exit; sh.exit_code = 128; 128 }
    }
}
fn shift(sh: &mut Shell, a: &[B]) -> i32 {
    match count_arg(sh, a, 1) {
        Ok(n) if n < 0 => { sh.err("shift: shift count out of range"); 1 }
        Ok(n) if n as usize > sh.params.len() => { if sh.so[so::shift_verbose] { sh.err("shift: shift count out of range"); } 1 }
        Ok(n) => { sh.params.drain(..n as usize); 0 }
        Err(_) => 1,
    }
}
fn eval(sh: &mut Shell, a: &[B]) -> i32 {
    let a = if a.get(1).map_or(false, |x| x == b"--") { &a[2..] } else { &a[1..] };
    if a.is_empty() { return 0; }
    if a[0].len() > 1 && a[0][0] == b'-' && a.len() == 1 && a[0][1].is_ascii_alphabetic() { return bad(sh, &[b"eval".to_vec()], &a[0], "[arg ...]"); }
    let line = sh.line;
    let st = sh.run_src(a.join(&b' '), line, false);
    if sh.uw == Uw::Discard { sh.uw = Uw::None; }
    st
}
fn source(sh: &mut Shell, a: &[B]) -> i32 {
    let mut i = 1;
    let mut dirs = None;
    if a.get(1).map_or(false, |x| x == b"-p") { dirs = a.get(2).cloned(); i = 3; }
    if a.get(i).map_or(false, |x| x == b"--") { i += 1; }
    let Some(f) = a.get(i) else { sh.errf(&[&a[0], b": filename argument required"]); return 2; };
    let given = dirs.is_some();
    let path = if f.contains(&b'/') { f.clone() } else {
        let found = if sh.so[so::sourcepath] || dirs.is_some() { let p = dirs.unwrap_or_else(|| sh.get_str(s::PATH)); p.split(|&c| c == b':').map(|d| [if d.is_empty() { b"." } else { d }, b"/", f].concat()).find(|p| sys::do_stat(p, true).map_or(false, |s| s.mode & sys::S_IFMT == sys::S_IFREG)) } else { None };
        match found { Some(p) => p, None if given || sh.o.posix => { sh.errf(&[&a[0], b": ", f, b": file not found"]); if sh.o.posix { sh.uw = Uw::Exit; sh.exit_code = 1; } return 1; } None => f.clone() }
    };
    sh.flush();
    sh.sync_read();
    if sys::is_dir(&path) { sh.errf(&[&a[0], b": ", f, b": is a directory"]); return 1; }
    let text = match sys::read_file(&path) { Ok(t) => t, Err(e) => { sh.errf(&[f, b": ", &sys::strerr(e)]); if sh.o.posix { sh.uw = Uw::Exit; sh.exit_code = 1; } return 1; } };
    let head = &text[..text.len().min(80)];
    if head[..sys::find_byte(head, b'\n').unwrap_or(head.len())].contains(&0) { sh.errf(&[&a[0], b": ", &path, b": cannot execute binary file"]); return 126; }
    let src: Rc<[u8]> = path.into();
    let args = a.len() > i + 1;
    let was_set = core::mem::replace(&mut sh.params_set, false);
    let saved = if args { Some(core::mem::replace(&mut sh.params, a[i + 1..].to_vec())) } else { None };
    sh.frames.push(Frame { saved: vec![], func: Rc::new(b"source".to_vec()), line: sh.line, src: src.clone(), is_func: false, opts: None });
    let old = core::mem::replace(&mut sh.src, src);
    sh.sourced += 1;
    let dbg = if sh.o.functrace { None } else { sh.any_dbg = false; sh.traps[T_DEBUG].take() };
    let line = sh.line;
    let mut st = sh.run_src(text, 1, false);
    sh.line = line;
    sh.sourced -= 1;
    sh.restore_dbg(dbg);
    sh.src = old;
    // Locals declared while sourcing belong to the enclosing function.
    let f = sh.frames.pop().unwrap();
    if let Some(p) = sh.frames.last_mut() { p.saved.extend(f.saved); }
    if let Some(p) = saved { if !sh.params_set { sh.params = p; } }
    sh.params_set |= was_set;
    if sh.uw == Uw::Return { sh.uw = Uw::None; }
    if sh.uw == Uw::None && sh.traps[T_RETURN].is_some() { sh.status = st; sh.run_trap(T_RETURN); }
    if sh.uw == Uw::Exit { st = sh.exit_code; }
    st
}
fn builtin(sh: &mut Shell, a: &[B]) -> i32 {
    if a.len() < 2 { return 0; }
    match sh.slot(intern(&a[1])).builtin { Some(f) => f(sh, &a[1..]), None => { sh.errf(&[b"builtin: ", &a[1], b": not a shell builtin"]); 1 } }
}
fn let_(sh: &mut Shell, a: &[B]) -> i32 {
    if a.len() < 2 { sh.err("let: expression expected"); return 1; }
    let mut n = 0;
    for x in &a[1 + (a[1] == b"--") as usize..] { match sh.arith_text(x) { Ok(v) => n = v, Err(m) => { sh.err(&format!("let: {}", m)); return 1; } } }
    (n == 0) as i32
}

// ---- command lookup ----
/// kinds: a alias, k keyword, f function, b builtin, p file
fn lookup(sh: &mut Shell, n: &[u8], all: bool, path_only: bool, nofunc: bool) -> Vec<(u8, B)> {
    let mut v = Vec::new();
    let y = intern(n);
    if !path_only {
        if sh.so[so::expand_aliases] { if let Some(x) = sh.slot(y).alias.clone() { v.push((b'a', x)); } }
        if is_keyword(n) || matches!(n, b"in" | b"]]") { v.push((b'k', B::new())); }
        if sh.o.posix && SPECIAL.contains(&n) && sh.slot(y).builtin.is_some() { v.push((b'b', B::new())); }
        if !nofunc { if sh.func(y).is_some() { v.push((b'f', B::new())); } }
        if sh.slot(y).builtin.is_some() && !v.iter().any(|x| x.0 == b'b') { v.push((b'b', B::new())); }
        if !v.is_empty() && !all { v.truncate(1); return v; }
    }
    if n.contains(&b'/') { if unsafe { sys::access(sys::cstr(n).as_ptr(), 1) } == 0 && !sys::is_dir(n) { v.push((b'p', n.to_vec())); } return v; }
    if all {
        let p = sh.get_str(s::PATH);
        for d in p.split(|&c| c == b':') {
            let f = [if d.is_empty() { b"." } else { d }, b"/", n].concat();
            if unsafe { sys::access(sys::cstr(&f).as_ptr(), 1) } == 0 && !sys::is_dir(&f) { v.push((b'p', f)); }
        }
    } else if let Some((h, _)) = sh.slot(y).hash.as_mut().map(|h| { h.1 = h.1.wrapping_add(1); h.clone() }) { v.push((b'h', h[..h.len() - 1].to_vec())); }
    else if let Some(p) = sh.search(n, true) { if unsafe { sys::access(sys::cstr(&p).as_ptr(), 1) } == 0 { v.push((b'p', p)); } }
    v
}
fn command(sh: &mut Shell, a: &[B]) -> i32 {
    let mut i = 1;
    let mut mode = 0;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        if a[i] == b"--" { i += 1; break; }
        for &c in &a[i][1..] { match c { b'v' | b'V' => mode = c, b'p' => {} _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-pVv] command [arg ...]"); } } }
        i += 1;
    }
    if i >= a.len() { return 0; }
    if mode == 0 { return 127; }
    let mut st = 1;
    for n in &a[i..] {
        if let Some((k, p)) = lookup(sh, n, false, false, false).pop() {
            st = 0;
            if mode == b'V' { describe(sh, n, k, &p); continue; }
            let l = match k { b'a' => [b"alias ", &n[..], b"=", &squote(&p)].concat(), b'p' | b'h' => p, _ => n.clone() };
            sh.w(&l);
            sh.w(b"\n");
        } else if mode == b'V' { sh.errf(&[b"command: ", n, b": not found"]); }
    }
    st
}
fn describe(sh: &mut Shell, n: &[u8], k: u8, p: &[u8]) {
    let t = match k {
        b'a' => [n, b" is aliased to `", p, b"'\n"].concat(),
        b'k' => [n, b" is a shell keyword\n"].concat(),
        b'f' => { let f = sh.func(intern(n)).unwrap().def.clone(); [n, b" is a function\n", &crate::print::function(&f), b"\n"].concat() }
        b'b' => if sh.o.posix && SPECIAL.contains(&n) { [n, b" is a special shell builtin\n"].concat() } else { [n, b" is a shell builtin\n"].concat() },
        b'h' => [n, b" is hashed (", p, b")\n"].concat(),
        _ => [n, b" is ", p, b"\n"].concat(),
    };
    sh.w(&t);
}
fn type_(sh: &mut Shell, a: &[B]) -> i32 {
    let (mut t, mut all, mut path, mut force, mut nf) = (false, false, false, false, false);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        if a[i] == b"--" { i += 1; break; }
        for &c in &a[i][1..] { match c { b't' => t = true, b'a' => all = true, b'p' => path = true, b'P' => force = true, b'f' => nf = true, _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-afptP] name [name ...]"); } } }
        i += 1;
    }
    let mut st = 0;
    for n in &a[i..] {
        let v = lookup(sh, n, all, force, nf);
        if v.is_empty() { st = 1; if !t && !path && !force { sh.errf(&[b"type: ", n, b": not found"]); } continue; }
        for (k, p) in v {
            if t { let w: &[u8] = match k { b'a' => b"alias\n", b'k' => b"keyword\n", b'f' => b"function\n", b'b' => b"builtin\n", _ => b"file\n" }; sh.w(w); }
            else if path || force { if k == b'p' || k == b'h' { sh.w(&p); sh.w(b"\n"); } }
            else { describe(sh, n, k, &p); }
        }
    }
    st
}
fn hash(sh: &mut Shell, a: &[B]) -> i32 {
    let mut i = 1;
    let mut st = 0;
    let (mut t, mut del, mut l) = (false, false, false);
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        match &a[i][..] {
            b"-l" => l = true, b"-lt" | b"-tl" => { l = true; t = true; }
            b"-r" => for c in &mut sh.cmds { c.hash = None; },
            b"-t" => t = true, b"-d" => del = true,
            b"-p" if i + 2 < a.len() => { let y = intern(&a[i + 2]); sh.slot(y).hash = Some((Rc::new(sys::cstr(&a[i + 1])), 0)); return 0; }
            _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-lr] [-p pathname] [-dt] [name ...]"); }
        }
        i += 1;
    }
    if l && i >= a.len() {
        for i in 0..sh.cmds.len() { if let Some(h) = &sh.cmds[i].hash { let o = [b"builtin hash -p ", &h.0[..h.0.len() - 1], b" ", Sym(i as u32).name(), b"\n"].concat(); sh.w(&o); } }
        return 0;
    }
    if a.len() == 1 {
        let l: Vec<B> = sh.cmds.iter().filter_map(|c| c.hash.as_ref()).filter(|h| h.1 != u32::MAX).map(|h| format!("{:4}\t{}\n", h.1, String::from_utf8_lossy(&h.0[..h.0.len() - 1])).into_bytes()).collect();
        if l.is_empty() { sh.w(b"hash: hash table empty\n"); } else { sh.w(b"hits\tcommand\n"); for x in l { sh.w(&x); } }
        return 0;
    }
    for n in &a[i..] {
        let y = intern(n);
        if t || del { match sh.slot(y).hash.clone() { Some(h) => if t { if let Some(h) = &mut sh.slot(y).hash { h.1 = h.1.wrapping_add(1); } if l { sh.w(b"builtin hash -p "); } else if a.len() > i + 1 { sh.w(n); sh.w(b"\t"); } sh.w(&h.0[..h.0.len() - 1]); if l { sh.w(b" "); sh.w(n); } sh.w(b"\n"); } else { sh.slot(y).hash = None; }, None => { sh.errf(&[b"hash: ", n, b": not found"]); st = 1; } } continue; }
        if n.contains(&b'/') || sh.slot(y).builtin.is_some() || sh.func(y).is_some() { continue; }
        sh.slot(y).hash = None;
        if sh.find_path(n).is_none() { sh.errf(&[b"hash: ", n, b": not found"]); st = 1; } else if let Some(h) = &mut sh.slot(y).hash { h.1 = 0; }
    }
    st
}
fn alias(sh: &mut Shell, a: &[B]) -> i32 {
    let mut st = 0;
    let i = if a.get(1).map_or(false, |x| x == b"-p" || x == b"--") { 2 } else { 1 };
    if a.len() == 1 || a[1] == b"-p" {
        let mut l: Vec<B> = (0..sh.cmds.len()).filter_map(|i| sh.cmds[i].alias.as_ref().map(|v| [b"alias ", Sym(i as u32).name(), b"=", &squote(v), b"\n"].concat())).collect();
        l.sort();
        for x in l { sh.w(&x); }
    }
    for x in &a[i.min(a.len())..] {
        match sys::find_byte(x, b'=').filter(|&n| n > 0) {
            Some(n) => { let y = intern(&x[..n]); sh.slot(y).alias = Some(x[n + 1..].to_vec()); }
            None => match sh.slot(intern(x)).alias.clone() { Some(v) => sh.w(&[b"alias ", &x[..], b"=", &squote(&v), b"\n"].concat()), None => { sh.errf(&[b"alias: ", x, b": not found"]); st = 1; } },
        }
    }
    st
}
fn unalias(sh: &mut Shell, a: &[B]) -> i32 {
    if a.len() < 2 { return bad(sh, a, b"", "[-a] name [name ...]"); }
    let mut st = 0;
    for x in &a[1..] {
        if x == b"-a" { for c in &mut sh.cmds { c.alias = None; } return 0; }
        if x == b"--" { continue; }
        let s = sh.slot(intern(x));
        if s.alias.take().is_none() { sh.errf(&[b"unalias: ", x, b": not found"]); st = 1; }
    }
    st
}
fn enable(sh: &mut Shell, a: &[B]) -> i32 {
    let has = |c: u8| a[1..].iter().any(|x| x.starts_with(b"-") && x.contains(&c));
    let (off, all, special) = (has(b'n'), has(b'a'), has(b's'));
    let names: Vec<&B> = a[1..].iter().filter(|x| x[..].first() != Some(&b'-')).collect();
    if names.is_empty() { for (n, _) in BUILTINS { if special && !SPECIAL.contains(&n.as_bytes()) { continue; } let on = sh.slot(intern(n.as_bytes())).builtin.is_some(); if on != off || all { sh.w(format!("enable {}{}\n", if on { "" } else { "-n " }, n).as_bytes()); } } return 0; }
    let mut st = 0;
    for n in names {
        match BUILTINS.iter().find(|b| b.0.as_bytes() == &n[..]) { Some(b) => sh.slot(intern(n)).builtin = if off { None } else { Some(b.1) }, None => { sh.errf(&[b"enable: ", n, b": not a shell builtin"]); st = 1; } }
    }
    st
}
fn help(sh: &mut Shell, a: &[B]) -> i32 {
    if a.len() == 1 { sh.w(b"agentsh, a bash-compatible shell. Builtins:\n"); for (n, _) in BUILTINS { sh.w(n.as_bytes()); sh.w(b"\n"); } return 0; }
    for n in &a[1..] { if n[..].first() == Some(&b'-') { continue; } if sh.slot(intern(n)).builtin.is_some() || is_keyword(n) { sh.w(&[&n[..], b": ", n, b"\n    See the bash manual.\n"].concat()); } else { sh.errf(&[b"help: no help topics match `", n, b"'"]); return 1; } }
    0
}
fn compgen(sh: &mut Shell, a: &[B]) -> i32 {
    let mut l: Vec<B> = Vec::new();
    let mut i = 1;
    let mut pre = B::new();
    let files = |sh: &mut Shell, a: &[B], dirs: bool| -> Vec<B> {
        let p = a.last().filter(|x| x[..].first() != Some(&b'-')).cloned().unwrap_or_default();
        let mut q = B::new();
        for &c in &p { if b"*?[\\".contains(&c) { q.push(b'\\'); } q.push(c); }
        q.push(b'*');
        let mut r = crate::pattern::glob(&q, crate::pattern::GO { po: sh.po(false), dot: false, star2: false, dots: false });
        if dirs { r.retain(|x| sys::is_dir(x)); }
        r
    };
    while i < a.len() {
        let o = &a[i];
        let kind: &[u8] = match &o[..] {
            b"-A" => { i += 1; a.get(i).map_or(b"", |x| &x[..]) }
            b"-c" => b"command", b"-b" => b"builtin", b"-k" => b"keyword", b"-v" => b"variable", b"-a" => b"alias", b"-e" => b"export", b"-f" => b"file", b"-d" => b"directory", b"-u" => b"user", b"-j" => b"job",
            b"-W" => { i += 1; let w = a.get(i).cloned().unwrap_or_default(); if let Ok(w) = sh.expand_dq_text(&w) { l.extend(w.split(|c| sh.ifs.contains(c)).filter(|x| !x.is_empty()).map(|x| x.to_vec())); } b"" }
            b"-P" | b"-S" | b"-X" | b"-F" | b"-C" | b"-o" => { i += 1; b"" }
            b"-G" => { i += 1; if let Some(p) = a.get(i) { l.extend(crate::pattern::glob(p, crate::pattern::GO { po: sh.po(false), dot: false, star2: false, dots: false })); } b"" }
            b"--" => b"",
            x if x.first() == Some(&b'-') => { let o = o.clone(); return bad(sh, a, &o, "[-abcdefgjksuv] [-A action] [-W wordlist] [word]"); }
            _ => { pre = o.clone(); b"" }
        };
        let syms = |sh: &Shell, f: &dyn Fn(&Slot) -> bool| -> Vec<B> { (0..sh.cmds.len()).filter(|&i| f(&sh.cmds[i])).map(|i| Sym(i as u32).name().to_vec()).collect() };
        match kind {
            b"function" => { let mut v = syms(sh, &|c| c.func.is_some()); v.sort(); l.extend(v); }
            b"builtin" => l.extend(BUILTINS.iter().map(|b| b.0.as_bytes().to_vec())),
            b"keyword" => l.extend("if then else elif fi case esac for select while until do done in function time { } ! [[ ]] coproc".split(' ').map(|x| x.as_bytes().to_vec())),
            b"alias" => { let mut v = syms(sh, &|c| c.alias.is_some()); v.sort(); l.extend(v); }
            b"variable" | b"export" => { let mut v: Vec<B> = (0..sh.vars.len()).filter(|&i| { let v = &sh.vars[i]; (!matches!(v.val, Val::Unset) || v.at & DYN != 0) && (kind == b"variable" || v.at & EXPORT != 0) }).map(|i| Sym(i as u32).name().to_vec()).collect(); v.sort(); l.extend(v); }
            b"command" => {
                l.extend(syms(sh, &|c| c.func.is_some() || c.builtin.is_some() || c.alias.is_some()));
                l.extend("if then else elif fi case esac for select while until do done in function time { } ! [[ ]] coproc".split(' ').map(|x| x.as_bytes().to_vec()));
                let p = sh.get_str(s::PATH);
                for d in p.split(|&c| c == b':') { l.extend(crate::pattern::glob(&[d, b"/*"].concat(), crate::pattern::GO { po: Default::default(), dot: true, star2: false, dots: false }).into_iter().filter(|f| unsafe { sys::access(sys::cstr(f).as_ptr(), 1) } == 0).map(|f| f[d.len() + 1..].to_vec())); }
            }
            b"file" => { l.extend(files(sh, a, false)) }
            b"directory" => { l.extend(files(sh, a, true)) }
            b"user" => unsafe { loop { let p = sys::getpwent(); if p.is_null() { break; } l.push(sys::from_c((*p).name)); } },
            _ => {}
        }
        i += 1;
    }
    l.retain(|x| x.starts_with(&pre));
    for x in &l { sh.w(x); sh.w(b"\n"); }
    l.is_empty() as i32
}

// ---- directories ----
/// Resolves `.` and `..` textually; None if a component before a `..` isn't a directory.
fn normalize(p: &[u8]) -> Option<B> {
    let mut v: Vec<&[u8]> = Vec::new();
    for c in p.split(|&c| c == b'/') { match c { b"" | b"." => {} b".." => { if !v.is_empty() && !sys::is_dir(&[b"/", &v.join(&b'/')[..]].concat()) { return None; } v.pop(); } c => v.push(c) } }
    let mut o = B::new();
    for c in v { o.push(b'/'); o.extend_from_slice(c); }
    if o.is_empty() { o.push(b'/'); }
    Some(o)
}
fn chdir(sh: &mut Shell, d: &[u8], phys: bool) -> Result<(), i32> {
    let pwd = sh.get_var(s::PWD).map(|s| s.to_vec()).filter(|p| !p.is_empty()).or_else(sys::cwd).unwrap_or(b"/".to_vec());
    let full = if d.first() == Some(&b'/') { d.to_vec() } else { [&pwd[..], b"/", d].concat() };
    sh.flush();
    let target = if phys { full.clone() } else { normalize(&full).unwrap_or(full.clone()) };
    if unsafe { sys::chdir(sys::cstr(&target).as_ptr()) } != 0 {
        let e = sys::errno();
        if phys || unsafe { sys::chdir(sys::cstr(d).as_ptr()) } != 0 { return Err(e); }
        let now = sys::cwd().unwrap_or(target);
        let _ = sh.set_var(s::OLDPWD, pwd);
        let _ = sh.set_var(s::PWD, now);
        return Ok(());
    }
    let now = if phys { sys::cwd().unwrap_or(target) } else { target };
    let _ = sh.set_var(s::OLDPWD, pwd);
    let _ = sh.set_var(s::PWD, now);
    Ok(())
}
fn cd(sh: &mut Shell, a: &[B]) -> i32 {
    let mut phys = sh.o.physical;
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        match &a[i][..] { b"--" => { i += 1; break; } b"-P" => phys = true, b"-L" => phys = false, b"-e" | b"-@" | b"-Pe" => {} _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-L|[-P [-e]]] [-@] [dir]"); } }
        i += 1;
    }
    if a.len() > i + 1 { sh.err("cd: too many arguments"); return 2; }
    let mut show = false;
    let d = match a.get(i) {
        None => match sh.get_var(s::HOME) { Some(h) => h.to_vec(), None => { sh.err("cd: HOME not set"); return 1; } },
        Some(x) if x == b"-" => { show = true; match sh.get_var(s::OLDPWD) { Some(h) => h.to_vec(), None => { sh.err("cd: OLDPWD not set"); return 1; } } }
        Some(x) => x.clone(),
    };
    if d.is_empty() { return 0; }
    if !d.starts_with(b"/") && !d.starts_with(b"./") && !d.starts_with(b"../") && d != b"." && d != b".." {
        if let Some(c) = sh.get_var(s::CDPATH).map(|s| s.to_vec()) {
            for p in c.split(|&c| c == b':') {
                let t = if p.is_empty() { d.clone() } else { [p, b"/", &d].concat() };
                if sys::is_dir(&t) && chdir(sh, &t, phys).is_ok() { if !p.is_empty() { let w = [&sh.get_str(s::PWD)[..], b"\n"].concat(); sh.w(&w); } return 0; }
            }
        }
    }
    match chdir(sh, &d, phys) {
        Ok(()) => { if show { let w = [&sh.get_str(s::PWD)[..], b"\n"].concat(); sh.w(&w); } 0 }
        Err(e) => {
            if sh.so[so::cdable_vars] && is_name(&d) { if let Some(v) = sh.get_var(intern(&d)).map(|s| s.to_vec()) { if chdir(sh, &v, phys).is_ok() { let w = [&v[..], b"\n"].concat(); sh.w(&w); return 0; } } }
            sh.errf(&[b"cd: ", &d, b": ", &sys::strerr(e)]);
            1
        }
    }
}
fn pwd(sh: &mut Shell, a: &[B]) -> i32 {
    let phys = a.iter().skip(1).fold(sh.o.physical, |p, x| if x == b"-P" { true } else if x == b"-L" { false } else { p });
    if let Some(o) = a.iter().skip(1).find(|x| x.len() > 1 && x[0] == b'-' && !matches!(&x[..], b"-P" | b"-L" | b"--")) { let o = o.clone(); return bad(sh, a, &o, "[-LP]"); }
    let same = |p: &[u8]| match (sys::do_stat(p, true), sys::do_stat(b".", true)) { (Some(a), Some(b)) => a.ino == b.ino && a.dev == b.dev, _ => false };
    let p = sh.get_str(s::PWD);
    let p = if !phys && (p.is_empty() || !same(&p)) || phys { match sys::cwd() { Some(c) => c, None => if p.is_empty() { sh.err("pwd: error retrieving current directory"); return 1; } else { p } } } else { p };
    sh.w(&[&p[..], b"\n"].concat());
    0
}
fn show_dirs(sh: &mut Shell, a: &[B]) -> i32 {
    let mut l = vec![sh.get_str(s::PWD)];
    l.extend(sh.dirs.iter().cloned());
    let (mut long, mut sep, mut num) = (false, b' ', false);
    for x in &a[1..] {
        match &x[..] { b"-c" => { sh.dirs.clear(); return 0; } b"-l" => long = true, b"-p" => sep = b'\n', b"-v" => { sep = b'\n'; num = true; }
            _ => match atoi(&x[1..]) { Some(n) => { let i = if x[0] == b'-' { l.len() as i64 - 1 - n } else { n }; match l.get(i as usize).cloned() { Some(d) => l = vec![d], None => { sh.errf(&[b"dirs: ", x, b": directory stack index out of range"]); return 1; } } } None => { let o = x.clone(); return bad(sh, a, &o, "[-clpv] [+N] [-N]"); } } }
    }
    let h = sh.get_str(s::HOME);
    for (i, d) in l.iter().enumerate() {
        if i > 0 { sh.w(&[sep]); }
        if num { sh.w(format!("{:2}  ", i).as_bytes()); }
        if !long && h.len() > 1 && d.starts_with(&h) && matches!(d.get(h.len()), None | Some(b'/')) { sh.w(b"~"); sh.w(&d[h.len()..]); } else { sh.w(d); }
    }
    sh.w(b"\n");
    0
}
fn dirs(sh: &mut Shell, a: &[B]) -> i32 { show_dirs(sh, a) }
fn stack_index(sh: &mut Shell, a: &[B], x: &[u8]) -> Result<Option<usize>, i32> {
    if !matches!(x.first(), Some(b'+' | b'-')) || x.len() < 2 { return Ok(None); }
    let Some(n) = atoi(&x[1..]) else { return Ok(None) };
    let t = sh.dirs.len() as i64;
    let i = if x[0] == b'+' { n } else { t - n };
    if i < 0 || i > t { sh.errf(&[&a[0], b": ", x, b": directory stack index out of range"]); return Err(1); }
    Ok(Some(i as usize))
}
fn pushd(sh: &mut Shell, a: &[B]) -> i32 {
    let nocd = a.get(1).map_or(false, |x| x == b"-n");
    let x = a[1 + nocd as usize..].iter().find(|x| *x != b"--").cloned();
    let cur = sh.get_str(s::PWD);
    match x {
        None => {
            if sh.dirs.is_empty() { sh.err("pushd: no other directory"); return 1; }
            let d = sh.dirs[0].clone();
            if let Err(e) = chdir(sh, &d, false) { sh.errf(&[b"pushd: ", &d, b": ", &sys::strerr(e)]); return 1; }
            sh.dirs[0] = cur;
        }
        Some(x) => match stack_index(sh, a, &x) {
            Err(e) => return e,
            Ok(Some(_)) if nocd => return 0,
            Ok(Some(i)) => {
                let mut l = vec![cur];
                l.append(&mut sh.dirs);
                l.rotate_left(i);
                let d = l.remove(0);
                sh.dirs = l;
                if let Err(e) = chdir(sh, &d, false) { sh.errf(&[b"pushd: ", &d, b": ", &sys::strerr(e)]); return 1; }
            }
            Ok(None) => {
                if nocd { sh.dirs.insert(0, x); } else {
                    if let Err(e) = chdir(sh, &x, false) { sh.errf(&[b"pushd: ", &x, b": ", &sys::strerr(e)]); return 1; }
                    sh.dirs.insert(0, cur);
                }
            }
        },
    }
    show_dirs(sh, &[b"dirs".to_vec()])
}
fn popd(sh: &mut Shell, a: &[B]) -> i32 {
    if sh.dirs.is_empty() { sh.err("popd: directory stack empty"); return 1; }
    let mut i = 0;
    let nocd = a.get(1).map_or(false, |x| x == b"-n");
    if let Some(x) = a.get(1 + nocd as usize) { match stack_index(sh, a, x) { Ok(Some(n)) => i = n, Ok(None) => {} Err(e) => return e } }
    if i > 0 || nocd { sh.dirs.remove(i.max(1) - 1); } else {
        let d = sh.dirs[0].clone();
        if let Err(e) = chdir(sh, &d, false) { sh.errf(&[b"popd: ", &d, b": ", &sys::strerr(e)]); return 1; }
        sh.dirs.remove(0);
    }
    show_dirs(sh, &[b"dirs".to_vec()])
}

// ---- options ----
fn set(sh: &mut Shell, a: &[B]) -> i32 {
    if a.len() == 1 {
        let mut l: Vec<(&[u8], B)> = Vec::new();
        for i in 0..sh.vars.len() {
            let v = Sym(i as u32);
            if v.is_dynamic() { if matches!(v, s::RANDOM | s::SRANDOM | s::SECONDS | s::LINENO | s::EPOCHSECONDS | s::EPOCHREALTIME | s::BASHPID | s::BASH_SUBSHELL | s::BASH_COMMAND | s::BASH_MONOSECONDS | s::BASH_ARGV0 | s::FUNCNAME) { continue; } sh.refresh(v); }
            let u = sh.utf8;
            let x = &sh.vars[i];
            let t = match &x.val { Val::Unset => continue, Val::Str(x) => quote_if(x, u), _ => array_text(x, u) };
            let t = if t == b"''" { B::new() } else { t };
            l.push((v.name(), t));
        }
        l.sort();
        for (n, t) in l { sh.w(&[n, b"=", &t, b"\n"].concat()); }
        if !sh.o.posix { let mut f: Vec<Rc<Func>> = sh.cmds.iter().filter_map(|c| c.func.clone()).collect(); f.sort_by(|a, b| a.def.name.cmp(&b.def.name)); for f in f { let t = crate::print::function(&f.def); sh.w(&t); sh.w(b"\n"); } }
        return 0;
    }
    let mut i = 1;
    while i < a.len() {
        let x = &a[i];
        if x == b"--" { sh.params_set = true; sh.params = a[i + 1..].to_vec(); return 0; }
        if x == b"-" { sh.o.xtrace = false; sh.o.verbose = false; if i + 1 < a.len() { sh.params = a[i + 1..].to_vec(); } return 0; }
        if x.len() < 2 || !matches!(x[0], b'-' | b'+') { sh.params_set = true; sh.params = a[i..].to_vec(); return 0; }
        let on = x[0] == b'-';
        for &c in &x[1..] {
            if c == b'o' {
                match a.get(i + 1) {
                    None => { for (n, _, v) in sh.o.clone().table() { let l = if on { format!("{:<15}\t{}\n", n, if *v { "on" } else { "off" }) } else { format!("set {}o {}\n", if *v { '-' } else { '+' }, n) }; sh.w(l.as_bytes()); } return 0; }
                    Some(n) => { i += 1; if !sh.set_opt(n, on) { sh.errf(&[b"set: ", n, b": invalid option name"]); return 2; } }
                }
                continue;
            }
            if !sh.o.set_short(c, on) { let o = vec![x[0], c]; return bad(sh, a, &o, "[-abefhkmnptuvxBCEHPT] [-o option-name] [--] [-] [arg ...]"); }
        }
        i += 1;
    }
    0
}
impl Shell {
    pub fn set_opt(&mut self, n: &[u8], on: bool) -> bool {
        if n == b"posix" { self.posix_mode(on); }
        match self.o.table().into_iter().find(|t| t.0.as_bytes() == n) { Some(t) => { *t.2 = on; true } None => false }
    }
    /// Options that `set -o posix` switches along with it.
    pub fn posix_mode(&mut self, on: bool) { for k in [so::expand_aliases, so::shift_verbose] { self.so[k] = on; } }
}
fn shopt(sh: &mut Shell, a: &[B]) -> i32 {
    let (mut mode, mut q, mut p, mut o) = (0, false, false, false);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        if a[i] == b"--" { i += 1; break; }
        for &c in &a[i][1..] { match c { b's' | b'u' => mode = c, b'q' => q = true, b'p' => p = true, b'o' => o = true, _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-pqsu] [-o] [optname ...]"); } } }
        i += 1;
    }
    let list: Vec<(&'static str, bool)> = if o { sh.o.clone().table().iter().map(|t| (t.0, *t.2)).collect() } else { SHOPTS.iter().enumerate().map(|(i, s)| (s.0, sh.so[i])).collect() };
    let show = |sh: &mut Shell, n: &str, v: bool| { let l = if p { if o { format!("set {}o {}\n", if v { '-' } else { '+' }, n) } else { format!("shopt -{} {}\n", if v { 's' } else { 'u' }, n) } } else if o { format!("{:<15}\t{}\n", n, if v { "on" } else { "off" }) } else { format!("{:<20}\t{}\n", n, if v { "on" } else { "off" }) }; sh.w(l.as_bytes()); };
    if i >= a.len() {
        for (n, v) in list { if (mode == 0 || (mode == b's') == v) && !q { show(sh, n, v); } }
        return 0;
    }
    let mut st = 0;
    for n in &a[i..] {
        let Some(k) = list.iter().position(|x| x.0.as_bytes() == &n[..]) else { sh.errf(&[b"shopt: ", n, b": invalid shell option name"]); st = 1; continue; };
        if mode == 0 { if !list[k].1 { st = 1; } if !q { if o && !p { sh.w(format!("{:<20}\t{}\n", list[k].0, if list[k].1 { "on" } else { "off" }).as_bytes()); } else { show(sh, list[k].0, list[k].1); } } }
        else if o { sh.set_opt(n, mode == b's'); } else { sh.so[k] = mode == b's'; if k == so::extdebug { sh.o.functrace = mode == b's'; sh.o.errtrace = mode == b's'; } }
    }
    st
}

// ---- variables ----
fn array_text(v: &Var, u: bool) -> B {
    let mut o = b"(".to_vec();
    match &v.val {
        Val::Arr(a) => for (i, (k, x)) in a.0.iter().enumerate() { if i > 0 { o.push(b' '); } o.push(b'['); o.extend(itoa(*k)); o.extend(b"]="); o.extend(quote_dq(x, u)); },
        Val::Map(m) => for (k, x) in m.iter() { o.push(b'['); o.extend(quote_key(k, u)); o.extend(b"]="); o.extend(quote_dq(x, u)); o.push(b' '); },
        _ => {}
    }
    o.push(b')');
    o
}
pub fn decl_line(v: Sym, x: &Var, u: bool) -> B {
    let f = attr_flags(Some(x));
    let mut o = [&b"declare -"[..], if f.is_empty() { b"-" } else { &f[..] }, b" ", v.name()].concat();
    match &x.val { Val::Unset => {} Val::Arr(Arr(a)) if a.is_empty() && x.at & BARE != 0 => {} Val::Map(m) if m.len() == 0 && x.at & BARE != 0 => {} Val::Str(s) => { o.push(b'='); o.extend(quote_dq(s, u)); } _ => { o.push(b'='); o.extend(array_text(x, u)); } }
    o
}
/// declare, typeset, local, export and readonly. `items` holds arguments parsed as assignments, by argument index.
pub fn declare(sh: &mut Shell, a: &[B], items: Vec<(usize, &Assign, AV)>) -> i32 {
    let cmd = &a[0][..];
    let (mut on, mut off) = (0u16, 0u16);
    let (mut arr, mut map, mut func, mut names, mut global, mut print, mut del, mut inherit) = (false, false, false, false, false, false, false, false);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && matches!(a[i][0], b'-' | b'+') && !items.iter().any(|x| x.0 == i) {
        if a[i] == b"--" { i += 1; break; }
        let plus = a[i][0] == b'+';
        for &c in &a[i][1..] {
            let f = match (cmd, c) {
                (b"export", b'n') => { del = true; continue; }
                (_, b'p') => { print = true; continue; }
                (_, b'f') => { func = true; continue; }
                (_, b'a') => { if !plus { arr = true; } else { off |= 0x8000; } continue; }
                (_, b'A') => { if !plus { map = true; } else { off |= 0x8000; } continue; }
                (b"export" | b"readonly", _) => 0,
                (_, b'F') => { func = true; names = true; continue; }
                (_, b'g') => { global = true; continue; }
                (_, b'I') => { inherit = !plus; continue; }
                (_, b'i') => INT, (_, b'l') => LOWER, (_, b'u') => UPPER, (_, b'c') => CAPS, (_, b'n') => NAMEREF, (_, b'r') => RO, (_, b'x') => EXPORT, (_, b't') => TRACE,
                _ => 0,
            };
            if f == 0 { let o = vec![a[i][0], c]; return bad(sh, a, &o, "[-aAfFgiIlnrtux] [name[=value] ...]"); }
            if plus { off |= f } else { on |= f }
        }
        i += 1;
    }
    match cmd { b"export" => if del { off |= EXPORT } else { on |= EXPORT }, b"readonly" => on |= RO, _ => {} }
    let local = cmd == b"local" || !global && matches!(cmd, b"declare" | b"typeset") && sh.in_func();
    if cmd == b"local" && !sh.in_func() { sh.err("local: can only be used in a function"); return 1; }
    let u = sh.utf8;
    let mut st = 0;
    if func {
        let mut l: Vec<B> = if i < a.len() { a[i..].to_vec() } else { let mut v: Vec<B> = sh.cmds.iter().filter_map(|c| c.func.as_ref()).filter(|f| (cmd != b"export" && on & EXPORT == 0 || f.export) && ((cmd != b"readonly" && on & RO == 0) || f.ro) && (on & TRACE == 0 || f.trace)).map(|f| f.def.name.to_vec()).collect(); v.sort(); v };
        if i >= a.len() { print = true; }
        for n in l.drain(..) {
            let y = intern(&n);
            let Some(f) = sh.func(y).cloned() else { if cmd != b"declare" && cmd != b"typeset" { sh.errf(&[&a[0], b": ", &n, b": not a function"]); } st = 1; continue; };
            if !print && (on | off) != 0 || cmd == b"export" && !print {
                sh.slot(y).func = Some(Rc::new(Func { def: f.def.clone(), src: f.src.clone(), export: (f.export || on & EXPORT != 0) && off & EXPORT == 0, trace: f.trace || on & TRACE != 0, ro: f.ro || on & RO != 0 }));
                sh.env_dirty = true;
            } else if names { let l = if i < a.len() { n.clone() } else { [&b"declare -f"[..], if f.ro { b"r" } else { b"" }, if f.trace { b"t" } else { b"" }, if f.export { b"x" } else { b"" }, b" ", &n].concat() }; sh.w(&l); sh.w(b"\n"); }
            else { let t = crate::print::function(&f.def); sh.w(&t); sh.w(b"\n"); if (f.export || f.ro || f.trace) && i >= a.len() { sh.w(&[&b"declare -f"[..], if f.ro { b"r" } else { b"" }, if f.trace { b"t" } else { b"" }, if f.export { b"x" } else { b"" }, b" ", &n, b"\n"].concat()); } }
        }
        return st;
    }
    if i >= a.len() {
        // Listing.
        if cmd == b"local" && sh.frames.iter().rev().find(|f| f.is_func).map_or(false, |f| f.opts.is_some()) { sh.w(b"local -\n"); }
        let mut l: Vec<(&[u8], B)> = Vec::new();
        let locals: Vec<Sym> = if cmd == b"local" { sh.frames.iter().rev().find(|f| f.is_func).map_or(vec![], |f| f.saved.iter().map(|e| e.0).collect()) } else { vec![] };
        for i in 0..sh.vars.len() {
            let v = Sym(i as u32);
            if v.is_dynamic() { sh.refresh(v); }
            let x = &sh.vars[i];
            if matches!(x.val, Val::Unset) && x.at & !(DYN) == 0 { continue; }
            if x.at & on != on || arr && !matches!(x.val, Val::Arr(_)) || map && !matches!(x.val, Val::Map(_)) { continue; }
            if cmd == b"local" && !locals.contains(&v) { continue; }
            let t = if (cmd == b"declare" || cmd == b"typeset") && !print && on == 0 && !arr && !map { let t = match &x.val { Val::Str(s) => quote_if(s, u), Val::Unset => continue, _ => array_text(x, u) }; [v.name(), b"=", &t].concat() } else { decl_line(v, x, u) };
            l.push((v.name(), if sh.o.posix && matches!(cmd, b"readonly" | b"export") { posix_line(cmd, &t) } else { t }));
        }
        if arr && on == 0 {
            // Listed as bash stores them, not as they expand.
            l.retain(|e| e.0 != b"DIRSTACK" && e.0 != b"FUNCNAME");
            for (n, t) in [(&b"BASH_ARGC"[..], &b"declare -a BASH_ARGC=()"[..]), (b"BASH_ARGV", b"declare -a BASH_ARGV=()"), (b"DIRSTACK", b"declare -a DIRSTACK=()"), (b"FUNCNAME", b"declare -a FUNCNAME")] { l.push((n, t.to_vec())); }
        }
        l.sort();
        for (_, t) in l { sh.w(&t); sh.w(b"\n"); }
        return 0;
    }
    if print && cmd != b"export" && cmd != b"readonly" || print && off | on == 0 {
        for n in &a[i..] {
            let v = intern(n);
            if v.is_dynamic() { sh.refresh(v); }
            let has = sh.vars.get(v.0 as usize).map_or(false, |x| !matches!(x.val, Val::Unset) || x.at != 0);
            if has { let t = decl_line(v, &sh.vars[v.0 as usize], u); sh.w(&t); sh.w(b"\n"); } else { sh.errf(&[&a[0], b": ", n, b": not found"]); st = 1; }
        }
        return st;
    }
    let mut items = items.into_iter().peekable();
    for k in i..a.len() {
        let (name, mut sub, append, mut val);
        if items.peek().map_or(false, |x| x.0 == k) {
            let (_, x, av) = items.next().unwrap();
            name = x.name; sub = x.sub.clone(); append = x.append; val = Some(av);
            // A quoted "(...)" given to an array variable is a list too.
            if let Some(AV::S(t)) = &val { if sub.is_none() || arr { if (arr || map || matches!(cmd, b"declare" | b"typeset") && !local && matches!(sh.vars_val(name), Val::Arr(_) | Val::Map(_))) && t.starts_with(b"(") && t.ends_with(b")") {
                let Some(l) = list_text(sh, t.clone()) else { return 1 };
                val = Some(AV::A(l));
                sub = None;
            } } }
        } else {
            // An argument built at run time: split it as name[sub]=value.
            let t = &a[k];
            if t == b"-" && cmd == b"local" { let o = sh.o.clone(); if let Some(f) = sh.frames.iter_mut().rev().find(|f| f.is_func) { f.opts.get_or_insert(Box::new(o)); } continue; }
            let e = (0..t.len()).find(|&j| t[j] == b'=').unwrap_or(t.len());
            let ap = e < t.len() && e > 0 && t[e - 1] == b'+';
            let mut n = &t[..e - ap as usize];
            let mut sb = None;
            if let (Some(o), true) = (sys::find_byte(n, b'['), n.ends_with(b"]")) { if e < t.len() || true { sb = Some(Subscript::new(&n[o + 1..n.len() - 1])); n = &n[..o]; } }
            if !is_name(n) { sh.errf(&[&a[0], b": `", t, b"': not a valid identifier"]); st = 1; continue; }
            name = intern(n);
            append = ap;
            let v = if e < t.len() { Some(t[e + 1..].to_vec()) } else { None };
            let is_arr = arr || map || matches!(cmd, b"declare" | b"typeset") && !local && matches!(sh.vars_val(name), Val::Arr(_) | Val::Map(_));
            val = match v {
                Some(v) if (sb.is_none() || arr) && is_arr && v.starts_with(b"(") && v.ends_with(b")") => { sb = None; let Some(l) = list_text(sh, v) else { return 1 }; Some(AV::A(l)) }
                Some(v) => Some(AV::S(v)),
                None => None
            };
            sub = sb;
        }
        let v = name;
        if local {
            // `local -` and plain names shadow in the innermost function scope.
            let fi = sh.frames.iter().rposition(|f| f.is_func).unwrap();
            let had = inherit && !sh.frames[fi].saved.iter().any(|e| e.0 == v);
            let outer = if had { Some(sh.var(v).clone()) } else { None };
            if fi + 1 == sh.frames.len() {
                if sh.at(v) & RO != 0 && !sh.frames[fi].saved.iter().any(|e| e.0 == v) && sh.frames.iter().all(|f| !f.saved.iter().any(|e| e.0 == v)) { sh.readonly(v); st = 1; continue; }
                sh.make_local(v);
            } else {
                let rest = sh.frames.split_off(fi + 1);
                sh.make_local(v);
                sh.frames.extend(rest);
            }
            if let Some(o) = outer { *sh.var(v) = o; }
        }
        // A reference must name a variable, and can't itself be an array.
        if on & NAMEREF != 0 {
            let t = match &val { Some(AV::S(t)) => Some(t.clone()), Some(AV::A(_)) => Some(B::new()), None => sh.scalar(v).map(|t| t.to_vec()).filter(|_| matches!(sh.vars_val(v), Val::Str(_))) };
            let bad_name = t.as_ref().map_or(false, |t| { let b = sys::find_byte(t, b'[').filter(|_| t.ends_with(b"]")).unwrap_or(t.len()); !is_name(&t[..b]) && !(append && val.is_some()) && !(t.is_empty() && val.is_none()) });
            if matches!(sh.vars_val(v), Val::Arr(_) | Val::Map(_)) || sub.is_some() { sh.errf(&[&a[0], b": ", v.name(), b": reference variable cannot be an array"]); st = 1; continue; }
            if bad_name { sh.errf(&[&a[0], b": `", &t.unwrap(), b"': invalid variable name for name reference"]); st = 1; continue; }
        }
        // `typeset -n x=x` in a function means the caller's x: drop the local again.
        if local && on & NAMEREF != 0 && matches!(&val, Some(AV::S(t)) if t == v.name()) {
            if let Some(f) = sh.frames.iter_mut().rev().find(|f| f.is_func) { if let Some(p) = f.saved.iter().position(|e| e.0 == v) { let (_, old) = f.saved.remove(p); sh.vars[v.0 as usize] = old; continue; } }
        }
        // `typeset +n x=v` assigns through the reference before dropping it.
        if off & NAMEREF != 0 && sh.at(v) & NAMEREF != 0 { if let Some(AV::S(t)) = &val { let t = t.clone(); if sh.assign_var(v, t, append).is_err() { st = 1; } sh.vars[v.0 as usize].at &= !NAMEREF; continue; } }
        let gsave = if global { global_swap(sh, v) } else { None };
        let v = if on & NAMEREF == 0 && off & NAMEREF == 0 && !local { sh.deref(v) } else { v };
        sh.ensure(v);
        if off & RO != 0 && sh.at(v) & RO != 0 { sh.readonly(v); st = 1; continue; }
        {
            let x = &mut sh.vars[v.0 as usize];
            if matches!(x.val, Val::Unset) && val.is_none() { x.at |= BARE; }
            if map && matches!(x.val, Val::Arr(_)) { sh.errf(&[&a[0], b": ", v.name(), b": cannot convert indexed to associative array"]); st = 1; continue; }
            if (arr || matches!(val, Some(AV::A(_)))) && !map && matches!(x.val, Val::Map(_)) && arr { sh.errf(&[&a[0], b": ", v.name(), b": cannot convert associative to indexed array"]); st = 1; continue; }
            if map && !matches!(x.val, Val::Map(_)) { let old = core::mem::take(&mut x.val); let mut m = Map::new(); if let Val::Str(s) = old { *m.slot(b"0") = s; } x.val = Val::Map(Box::new(m)); }
            else if (arr || sub.is_some()) && !matches!(x.val, Val::Arr(_) | Val::Map(_)) { sh.arr(v); }
            let x = &mut sh.vars[v.0 as usize];
            if on & (LOWER | UPPER | CAPS) != 0 { x.at &= !(LOWER | UPPER | CAPS); }
            if (on | off | x.at) & EXPORT != 0 { sh.env_dirty = true; }
            if off & 0x8000 != 0 && matches!(x.val, Val::Arr(_) | Val::Map(_)) { sh.errf(&[&a[0], b": ", v.name(), b": cannot destroy array variables in this way"]); st = 1; continue; }
            x.at = (x.at | on & !(RO | NAMEREF) | DECL) & !off;
        }
        if let Some(av) = val {
            if on & NAMEREF != 0 { if let AV::S(s) = av { sh.vars[v.0 as usize].val = Val::Str(s); } }
            else if sh.assign_av(v, &sub, append, av).is_err() { st = 1; if sh.uw != Uw::None { return 1; } }
        }
        if on & RO != 0 && st == 0 || on & RO != 0 && sh.at(v) & RO == 0 { sh.vars[v.0 as usize].at |= RO; }
        if on & NAMEREF != 0 { sh.vars[v.0 as usize].at |= NAMEREF; }
        if let Some(old) = gsave { global_restore(sh, v, old); }
    }
    st
}
/// `declare -rx a=1` as `readonly -x a=1` or `export -r a=1`.
fn posix_line(cmd: &[u8], t: &[u8]) -> B {
    let e = 9 + sys::find_byte(&t[9..], b' ').unwrap_or(0);
    let own = if cmd == b"export" { b'x' } else { b'r' };
    let f: B = t[9..e].iter().copied().filter(|&c| c != own).collect();
    if f.is_empty() { [cmd, &t[e..]].concat() } else { [cmd, b" -", &f, &t[e..]].concat() }
}
/// Expands the text of a `(...)` list; None after reporting an error.
fn list_text(sh: &mut Shell, t: B) -> Option<Vec<(Option<Subscript>, bool, B)>> {
    let es = match P::parse_array_text(t, sh.so[so::extglob]) { Ok(es) => es, Err(e) => { sh.err(&e.msg); return None; } };
    let mut o = Vec::new();
    for x in es {
        if x.key.is_some() { let w = sh.expand_str(&x.val).ok()?; o.push((x.key, x.append, w)); }
        else { o.extend(sh.expand_words(core::slice::from_ref(&x.val)).ok()?.into_iter().map(|w| (None, false, w))); }
    }
    Some(o)
}
/// Brings the global value of a shadowed variable into place, returning the local one.
fn global_swap(sh: &mut Shell, v: Sym) -> Option<Var> {
    for f in 0..sh.frames.len() {
        if let Some(p) = sh.frames[f].saved.iter().position(|e| e.0 == v) { let g = core::mem::take(&mut sh.frames[f].saved[p].1); return Some(core::mem::replace(sh.var(v), g)); }
    }
    None
}
fn global_restore(sh: &mut Shell, v: Sym, local: Var) {
    let g = core::mem::replace(sh.var(v), local);
    for f in 0..sh.frames.len() { if let Some(p) = sh.frames[f].saved.iter().position(|e| e.0 == v) { sh.frames[f].saved[p].1 = g; return; } }
}
fn unset(sh: &mut Shell, a: &[B]) -> i32 {
    let (mut f, mut v, mut n) = (false, false, false);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        if a[i] == b"--" { i += 1; break; }
        for &c in &a[i][1..] { match c { b'f' => f = true, b'v' => v = true, b'n' => n = true, _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-f] [-v] [-n] [name ...]"); } } }
        i += 1;
    }
    let mut st = 0;
    for x in &a[i..] {
        if f { let y = intern(x); if sh.func(y).map_or(false, |f| f.ro) { sh.errf(&[b"unset: ", x, b": cannot unset: readonly function"]); st = 1; } else { if sh.func(y).map_or(false, |f| f.export) { sh.env_dirty = true; } sh.slot(y).func = None; } continue; }
        if let (Some(o), true) = (sys::find_byte(x, b'['), x.ends_with(b"]")) {
            let y = sh.deref(intern(&x[..o]));
            let k = &x[o + 1..x.len() - 1];
            if sh.at(y) & RO != 0 { sh.readonly(y); st = 1; continue; }
            if let Val::Map(m) = &mut sh.var(y).val {
                let raw = k.to_vec();
                if m.get(k).is_some() { m.remove(&raw); }
                else if let Ok(k) = sh.key_word(&Subscript::new(&raw)) { if let Val::Map(m) = &mut sh.var(y).val { m.remove(&k); } }
            } else if k == b"@" || k == b"*" { if let Val::Arr(m) = &mut sh.var(y).val { m.0.clear(); } else { sh.unset_var(y); } }
            else { match sh.arith_text(k) { Ok(n) => { if let Val::Arr(m) = &mut sh.var(y).val { let n = if n < 0 { n + m.next() } else { n }; if n < 0 { sh.errf(&[b"unset: ", x, b": bad array subscript"]); st = 1; } else { m.remove(n); } } else if n == 0 { sh.unset_var(y); } } Err(m) => { sh.err(&m); st = 1; } } }
            continue;
        }
        let y = intern(x);
        if !is_name(x) && !v { sh.slot(y).func = None; continue; }
        if !is_name(x) { sh.errf(&[b"unset: `", x, b"': not a valid identifier"]); st = 1; continue; }
        let y2 = if n { y } else { sh.deref(y) };
        let exists = sh.vars.get(y2.0 as usize).map_or(false, |x| !matches!(x.val, Val::Unset) || x.at != 0);
        if exists || v { if let (false, Some(k)) = (n, sh.ref_sub(y)) { let _ = unset(sh, &[b"unset".to_vec(), [y2.name(), b"[", &k, b"]"].concat()]); } else if !sh.unset_var(y2) { st = 1; } }
        else if sh.func(y).is_some() { sh.slot(y).func = None; }
    }
    st
}
fn getopts(sh: &mut Shell, a: &[B]) -> i32 {
    if a.len() < 3 { return bad(sh, a, b"", "optstring name [arg ...]"); }
    let spec = a[1].clone();
    let name = intern(&a[2]);
    let args: Vec<B> = if a.len() > 3 { a[3..].to_vec() } else { sh.params.clone() };
    let mut ind = sh.get_var(s::OPTIND).and_then(atoi).unwrap_or(1).max(1) as usize;
    let mut pos = sh.getopt_pos;
    let silent = spec.first() == Some(&b':');
    let quiet = silent || sh.get_var(s::OPTERR).map_or(false, |v| v == b"0");
    let end = |sh: &mut Shell, ind: usize| { let _ = sh.set_var(s::OPTIND, itoa(ind as i64)); let _ = sh.set_var(name, b"?".to_vec()); sh.unset_var(s::OPTARG); sh.getopt_pos = 0; 1 };
    let Some(cur) = args.get(ind - 1) else { return end(sh, args.len() + 1) };
    if pos == 0 {
        if cur.len() < 2 || cur[0] != b'-' { return end(sh, ind); }
        if cur == b"--" { return end(sh, ind + 1); }
        pos = 1;
    }
    if pos >= cur.len() { pos = 1; }
    let c = cur[pos];
    pos += 1;
    let k = spec.iter().position(|&x| x == c).filter(|_| c != b':');
    let mut val = vec![c];
    let mut arg: Option<B> = None;
    let at_end = pos >= cur.len();
    match k {
        None => {
            if at_end { ind += 1; pos = 0; }
            val = b"?".to_vec();
            if silent { arg = Some(vec![c]); }
            if !quiet { let m = [&sh.arg0[..], b": illegal option -- ", &[c], b"\n"].concat(); sh.flush(); let _ = sys::write_all(2, &m); }
        }
        Some(k) if spec.get(k + 1) == Some(&b':') => {
            if !at_end { arg = Some(cur[pos..].to_vec()); ind += 1; }
            else if let Some(x) = args.get(ind) { arg = Some(x.clone()); ind += 2; }
            else { ind += 1; if silent { val = b":".to_vec(); arg = Some(vec![c]); } else { val = b"?".to_vec(); if !quiet { let m = [&sh.arg0[..], b": option requires an argument -- ", &[c], b"\n"].concat(); sh.flush(); let _ = sys::write_all(2, &m); } } }
            pos = 0;
        }
        _ => if at_end { ind += 1; pos = 0; },
    }
    let _ = sh.set_var(s::OPTIND, itoa(ind as i64));
    sh.getopt_pos = pos;
    if sh.set_var(name, val).is_err() { return 1; }
    match arg { Some(x) => { let _ = sh.set_var(s::OPTARG, x); } None => { sh.unset_var(s::OPTARG); } }
    0
}

// ---- input ----
/// Read-ahead for `read`. Unused input is handed back (lseek, or not consumed from the pipe) before anyone else could look.
#[derive(Default)]
pub struct ReadBuf { pub fd: i32, buf: B, pos: usize, tee: bool, size: usize, scratch: Option<(i32, i32)> }
impl ReadBuf { pub fn new() -> ReadBuf { ReadBuf { fd: -1, size: 4096, ..Default::default() } } }
impl Shell {
    pub fn sync_read(&mut self) {
        if self.rd.fd < 0 { return; }
        let r = &mut self.rd;
        unsafe {
            if r.tee { let mut left = r.pos; while left > 0 { let n = sys::read(r.fd, r.buf.as_mut_ptr(), left); if n <= 0 { break; } left -= n as usize; } }
            else if r.pos < r.buf.len() { sys::lseek(r.fd, r.pos as i64 - r.buf.len() as i64, 1); r.size = 4096; }
        }
        r.fd = -1;
        r.buf.clear();
        r.pos = 0;
    }
    /// Makes input available in the buffer. Ok(false) at end of file; Err on error, timeout or interruption by a trap.
    fn fill(&mut self, fd: i32, deadline: Option<sys::Timespec>) -> Result<bool, i32> {
        if self.rd.fd == fd && self.rd.pos < self.rd.buf.len() { return Ok(true); }
        let cont = self.rd.fd == fd;
        self.sync_read();
        self.flush();
        if let Some(d) = deadline {
            loop {
                let n = sys::now(1);
                let ms = ((d.sec - n.sec) * 1000 + (d.nsec - n.nsec) / 1_000_000).max(0);
                let mut p = sys::Pollfd { fd, events: 1, revents: 0 };
                let r = unsafe { sys::poll(&mut p, 1, ms as i32) };
                if r == 0 { return Err(142); }
                if r > 0 { break; }
                if crate::exec::PENDING.load(core::sync::atomic::Ordering::Relaxed) != 0 { self.run_pending(); if self.uw != Uw::None { return Err(1); } }
            }
        }
        let r = &mut self.rd;
        let mut n;
        unsafe {
            let kind = if self.shared { 0 } else if cont && r.tee { 2 } else { match sys::do_fstat(fd) { Some(s) if s.mode & sys::S_IFMT == sys::S_IFREG => 1, Some(s) if s.mode & sys::S_IFMT == sys::S_IFIFO => 2, _ => 0 } };
            r.tee = false;
            loop {
                let want = match kind { 1 => { if cont { r.size = (r.size * 2).min(1 << 16); } r.size } 2 => 1 << 16, _ => 1 };
                r.buf.clear();
                r.buf.reserve(want);
                if kind == 2 {
                    if r.scratch.is_none() { r.scratch = sys::pipe(); }
                    let Some(sc) = r.scratch else { return Err(1) };
                    n = sys::tee(fd, sc.1, want, 0);
                    if n > 0 { let m = sys::read(sc.0, r.buf.as_mut_ptr(), n as usize); n = m; r.tee = true; }
                } else { n = sys::read(fd, r.buf.as_mut_ptr(), want); }
                if n >= 0 { r.buf.set_len(n as usize); break; }
                let e = sys::errno();
                if e != sys::EINTR { let m = sys::strerr(e); self.errf(&[b"read: read error: ", &m]); return Err(1); }
                if crate::exec::PENDING.load(core::sync::atomic::Ordering::Relaxed) != 0 { self.run_pending(); if self.uw != Uw::None { return Err(1); } return self.fill(fd, deadline); }
            }
        }
        self.rd.pos = 0;
        if n == 0 { self.rd.fd = -1; return Ok(false); }
        // Unbuffered single bytes are already consumed; nothing to hand back.
        self.rd.fd = fd;
        Ok(true)
    }
    /// Appends input up to and including `delim`. Returns whether the delimiter was seen.
    fn record(&mut self, fd: i32, delim: u8, out: &mut B, deadline: Option<sys::Timespec>) -> Result<bool, i32> {
        loop {
            if !self.fill(fd, deadline)? { return Ok(false); }
            let r = &mut self.rd;
            let b = &r.buf[r.pos..];
            match sys::find_byte(b, delim) {
                Some(n) => { out.extend_from_slice(&b[..=n]); r.pos += n + 1; return Ok(true); }
                None => { out.extend_from_slice(b); r.pos = r.buf.len(); }
            }
        }
    }
}
pub fn read(sh: &mut Shell, a: &[B]) -> i32 {
    let (mut raw, mut arr, mut delim, mut nch, mut exact, mut fd, mut timeout, mut silent, mut prompt) = (false, None, b'\n', None, false, 0, None, false, None);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        if a[i] == b"--" { i += 1; break; }
        let mut j = 1;
        while j < a[i].len() {
            let c = a[i][j];
            j += 1;
            match c {
                b'r' => raw = true, b's' => silent = true, b'e' | b'E' => {}
                b'a' | b'd' | b'n' | b'N' | b'p' | b't' | b'u' | b'i' => {
                    let v = if j < a[i].len() { a[i][j..].to_vec() } else { i += 1; match a.get(i) { Some(v) => v.clone(), None => { sh.errf(&[b"read: -", &[c], b": option requires an argument"]); return 2; } } };
                    let num = |sh: &mut Shell| match atoi(&v) { Some(n) if n >= 0 => Ok(n), _ => { sh.errf(&[b"read: ", &v, b": invalid number"]); Err(1) } };
                    match c {
                        b'a' => arr = Some(v), b'd' => delim = v.first().copied().unwrap_or(0), b'p' => prompt = Some(v), b'i' => {}
                        b'n' | b'N' => { exact = c == b'N'; match num(sh) { Ok(n) => nch = Some(n as usize), Err(e) => return e } }
                        b'u' => match num(sh) { Ok(n) => fd = n as i32, Err(e) => return e },
                        _ => match core::str::from_utf8(&v).ok().and_then(|s| s.parse::<f64>().ok()).filter(|x| *x >= 0.0) { Some(t) => timeout = Some(t), None => { sh.errf(&[b"read: ", &v, b": invalid timeout specification"]); return 1; } },
                    }
                    break;
                }
                _ => { let o = vec![b'-', c]; return bad(sh, a, &o, "[-Eers] [-a array] [-d delim] [-i text] [-n nchars] [-N nchars] [-p prompt] [-t timeout] [-u fd] [name ...]"); }
            }
        }
        i += 1;
    }
    let names = &a[i.min(a.len())..];
    for n in names { let b = sys::find_byte(n, b'[').unwrap_or(n.len()); if !is_name(&n[..b]) { sh.errf(&[b"read: `", n, b"': not a valid identifier"]); return 1; } }
    if fd > 0 && unsafe { sys::fcntl(fd, sys::F_GETFD, 0) } < 0 { sh.err(&format!("read: {}: invalid file descriptor: Bad file descriptor", fd)); return 1; }
    if timeout == Some(0.0) {
        if sh.rd.fd == fd && sh.rd.pos < sh.rd.buf.len() { return 0; }
        let mut p = sys::Pollfd { fd, events: 1, revents: 0 };
        return (unsafe { sys::poll(&mut p, 1, 0) } <= 0) as i32;
    }
    let deadline = timeout.map(|t| { let mut n = sys::now(1); n.sec += t as i64; n.nsec += ((t - t as i64 as f64) * 1e9) as i64; if n.nsec >= 1_000_000_000 { n.sec += 1; n.nsec -= 1_000_000_000; } n });
    let tty = (silent || prompt.is_some()) && unsafe { sys::isatty(fd) } == 1;
    let mut term = [0u32; 16];
    if tty { sh.flush(); if let Some(p) = &prompt { let _ = sys::write_all(2, p); } if silent { unsafe { sys::tcgetattr(fd, &mut term); let mut t = term; t[3] &= !8; sys::tcsetattr(fd, 0, &t); } } }
    let mut line = B::new();
    let mut esc: Vec<usize> = Vec::new(); // positions protected by a backslash
    let mut st = 0;
    if let (true, None) = (raw, nch) {
        match sh.record(fd, delim, &mut line, deadline) { Ok(true) => { line.pop(); } Ok(false) => st = 1, Err(e) => st = e }
    } else {
        let mut count = 0;
        let mut pending = false;
        if nch != Some(0) { loop {
            match sh.fill(fd, deadline) { Ok(true) => {} Ok(false) => { st = 1; break; } Err(e) => { st = e; break; } }
            let c = sh.rd.buf[sh.rd.pos];
            sh.rd.pos += 1;
            if pending { pending = false; if c == b'\n' { continue; } esc.push(line.len()); }
            else if c == b'\\' && !raw { pending = true; continue; }
            else if c == delim && !(exact && nch.is_some()) { break; }
            line.push(c);
            if let Some(n) = nch {
                if !sh.utf8 || c < 0x80 || complete(&line) { count += 1; }
                if count >= n { break; }
            }
        } }
    }
    if tty && silent { unsafe { sys::tcsetattr(fd, 0, &term) }; }
    if sys::find_byte(&line, 0).is_some() { let e = core::mem::take(&mut esc); let mut o = B::with_capacity(line.len()); for (i, &c) in line.iter().enumerate() { if c != 0 { if e.binary_search(&i).is_ok() { esc.push(o.len()); } o.push(c); } } line = o; }
    if sh.uw != Uw::None { return sh.status; }
    // Assign. The separators are fixed up front: one of the names may be IFS.
    let ifs_t = sh.ifs_t;
    let class = |_: &Shell, i: usize| if !esc.is_empty() && esc.binary_search(&i).is_ok() { 0 } else { ifs_t[line[i] as usize] };
    if let Some(n) = arr {
        let y = sh.deref(intern(&n));
        let mut v = Vec::new();
        let mut p = 0;
        while p < line.len() && class(sh, p) == 1 { p += 1; }
        while p < line.len() { let (f, q) = field(&line, p, |i| class(sh, i)); v.push((None, false, f)); p = q; }
        if let Val::Map(_) = sh.vars_val(y) { sh.errf(&[b"read: ", &n, b": cannot convert associative to indexed array"]); return 1; }
        if sh.store_array(y, false, v).is_err() { return 1; }
        return st;
    }
    if names.is_empty() { if sh.set_var(s::REPLY, line).is_err() { return 1; } return st; }
    let mut p = 0;
    if !(exact && nch.is_some()) { while p < line.len() && class(sh, p) == 1 { p += 1; } }
    for (k, n) in names.iter().enumerate() {
        let v = if exact && nch.is_some() { if k == 0 { line.clone() } else { B::new() } }
        else if k + 1 < names.len() { let (f, q) = if p < line.len() { field(&line, p, |i| class(sh, i)) } else { (B::new(), p) }; p = q; f }
        else {
            let (f, q) = if p < line.len() { field(&line, p, |i| class(sh, i)) } else { (B::new(), p) };
            if q >= line.len() { f } else { let mut e = line.len(); while e > p && class(sh, e - 1) == 1 { e -= 1; } line[p..e].to_vec() }
        };
        let r = match sys::find_byte(n, b'[') { Some(o) => { let y = sh.deref(intern(&n[..o])); let k = n[o + 1..n.len() - 1].to_vec(); let k = if let Val::Map(_) = sh.vars_val(y) { sh.key_word(&Subscript::new(&k)).unwrap_or(k) } else { k }; sh.set_sub(y, &k, v, false) } None => sh.set_var(intern(n), v) };
        if r.is_err() { return if names.len() > 1 { 2 } else { 1 }; }
    }
    st
}
fn complete(l: &[u8]) -> bool {
    let mut i = l.len();
    let mut k = 0;
    while i > 0 && k < 4 { i -= 1; k += 1; if l[i] & 0xC0 != 0x80 { break; } }
    let need = match l[i] { 0xC2..=0xDF => 2, 0xE0..=0xEF => 3, 0xF0..=0xF4 => 4, _ => 1 };
    l.len() - i >= need
}
/// One IFS field starting at p, and the index after its delimiter.
fn field(l: &[u8], p: usize, class: impl Fn(usize) -> u8) -> (B, usize) {
    let mut e = p;
    while e < l.len() && class(e) == 0 { e += 1; }
    let mut q = e;
    while q < l.len() && class(q) == 1 { q += 1; }
    if q < l.len() && class(q) == 2 { q += 1; while q < l.len() && class(q) == 1 { q += 1; } }
    (l[p..e].to_vec(), q)
}
fn mapfile(sh: &mut Shell, a: &[B]) -> i32 {
    let (mut trim, mut delim, mut max, mut origin, mut skip, mut fd, mut cb, mut quantum) = (false, b'\n', 0i64, None, 0i64, 0, None, 5000i64);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        if a[i] == b"--" { i += 1; break; }
        let mut j = 1;
        while j < a[i].len() {
            let c = a[i][j];
            j += 1;
            if c == b't' { trim = true; continue; }
            if !b"dnOsuCc".contains(&c) { let o = vec![b'-', c]; return bad(sh, a, &o, "[-d delim] [-n count] [-O origin] [-s count] [-t] [-u fd] [-C callback] [-c quantum] [array]"); }
            let v = if j < a[i].len() { a[i][j..].to_vec() } else { i += 1; a.get(i).cloned().unwrap_or_default() };
            let n = atoi(&v);
            match c { b'd' => delim = v.first().copied().unwrap_or(0), b'C' => cb = Some(v),
                _ => { let Some(n) = n else { sh.errf(&[b"mapfile: ", &v, b": invalid number"]); return 1; }; match c { b'n' => max = n, b'O' => origin = Some(n), b's' => skip = n, b'u' => fd = n as i32, _ => quantum = n.max(1) } } }
            break;
        }
        i += 1;
    }
    let name = a.get(i).cloned().unwrap_or(b"MAPFILE".to_vec());
    if !is_name(&name) { sh.errf(&[b"mapfile: `", &name, b"': not a valid identifier"]); return 1; }
    let y = sh.deref(intern(&name));
    if sh.readonly(y) { return 1; }
    if let Val::Map(_) = sh.vars_val(y) { sh.errf(&[b"mapfile: ", &name, b": not an indexed array"]); return 1; }
    if unsafe { sys::fcntl(fd, sys::F_GETFD, 0) } < 0 { sh.err(&format!("mapfile: {}: invalid file descriptor: Bad file descriptor", fd)); return 1; }
    if origin.is_none() { sh.var(y).val = Val::Arr(Arr::default()); }
    let mut k = origin.unwrap_or(0);
    let (mut n, mut taken) = (0i64, 0i64);
    loop {
        if max > 0 && taken >= max { break; }
        let mut l = B::new();
        let r = sh.record(fd, delim, &mut l, None);
        if l.is_empty() { break; }
        n += 1;
        if n > skip {
            if trim && l.last() == Some(&delim) { l.pop(); }
            if l.contains(&0) { l.retain(|&c| c != 0); }
            taken += 1;
            if let Some(c) = &cb { if taken % quantum == 0 { let t = [&c[..], b" ", &itoa(k), b" ", &quote_bs(&l, sh.utf8)].concat(); let line = sh.line; sh.run_src(t, line, false); } }
            *sh.arr(y).slot(k) = l;
            k += 1;
        }
        if !matches!(r, Ok(true)) { break; }
    }
    0
}

// ---- traps, jobs, signals ----
const SIGS: [&str; 32] = ["EXIT", "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2", "PIPE", "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "IO", "PWR", "SYS"];
pub fn sig_name(n: usize) -> String {
    match n { 0..=31 => SIGS[n].into(), T_ERR => "ERR".into(), T_DEBUG => "DEBUG".into(), T_RETURN => "RETURN".into(), 34 => "RTMIN".into(), 64 => "RTMAX".into(), 35..=49 => format!("RTMIN+{}", n - 34), _ => format!("RTMAX-{}", 64usize.saturating_sub(n)) }
}
fn sig_num(s: &[u8]) -> Option<usize> {
    if let Some(n) = atoi(s) { return if (0..65).contains(&n) { Some(n as usize) } else { None }; }
    let u = s.to_ascii_uppercase();
    let u = u.strip_prefix(b"SIG").unwrap_or(&u);
    (0..68).filter(|n| !(32..34).contains(n)).find(|&n| sig_name(n).as_bytes() == u)
}
pub fn sig_desc(n: i32) -> &'static str {
    match n { 1 => "Hangup", 2 => "Interrupt", 3 => "Quit", 4 => "Illegal instruction", 5 => "Trace/breakpoint trap", 6 => "Aborted", 7 => "Bus error", 8 => "Floating point exception", 9 => "Killed", 10 => "User defined signal 1", 11 => "Segmentation fault", 12 => "User defined signal 2", 13 => "Broken pipe", 14 => "Alarm clock", 15 => "Terminated", 24 => "CPU time limit exceeded", 25 => "File size limit exceeded", 31 => "Bad system call", _ => "Unknown signal" }
}
fn trap(sh: &mut Shell, a: &[B]) -> i32 {
    let mut i = 1;
    let mut print = a.len() == 1;
    let mut bare = false;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        match &a[i][..] { b"--" => { i += 1; break; } b"-p" => print = true, b"-P" => { print = true; bare = true; }
            b"-l" => { sig_list(sh); return 0; } _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-Plp] [[action] signal_spec ...]"); } }
        i += 1;
    }
    if print || i >= a.len() {
        let which: Vec<usize> = if i < a.len() { a[i..].iter().filter_map(|x| sig_num(x)).collect() } else { (0..68).collect() };
        for n in which {
            let t = sh.traps[n].clone().or_else(|| sh.shown.get(n).cloned().flatten());
            let t = t.or_else(|| if (1..65).contains(&n) && n != 32 && n != 33 && !(sh.bg_ign && matches!(n, 2 | 3)) && sys::get_signal(n as i32) == 1 { Some(B::new()) } else { None });
            if let Some(t) = t { let l = if bare { [&t[..], b"\n"].concat() } else { [&b"trap -- "[..], &squote(&t)[..], b" ", if n == 0 || n > 64 { b"" } else { b"SIG" }, sig_name(n).as_bytes(), b"\n"].concat() }; sh.w(&l); }
        }
        return 0;
    }
    let (act, sigs) = if a.len() == i + 1 { (None, &a[i..]) } else if sig_num(&a[i]).is_some() && a[i][0].is_ascii_digit() { (None, &a[i..]) } else { (if a[i] == b"-" { None } else { Some(a[i].clone()) }, &a[i + 1..]) };
    let mut st = 0;
    sh.shown.clear();
    for x in sigs {
        let Some(n) = sig_num(x) else { sh.errf(&[b"trap: ", x, b": invalid signal specification"]); st = 1; continue; };
        // A signal this shell was started ignoring stays ignored.
        if (1..65).contains(&n) && sh.traps[n].is_none() && !(sh.bg_ign && matches!(n, 2 | 3)) && sys::get_signal(n as i32) == 1 { continue; }
        sh.traps[n] = act.clone();
        if n == T_DEBUG { sh.any_dbg = act.is_some(); }
        if n == 0 && act.is_some() { for s in [1, 2, 15] { if sh.traps[s].is_none() && sys::get_signal(s as i32) == 0 { sys::set_signal(s as i32, on_signal as *const () as usize); } } }
        if (1..65).contains(&n) && n != 9 && n != 19 {
            let h = match &act { None => if sh.traps[0].is_some() && matches!(n, 1 | 2 | 15) { on_signal as *const () as usize } else { 0 }, Some(t) if t.is_empty() => 1, _ => on_signal as *const () as usize };
            sys::set_signal(n as i32, h);
            if n == 13 { sh.flush(); sh.defer = 0; }
        }
    }
    st
}
fn sig_list(sh: &mut Shell) {
    let mut o = String::new();
    let l: Vec<usize> = (1..65).filter(|n| !(32..34).contains(n)).collect();
    for (i, n) in l.iter().enumerate() { o.push_str(&format!("{:2}) SIG{}", n, sig_name(*n))); o.push(if i % 5 == 4 || i + 1 == l.len() { '\n' } else { '\t' }); }
    sh.w(o.as_bytes());
}
/// Index into jobs for %spec.
fn job_spec(sh: &Shell, s: &[u8]) -> Option<usize> {
    let vis: Vec<usize> = (0..sh.jobs.len()).filter(|&i| !sh.jobs[i].hidden).collect();
    let t = s.strip_prefix(b"%").unwrap_or(s);
    match t {
        b"" | b"%" | b"+" => vis.last().copied(),
        b"-" => if vis.len() > 1 { vis.get(vis.len() - 2).copied() } else { vis.last().copied() },
        _ => match atoi(t) { Some(n) => vis.into_iter().rev().find(|&i| sh.jobs[i].id as i64 == n), None => vis.into_iter().rev().find(|&i| { let c = crate::print::cmd_line(&sh.jobs[i].cmd); if t[0] == b'?' { sys::find(&c, &t[1..]).is_some() } else { c.starts_with(t) } }) },
    }
}
fn jobs(sh: &mut Shell, a: &[B]) -> i32 {
    sh.reap();
    // A subshell can still list the jobs of the shell it came from.
    if sh.jobs.is_empty() && !sh.old_jobs.is_empty() { sh.jobs = core::mem::take(&mut sh.old_jobs); let r = jobs(sh, a); sh.old_jobs = core::mem::take(&mut sh.jobs); return r; }
    let (mut l, mut p, mut r, mut n) = (false, false, false, 0);
    for x in &a[1..] { match &x[..] { b"-l" => l = true, b"-p" => p = true, b"-r" => r = true, b"-s" => n = 1, b"-n" => {} x if x.starts_with(b"%") => if job_spec(sh, x).is_none() { sh.errf(&[b"jobs: ", x, b": no such job"]); return 1; }, _ => { let o = x.clone(); return bad(sh, a, &o, "[-lnprs] [jobspec ...]"); } } }
    if n == 1 { return 0; }
    let vis: Vec<usize> = (0..sh.jobs.len()).filter(|&i| !sh.jobs[i].hidden).collect();
    let cnt = vis.len();
    let mut o = B::new();
    for (k, &i) in vis.iter().enumerate() {
        let j = &sh.jobs[i];
        if r && j.done() { continue; }
        if p { o.extend(itoa(j.pids[0].0 as i64)); o.push(b'\n'); continue; }
        let mark = if k + 1 == cnt { '+' } else if k + 2 == cnt { '-' } else { ' ' };
        let state = if !j.done() { "Running".to_string() } else { match j.status() { 0 => "Done".into(), s if s > 128 && s < 193 => sig_desc(s - 128).into(), s => format!("Exit {}", s) } };
        let pid = if l { format!("{} ", j.pids[0].0) } else { String::new() };
        o.extend(format!("[{}]{}  {}{:<27}", j.id, mark, pid, state).bytes());
        o.extend(crate::print::cmd_line(&j.cmd));
        if !j.done() { o.extend(b" &"); }
        o.push(b'\n');
    }
    sh.w(&o);
    sh.jobs.retain(|j| !j.done() || j.hidden);
    0
}
fn disown(sh: &mut Shell, a: &[B]) -> i32 {
    let names: Vec<&B> = a[1..].iter().filter(|x| !x.starts_with(b"-")).collect();
    if a[1..].iter().any(|x| x.contains(&b'h') && x[0] == b'-') { return 0; }
    if a[1..].iter().any(|x| x == b"-a" || x == b"-r") { sh.jobs.clear(); return 0; }
    if names.is_empty() { match job_spec(sh, b"%+") { Some(i) => { sh.jobs.remove(i); return 0; } None if !sh.jobs.is_empty() => return 0, None => { sh.err("disown: current: no such job"); return 1; } } }
    let mut st = 0;
    for n in names { let i = if n.starts_with(b"%") { job_spec(sh, n) } else { sh.jobs.iter().position(|j| Some(j.pids.last().unwrap().0 as i64) == atoi(n)) }; match i { Some(i) => { sh.jobs.remove(i); } None => { sh.errf(&[b"disown: ", n, b": no such job"]); st = 1; } } }
    st
}
fn no_job(sh: &mut Shell, a: &[B]) -> i32 { sh.errf(&[&a[0], b": no job control in this shell"]); 1 }
fn kill(sh: &mut Shell, a: &[B]) -> i32 {
    let mut sig = 15usize;
    let mut i = 1;
    if let Some(x) = a.get(1) {
        if x == b"-l" || x == b"-L" {
            if a.len() == 2 { sig_list(sh); return 0; }
            for y in &a[2..] {
                match atoi(y) { Some(n) => { let n = if n > 128 { n - 128 } else { n }; if !(0..65).contains(&n) { sh.errf(&[b"kill: ", y, b": invalid signal specification"]); return 1; } sh.w(sig_name(n as usize).as_bytes()); sh.w(b"\n"); }
                    None => match sig_num(y) { Some(n) => { sh.w(&itoa(n as i64)); sh.w(b"\n"); } None => { sh.errf(&[b"kill: ", y, b": invalid signal specification"]); return 1; } } }
            }
            return 0;
        }
        let spec = if x == b"-s" || x == b"-n" { i = 3; a.get(2).cloned() } else if x == b"--" { i = 2; None } else if x.len() > 1 && x[0] == b'-' { i = 2; Some(x[1..].to_vec()) } else { None };
        if let Some(sp) = spec { match sig_num(&sp) { Some(n) => sig = n, None => { sh.errf(&[b"kill: ", &sp, b": invalid signal specification"]); return 1; } } }
    }
    if a.get(i).map_or(false, |x| x == b"--") { i += 1; }
    if i >= a.len() { let _ = sys::write_all(2, b"kill: usage: kill [-s sigspec | -n signum | -sigspec] pid | jobspec ... or kill -l [sigspec]\n"); return 2; }
    sh.flush();
    let mut st = 1;
    for x in &a[i..] {
        let pids: Vec<i32> = if x.starts_with(b"%") { match job_spec(sh, x) { Some(j) => sh.jobs[j].pids.iter().filter(|p| p.1.is_none()).map(|p| p.0).collect(), None => { sh.errf(&[b"kill: ", x, b": no such job"]); continue; } } }
            else { match atoi(x) { Some(n) => vec![n as i32], None => { sh.errf(&[b"kill: ", x, b": arguments must be process or job IDs"]); continue; } } };
        // A finished but unreaped child would look alive to kill(2).
        if pids.iter().any(|p| sh.jobs.iter().any(|j| j.pids.iter().any(|q| q.0 == *p))) { sh.reap(); }
        for p in pids {
            if sh.jobs.iter().any(|j| j.pids.iter().any(|q| q.0 == p && q.1.is_some())) { sh.errf(&[b"kill: (", &itoa(p as i64), b") - No such process"]); continue; }
            if unsafe { sys::kill(p, sig as i32) } == 0 { st = 0; } else { let e = sys::strerr(sys::errno()); sh.errf(&[b"kill: (", &itoa(p as i64), b") - ", &e]); }
        }
    }
    if crate::exec::PENDING.load(core::sync::atomic::Ordering::Relaxed) != 0 { sh.run_pending(); }
    st
}
fn wait(sh: &mut Shell, a: &[B]) -> i32 {
    let (mut any, mut var) = (false, None);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' {
        match &a[i][..] { b"--" => { i += 1; break; } b"-n" => any = true, b"-f" | b"-fn" | b"-nf" => { any |= a[i].contains(&b'n'); } b"-p" => { i += 1; var = a.get(i).map(|v| intern(v)); } b"-np" => { any = true; i += 1; var = a.get(i).map(|v| intern(v)); } _ => { let o = a[i].clone(); return bad(sh, a, &o, "[-fn] [-p var] [id ...]"); } }
        i += 1;
    }
    sh.flush();
    sh.sync_read();
    if let Some(v) = var { sh.unset_var(v); }
    // Blocks for one child; Err(status) if a trapped signal interrupted the wait.
    fn step(sh: &mut Shell, pid: i32) -> Result<bool, i32> {
        let mut st = 0;
        let p = unsafe { sys::waitpid(pid, &mut st, 0) };
        if p > 0 {
            sh.note_exit(p, Shell::decode_status(st));
            return Ok(true);
        }
        if sys::errno() == sys::EINTR {
            let pend = crate::exec::PENDING.load(core::sync::atomic::Ordering::Relaxed);
            if pend != 0 { let s = pend.trailing_zeros() as i32; sh.run_pending(); if s != sys::SIGCHLD { return Err(128 + s); } }
            return Ok(true);
        }
        Ok(false)
    }
    if any {
        let want: Vec<i32> = a[i..].iter().filter_map(|x| if x.starts_with(b"%") { job_spec(sh, x).map(|j| sh.jobs[j].pids.last().unwrap().0) } else { atoi(x).map(|n| n as i32) }).collect();
        loop {
            let k = sh.jobs.iter().position(|j| !j.hidden && j.done() && (want.is_empty() || want.contains(&j.pids.last().unwrap().0)));
            if let Some(k) = k {
                let j = sh.jobs.remove(k);
                if let Some(v) = var { let _ = sh.set_var(v, itoa(j.pids.last().unwrap().0 as i64)); }
                return j.status();
            }
            if !sh.jobs.iter().any(|j| !j.hidden && !j.done() && (want.is_empty() || want.contains(&j.pids.last().unwrap().0))) { return 127; }
            match step(sh, -1) { Ok(true) => {} Ok(false) => return 127, Err(s) => return s }
            if sh.uw != Uw::None { return sh.status; }
        }
    }
    if i >= a.len() {
        while let Some(p) = sh.jobs.iter().filter(|j| !j.hidden || j.pids[0].0 == sh.last_bg).flat_map(|j| j.pids.iter()).find(|p| p.1.is_none()).map(|p| p.0) {
            match step(sh, p) { Ok(true) => {} Ok(false) => sh.note_exit(p, 127), Err(s) => return s }
            if sh.uw != Uw::None { return sh.status; }
        }
        sh.jobs.retain(|j| !j.done());
        return 0;
    }
    let mut st = 0;
    for x in &a[i..] {
        let k = if x.starts_with(b"%") { job_spec(sh, x) } else { match atoi(x) { Some(n) => sh.jobs.iter().position(|j| j.pids.iter().any(|p| p.0 as i64 == n)), None => { sh.errf(&[b"wait: `", x, b"': not a pid or valid job spec"]); st = 1; continue; } } };
        let Some(k) = k else { if x.starts_with(b"%") { sh.errf(&[b"wait: ", x, b": no such job"]); } else { sh.errf(&[b"wait: pid ", x, b" is not a child of this shell"]); } st = 127; continue; };
        let pids: Vec<i32> = sh.jobs[k].pids.iter().map(|p| p.0).collect();
        let last = *pids.last().unwrap();
        loop {
            let Some(j) = sh.jobs.iter().find(|j| j.pids.last().unwrap().0 == last) else { break };
            let Some(p) = j.pids.iter().find(|p| p.1.is_none()).map(|p| p.0) else { st = match atoi(x) { Some(n) if !x.starts_with(b"%") => j.pids.iter().find(|p| p.0 as i64 == n).and_then(|p| p.1).unwrap_or(0), _ => j.status() }; break };
            match step(sh, p) { Ok(true) => {} Ok(false) => sh.note_exit(p, 127), Err(s) => return s }
            if sh.uw != Uw::None { return sh.status; }
        }
        if let Some(j) = sh.jobs.iter_mut().find(|j| j.pids.last().unwrap().0 == last) { j.hidden = j.done(); }
        if let Some(v) = var { let _ = sh.set_var(v, itoa(last as i64)); }
    }
    st
}
fn caller(sh: &mut Shell, a: &[B]) -> i32 {
    let n = match a.get(1) { Some(x) => match atoi(x) { Some(n) => n as usize, None => { sh.errf(&[b"caller: ", x, b": invalid number"]); return 2; } }, None => 0 };
    let k = sh.frames.len();
    if n >= k { if k == 0 && a.len() == 1 && sh.main_file { sh.w(b"0 NULL\n"); return 0; } return 1; }
    let f = &sh.frames[k - 1 - n];
    let line = f.line;
    let (func, src) = if n + 1 < k { let g = &sh.frames[k - 2 - n]; (g.func.to_vec(), g.src.to_vec()) } else { (b"main".to_vec(), sh.name.clone()) };
    if n + 1 >= k && !sh.main_file && a.len() == 1 { sh.w(format!("{} NULL\n", line).as_bytes()); return 0; }
    if n + 1 >= k && !sh.main_file { return 1; }
    let o = if a.len() > 1 { [&itoa(line as i64)[..], b" ", &func, b" ", &src, b"\n"].concat() } else { [&itoa(line as i64)[..], b" ", &src, b"\n"].concat() };
    sh.w(&o);
    0
}
fn times(sh: &mut Shell, _: &[B]) -> i32 {
    for w in [0, -1] { let mut r = sys::Rusage::default(); unsafe { sys::getrusage(w, &mut r) }; let f = |t: sys::Timeval| format!("{}m{}.{:03}s", t.sec / 60, t.sec % 60, t.usec / 1000); sh.w(format!("{} {}\n", f(r.utime), f(r.stime)).as_bytes()); }
    0
}
fn umask(sh: &mut Shell, a: &[B]) -> i32 {
    let cur = unsafe { let m = sys::umask(0); sys::umask(m); m };
    let (mut sym, mut p) = (false, false);
    let mut i = 1;
    while i < a.len() && a[i].len() > 1 && a[i][0] == b'-' && a[i][1..].iter().all(|c| matches!(c, b'S' | b'p')) { sym |= a[i].contains(&b'S'); p |= a[i].contains(&b'p'); i += 1; }
    let Some(x) = a.get(i) else {
        let bits = |m: u32| { let mut s = String::new(); for (b, c) in [(4, 'r'), (2, 'w'), (1, 'x')] { if m & b == 0 { s.push(c); } } s };
        let t = if sym { format!("u={},g={},o={}", bits(cur >> 6), bits(cur >> 3), bits(cur)) } else { format!("{:04o}", cur) };
        sh.w(format!("{}{}\n", if p { if sym { "umask -S " } else { "umask " } } else { "" }, t).as_bytes());
        return 0;
    };
    if x[0].is_ascii_digit() {
        match u32::from_str_radix(&String::from_utf8_lossy(x), 8) { Ok(m) if m <= 0o777 => { unsafe { sys::umask(m) }; return 0; } _ => { sh.errf(&[b"umask: ", x, b": octal number out of range"]); return 1; } }
    }
    let mut perm = !cur & 0o777;
    for cl in x.split(|&c| c == b',') {
        let o = cl.iter().position(|c| matches!(c, b'+' | b'-' | b'=')).unwrap_or(cl.len());
        if o == cl.len() { sh.errf(&[b"umask: `", x, b"': invalid symbolic mode operator"]); return 1; }
        let mut who = 0;
        for c in &cl[..o] { who |= match c { b'u' => 0o700, b'g' => 0o070, b'o' => 0o007, _ => 0o777 }; }
        if who == 0 { who = 0o777; }
        // One or more operators, each with its own permissions: `u=r+w`.
        let mut k = o;
        while k < cl.len() {
            let op = cl[k];
            let mut m = 0;
            k += 1;
            while k < cl.len() && !matches!(cl[k], b'+' | b'-' | b'=') {
                m |= match cl[k] { b'r' => 0o444, b'w' => 0o222, b'x' => 0o111, b'X' if perm & 0o111 != 0 => 0o111, b'u' => (perm >> 6) * 0o111, b'g' => (perm >> 3 & 7) * 0o111, b'o' => (perm & 7) * 0o111, _ => 0 };
                k += 1;
            }
            match op { b'+' => perm |= m & who, b'-' => perm &= !(m & who), _ => perm = perm & !who | m & who }
        }
    }
    unsafe { sys::umask(!perm & 0o777) };
    if sym { return umask(sh, &a[..2]); }
    0
}
fn ulimit(sh: &mut Shell, a: &[B]) -> i32 {
    // (flag, resource, unit, description, unit text)
    const L: &[(u8, i32, u64, &str, &str)] = &[(b'R', 15, 1, "real-time non-blocking time", "microseconds, "), (b'c', 4, 512, "core file size", "blocks, "), (b'd', 2, 1024, "data seg size", "kbytes, "), (b'e', 13, 1, "scheduling priority", ""), (b'f', 1, 1024, "file size", "blocks, "), (b'i', 11, 1, "pending signals", ""),
        (b'l', 8, 1024, "max locked memory", "kbytes, "), (b'm', 5, 1024, "max memory size", "kbytes, "), (b'n', 7, 1, "open files", ""), (b'p', -1, 1, "pipe size", "512 bytes, "), (b'q', 12, 1, "POSIX message queues", "bytes, "), (b'r', 14, 1, "real-time priority", ""),
        (b's', 3, 1024, "stack size", "kbytes, "), (b't', 0, 1, "cpu time", "seconds, "), (b'u', 6, 1, "max user processes", ""), (b'v', 9, 1024, "virtual memory", "kbytes, "), (b'x', 10, 1, "file locks", "")];
    let (mut hard, mut soft, mut all) = (false, false, false);
    let mut which: Vec<usize> = Vec::new();
    let mut val: Option<B> = None;
    for x in &a[1..] {
        if x.len() > 1 && x[0] == b'-' { for &c in &x[1..] { match c { b'H' => hard = true, b'S' => soft = true, b'a' => all = true, _ => match L.iter().position(|l| l.0 == c) { Some(k) => which.push(k), None => { let o = vec![b'-', c]; return bad(sh, a, &o, "[-SHabcdefiklmnpqrstuvxPRT] [limit]"); } } } } }
        else { val = Some(x.clone()); }
    }
    if which.is_empty() { which.push(4); }
    let get = |k: usize| -> [u64; 2] { let mut l = [0u64; 2]; if L[k].1 < 0 { return [8, 8]; } unsafe { sys::getrlimit(L[k].1, &mut l) }; l };
    let txt = |k: usize| { let v = get(k)[hard as usize]; if v == u64::MAX { "unlimited".to_string() } else { (v / L[k].2).to_string() } };
    if all || val.is_none() {
        let list: Vec<usize> = if all { (0..L.len()).collect() } else { which };
        let many = list.len() > 1;
        for k in list { let t = if many { let f = format!("({}-{})", L[k].4, L[k].0 as char); format!("{:<20}{:>20} {}\n", L[k].3, f, txt(k)) } else { txt(k) + "\n" }; sh.w(t.as_bytes()); }
        return 0;
    }
    let v = val.unwrap();
    for k in which {
        let mut l = get(k);
        let n = match &v[..] { b"unlimited" => u64::MAX, b"hard" => l[1], b"soft" => l[0], x => match atoi(x) { Some(n) if n >= 0 => n as u64 * L[k].2, _ => { sh.errf(&[b"ulimit: ", x, b": invalid number"]); return 1; } } };
        if hard || !soft { l[1] = n; }
        if soft || !hard { l[0] = n; }
        if unsafe { sys::setrlimit(L[k].1, &l) } != 0 { let e = sys::strerr(sys::errno()); sh.errf(&[b"ulimit: ", L[k].3.as_bytes(), b": cannot modify limit: ", &e]); return 1; }
    }
    0
}
pub fn pat_match(sh: &Shell, p: &[u8], v: &[u8]) -> bool { let mut po = sh.po(true); po.nocase = sh.so[so::nocasematch]; Pat::new(p, po).matches(v) }
