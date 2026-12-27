// agentsh: a bash-compatible shell for agent commands, with failure reports. See NOTES.md.
#![no_std]
#![no_main]
#![allow(clippy::missing_safety_doc)]
#[macro_use]
extern crate alloc;
mod arith;
mod ast;
mod builtins;
mod exec;
mod expand;
mod fmt;
mod parse;
mod print;
mod shell;
mod vars;

bare::program!(main, false);
#[allow(unused_imports)] use bare::{locale, num, pattern, prelude, regex, sys, time};
use prelude::*;

use ast::{Cmd, B, K};
use parse::{is_name, P};
use shell::*;
use alloc::rc::Rc;
use vars::*;

fn new_shell(name: B) -> Shell {
    let mut so = [false; NSHOPT];
    for (i, s) in SHOPTS.iter().enumerate() { so[i] = s.1; }
    let pid = unsafe { sys::getpid() };
    let mut sh = Shell {
        vars: Vec::new(), cmds: Vec::new(), frames: Vec::new(), params: Vec::new(), arg0: name.clone(), name,
        o: Opts { brace: true, hashall: true, icomments: true, ..Default::default() }, so,
        status: 0, uw: Uw::None, noerr: false, tail: false, line: 1, seq: 0, pst: vec![], sub_ran: false,
        loops: 0, level: 0, pid, mypid: pid, last_bg: 0, jobs: Vec::new(), shared: false, is_child: false, in_sub: false,
        ifs: B::new(), ifs_t: [0; 256], utf8: false, tmp: B::new(), holes: Vec::new(), hole_base: 0, arith_depth: 0,
        env: Vec::new(), env_dirty: true, out: B::new(), out_fd: 1, capture: false, defer: 0, age: 0, out_err: false,
        rd: builtins::ReadBuf::new(), rep: Reports::default(), traps: vec![None; 68], in_trap: false, trap_show: false,
        psub_fds: Vec::new(), cur_cmd: core::ptr::null(), timed: core::ptr::null(), src: Rc::from(&b"environment"[..]), dirs: Vec::new(), seed: 0, last_rand: 0, t0: sys::now(1), sec_base: 0,
        getopt_pos: 0, exit_code: 0, cstring: false, stack0: 0, main_file: false, sourced: 0, stdin_set: 0, params_set: false, last_func: None, trap_on: 0, bg_ign: false, slash_func: false, hole_txt: Vec::new(), trap_st: 0, coproc: None, dup_text: B::new(),
        loc: [b"C".to_vec(), b"C".to_vec(), b"C".to_vec()], any_dbg: false, reg: Vec::new(), evaldepth: 0, shown: Vec::new(), old_jobs: Vec::new(),
    };
    sh.ensure(s::_HOOK_END);
    for i in 0..s::_DYN_END.0 { sh.vars[i as usize].at = DYN; }
    for v in [s::SHELLOPTS, s::BASHOPTS] { sh.vars[v.0 as usize].at |= RO; }
    for (n, f) in builtins::BUILTINS { let s = sh.slot(intern(n.as_bytes())); s.builtin = Some(*f); s.odd = exec::ODD.contains(n); }
    let n = sys::now(0);
    sh.seed = (n.nsec as u32) ^ (pid as u32) << 8 | 1;
    sh
}
fn import_env(sh: &mut Shell, mut envp: *const *const u8) {
    unsafe {
        while !(*envp).is_null() {
            let e = core::slice::from_raw_parts(*envp, sys::strlen(*envp));
            envp = envp.add(1);
            let Some(n) = sys::find_byte(e, b'=') else { continue };
            let (k, v) = (&e[..n], &e[n + 1..]);
            if let Some(f) = k.strip_prefix(b"BASH_FUNC_").and_then(|f| f.strip_suffix(b"%%")) {
                // Only a function definition and nothing after it; the text is never executed.
                let mut p = P::new([f, b" ", v].concat());
                let def = if v.starts_with(b"() {") && !f.iter().any(|c| matches!(c, b'/' | b'=' | b'$' | b'`' | b'(' | b'<' | b'>')) { p.next().ok().flatten() } else { None };
                if let (Some(Cmd { kind: K::Func(_), .. }), Ok(true)) = (&def, p.at_end()) {
                    sh.run(def.as_ref().unwrap());
                    if let Some(x) = sh.func(intern(f)).cloned() { sh.slot(intern(f)).func = Some(Rc::new(Func { def: x.def.clone(), src: x.src.clone(), export: true, trace: false, ro: false })); }
                }
                continue;
            }
            if !is_name(k) { continue; }
            let y = intern(k);
            if y.is_dynamic() { if y == s::SHELLOPTS { for o in v.split(|&c| c == b':') { sh.set_opt(o, true); } } if y != s::RANDOM { continue; } }
            *sh.var(y) = Var { val: Val::Str(v.to_vec()), at: if k == b"_" { 0 } else { EXPORT } };
        }
    }
    sh.status = 0;
    sh.seq = 0;
    let same = |p: &[u8]| match (sys::do_stat(p, true), sys::do_stat(b".", true)) { (Some(a), Some(b)) => a.ino == b.ino && a.dev == b.dev, _ => false };
    if !sh.scalar(s::PWD).map_or(false, |p| p.starts_with(b"/") && same(p)) { if let Some(c) = sys::cwd() { *sh.var(s::PWD) = Var { val: Val::Str(c), at: EXPORT }; } }
    sh.var(s::OLDPWD).at |= EXPORT;
    let lvl = sh.scalar(s::SHLVL).and_then(arith::atoi).unwrap_or(0) + 1;
    *sh.var(s::SHLVL) = Var { val: Val::Str(arith::itoa(lvl)), at: EXPORT };
    let mut put = |n: &[u8], v: B, at: u16| { let y = intern(n); let x = sh.var(y); if matches!(x.val, Val::Unset) || at & RO != 0 { x.val = Val::Str(v); x.at |= at; } };
    put(b"PATH", b"/usr/local/bin:/usr/local/sbin:/usr/bin:/usr/sbin:/bin:/sbin".to_vec(), 0);
    put(b"PS4", b"+ ".to_vec(), 0);
    put(b"OPTERR", b"1".to_vec(), 0);
    put(b"HOSTTYPE", b"x86_64".to_vec(), 0);
    put(b"MACHTYPE", b"x86_64-pc-linux-gnu".to_vec(), 0);
    put(b"OSTYPE", b"linux-gnu".to_vec(), 0);
    put(b"BASH_VERSION", b"5.3.0(5)-release".to_vec(), 0);
    put(b"TERM", b"dumb".to_vec(), 0);
    unsafe {
        put(b"UID", arith::itoa(sys::getuid() as i64), RO | INT);
        put(b"EUID", arith::itoa(sys::geteuid() as i64), RO | INT);
        put(b"PPID", arith::itoa(sys::getppid() as i64), RO | INT);
        let mut b = [0u8; 256];
        sys::gethostname(b.as_mut_ptr(), 255);
        put(b"HOSTNAME", sys::from_c(b.as_ptr()), 0);
        let mut b = [0u8; 4097];
        let me = if sys::realpath(b"/proc/self/exe\0".as_ptr(), b.as_mut_ptr()).is_null() { sh.arg0.clone() } else { sys::from_c(b.as_ptr()) };
        *sh.var(intern(b"BASH")) = Var { val: Val::Str(me), at: 0 };
    }
    let v = ["5", "3", "0", "5", "release", "x86_64-pc-linux-gnu"].iter().map(|x| x.as_bytes().to_vec()).collect();
    *sh.var(intern(b"BASH_VERSINFO")) = Var { val: Val::Arr(Arr::from_list(v)), at: RO };
    *sh.var(s::IFS) = Var { val: Val::Str(b" \t\n".to_vec()), at: 0 };
    *sh.var(s::OPTIND) = Var { val: Val::Str(b"1".to_vec()), at: 0 };
    for v in [s::IFS, s::LANG] { sh.hook(v); }
    if sh.scalar(s::POSIXLY_CORRECT).is_some() { sh.set_opt(b"posix", true); }
    sh.env_dirty = true;
}
fn setup_reports(sh: &mut Shell) {
    let v = sh.get_str(intern(b"SHELL_REPORT"));
    // Taken out of the environment, so scripts that this shell runs don't report.
    *sh.var(intern(b"SHELL_REPORT")) = Var { val: Val::Unset, at: 0 };
    sh.env_dirty = true;
    if v.is_empty() || v == b"0" || sh.name.rsplit(|&c| c == b'/').next() == Some(b"sh") { return; }
    (sh.rep.on, sh.rep.fd) = (true, -1);
    sh.rep.set = v;
    if matches!(sh.rep.set[0], b'/' | b'+') { return; }
    unsafe {
        let mut fd = sys::fcntl(2, sys::F_DUPFD_CLOEXEC, 200);
        if fd < 0 { fd = sys::fcntl(2, sys::F_DUPFD_CLOEXEC, 100); }
        sh.rep.fd = fd;
        if fd < 0 { sh.rep.on = false; }
    }
}
/// Reads commands from stdin a line at a time so that commands can consume the rest of it.
fn run_stdin(sh: &mut Shell) {
    sh.evaldepth = 1;
    let mut text = B::new();
    let mut line = 1u32;
    let me = sh as *mut Shell;
    let look = move |n: &[u8]| -> Option<B> { unsafe { (*me).slot(intern(n)).alias.clone() } };
    loop {
        sh.sync_read();
        let more = read_line(&mut text);
        let mut p = P::new(core::mem::take(&mut text));
        p.base_line = line;
        p.quiet = true;
        parse::POSIX.store(sh.o.posix, core::sync::atomic::Ordering::Relaxed);
        p.extglob = sh.so[so::extglob];
        p.alias = if sh.so[so::expand_aliases] { Some(&look) } else { None };
        // An open here-document or construct needs more lines.
        let r = p.next();
        let slash = p.s.ends_with(b"\n") && p.s[..p.s.len() - 1].iter().rev().take_while(|&&c| c == b'\\').count() % 2 == 1;
        let open = matches!(&r, Err(e) if e.eof) || p.open_heredoc || slash;
        if open && more { text = p.orig.take().unwrap_or(core::mem::take(&mut p.s)); continue; }
        if p.open_heredoc { sh.err("warning: here-document delimited by end-of-file"); }
        line += p.s.iter().filter(|&&c| c == b'\n').count() as u32;
        let mut r = r;
        // Normally one command; joined lines can hold more.
        loop {
            match r {
                Ok(Some(c)) => { if sh.o.verbose { let _ = sys::write_all(2, &p.s); } if !sh.o.noexec { sh.run(&c); } if sh.uw == Uw::Discard { sh.uw = Uw::None; } if sh.uw != Uw::None { return; } }
                Ok(None) => break,
                Err(e) => { sh.line = e.line; sh.err(&e.msg); sh.status = if e.code == 127 || sh.o.noexec { 2 } else { e.code }; if e.code != 1 || sh.o.noexec { return; } p.skip_line(); }
            }
            r = p.next();
        }
        if !more { return; }
    }
}
fn read_line(t: &mut B) -> bool {
    // Seekable input can be read in blocks and rewound to the end of the line.
    let mut b = [0u8; 4096];
    let seek = unsafe { sys::lseek(0, 0, 1) } >= 0;
    loop {
        let n = unsafe { sys::read(0, b.as_mut_ptr(), if seek { 4096 } else { 1 }) };
        if n < 0 && sys::errno() == sys::EINTR { continue; }
        if n <= 0 { return false; }
        let n = n as usize;
        match sys::find_byte(&b[..n], b'\n') {
            Some(k) => { t.extend_from_slice(&b[..=k]); if seek { unsafe { sys::lseek(0, k as i64 + 1 - n as i64, 1) }; } return true; }
            None => t.extend_from_slice(&b[..n]),
        }
    }
}

pub unsafe fn main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32 {
    let args: Vec<B> = (0..argc as usize).map(|i| sys::from_c(*argv.add(i))).collect();
    let here = 0u8;
    let mut sh = new_shell(args.first().cloned().unwrap_or(b"agentsh".to_vec()));
    sh.stack0 = &here as *const u8 as usize;
    import_env(&mut sh, envp);
    setup_reports(&mut sh);
    let (mut i, mut command, mut login, mut stdin) = (1, false, false, false);
    while i < args.len() && args[i].len() > 1 && matches!(args[i][0], b'-' | b'+') {
        let a = &args[i];
        i += 1;
        if a == b"--" { break; }
        if a.starts_with(b"--") {
            match &a[2..] {
                b"version" => { sh.w(b"GNU bash, version 5.3.0(5)-release (x86_64-pc-linux-gnu)\nagentsh, a bash-compatible shell\n"); sh.finish(0); }
                b"help" => { sh.w(b"usage: agentsh [-lefuxCn] [-o name] [-O name] [-c command [name [args]] | file [args]]\n"); sh.finish(0); }
                b"login" => login = true, b"posix" => { sh.set_opt(b"posix", true); } b"verbose" => sh.o.verbose = true,
                b"norc" | b"noprofile" | b"noediting" | b"debugger" => {}
                b"rcfile" | b"init-file" => i += 1,
                _ => { sh.errf(&[a, b": invalid option"]); sh.finish(2); }
            }
            continue;
        }
        let on = a[0] == b'-';
        for &c in &a[1..] {
            match c {
                b'c' if on => command = true,
                b'l' if on => login = true,
                b's' if on => stdin = true,
                b'i' if on => {}
                b'o' | b'O' => {
                    let Some(n) = args.get(i) else { sh.finish(0) };
                    i += 1;
                    let ok = if c == b'o' { sh.set_opt(n, on) } else { match SHOPTS.iter().position(|s| s.0.as_bytes() == &n[..]) { Some(k) => { sh.so[k] = on; true } None => false } };
                    if !ok { sh.errf(&[n, b": invalid option name"]); sh.finish(2); }
                }
                _ => if !sh.o.set_short(c, on) { sh.errf(&[&[a[0], c], b": invalid option"]); sh.finish(2); }
            }
        }
    }
    let rest = &args[i.min(args.len())..];
    let noexec = core::mem::replace(&mut sh.o.noexec, false);
    if login {
        sh.so[so::login_shell] = true;
        let h = sh.get_str(s::HOME);
        let mut files = vec![b"/etc/profile".to_vec()];
        if let Some(f) = [&b"/.bash_profile"[..], b"/.bash_login", b"/.profile"].iter().map(|f| [&h[..], f].concat()).find(|f| sys::access(sys::cstr(f).as_ptr(), 4) == 0) { files.push(f); }
        for f in files { if sys::access(sys::cstr(&f).as_ptr(), 4) == 0 { run_file(&mut sh, f); } }
        sh.status = 0;
    }
    if let Some(e) = sh.get_var(s::BASH_ENV).map(|s| s.to_vec()) { if !e.is_empty() && !noexec { if let Ok(f) = sh.expand_dq_text(&e) { if sys::access(sys::cstr(&f).as_ptr(), 4) == 0 { run_file(&mut sh, f); } } } }
    sh.o.noexec = noexec;
    if sh.uw != Uw::None { let c = sh.exit_code; sh.finish(c); }
    if command {
        let Some(c) = rest.first() else { sh.err("-c: option requires an argument"); sh.finish(2) };
        sh.cstring = true;
        *sh.var(intern(b"BASH_EXECUTION_STRING")) = Var { val: Val::Str(c.clone()), at: 0 };
        if let Some(n) = rest.get(1) { sh.arg0 = n.clone(); sh.name = n.clone(); sh.params = rest[2..].to_vec(); }
        sh.src = expand::rc_bytes(&sh.name);
        run_text(&mut sh, c.clone());
    } else if let (Some(f), false) = (rest.first(), stdin) {
        sh.arg0 = f.clone();
        sh.params = rest[1..].to_vec();
        let mut path = f.clone();
        if !f.contains(&b'/') && sys::do_stat(f, true).is_none() { if let Some(p) = sh.search(f, false) { path = p; } }
        if sys::is_dir(&path) { sh.errf(&[f, b": Is a directory"]); sh.finish(126); }
        let t = match sys::read_file(&path) { Ok(t) => t, Err(e) => { sh.errf(&[f, b": ", &sys::strerr(e)]); sh.finish(if e == sys::ENOENT { 127 } else { 126 }) } };
        let head = &t[..t.len().min(80)];
        if head[..sys::find_byte(head, b'\n').unwrap_or(head.len())].contains(&0) { sh.errf(&[f, b": cannot execute binary file"]); sh.finish(126); }
        sh.name = path.clone();
        sh.main_file = true;
        sh.src = path.into();
        run_text(&mut sh, t);
    } else {
        sh.params = rest.to_vec();
        sh.src = expand::rc_bytes(b"main");
        run_stdin(&mut sh);
    }
    let st = if sh.uw == Uw::Exit { sh.exit_code } else { sh.status };
    sh.finish(st)
}
fn run_file(sh: &mut Shell, f: B) { sh.sourced += 1; if let Ok(t) = sys::read_file(&f) { run_text_n(sh, t, false); } sh.sourced -= 1; if sh.uw == Uw::Return { sh.uw = Uw::None; } }
fn run_text(sh: &mut Shell, t: B) { run_text_n(sh, t, true) }
/// Top-level text: an aborted command only skips the rest of its line.
fn run_text_n(sh: &mut Shell, t: B, tail: bool) {
    let mut p = P::new(t);
    let me = sh as *mut Shell;
    let look = move |n: &[u8]| -> Option<B> { unsafe { (*me).slot(intern(n)).alias.clone() } };
    sh.evaldepth = 1;
    loop {
        let from = p.i;
        parse::POSIX.store(sh.o.posix, core::sync::atomic::Ordering::Relaxed);
        p.extglob = sh.so[so::extglob];
        p.alias = if sh.so[so::expand_aliases] { Some(&look) } else { None };
        match p.next() {
            Ok(None) => return,
            Ok(Some(c)) => {
                if sh.o.verbose { let _ = sys::write_all(2, &p.s[from.min(p.i)..p.i]); }
                if sh.o.noexec { continue; }
                sh.tail = tail && matches!(p.at_end(), Ok(true));
                sh.run(&c);
                sh.tail = false;
                if sh.uw == Uw::Discard { sh.uw = Uw::None; }
                if sh.uw != Uw::None { return; }
            }
            Err(e) => { sh.line = e.line; sh.err(&e.msg); sh.status = if e.code == 127 && !(sh.cstring && !sh.o.noexec) || sh.o.noexec { 2 } else { e.code }; if e.code != 1 || sh.o.noexec { return; } p.skip_line(); }
        }
    }
}
