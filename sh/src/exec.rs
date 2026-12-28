// The evaluator: simple and compound commands, pipelines, processes, redirections, traps and reports.
use crate::prelude::*;
use crate::ast::*;
use crate::parse::P;
use crate::pattern::Pat;
use crate::print;
use crate::shell::*;
use crate::sys;
use crate::vars::*;
use bare::{fs::Fd, proc::{self, ExecError, ShellExec}};
use alloc::rc::Rc;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub static PENDING: AtomicU64 = AtomicU64::new(0);
pub const T_ERR: usize = 65;
pub const T_DEBUG: usize = 66;
pub const T_RETURN: usize = 67;
const DEBUG_ON: u8 = 1 << (T_DEBUG - T_ERR);
pub extern "C" fn on_signal(sig: i32) { PENDING.fetch_or(1 << (sig as u64 & 63), Relaxed); }

/// One step of a redirection, with every word already expanded.
pub enum RA { Open(i32, B, i32), Both(B, i32), Dup(i32, i32), Move(i32, i32), Close(i32), Here(B, i32), Var(Assignee, Box<RA>) }
/// Builtins that treat their arguments, redirections or status in a special way.
pub const ODD: [&str; 11] = ["command", "builtin", "exec", "declare", "typeset", "local", "export", "readonly", "eval", "source", "."];
pub type Saved = Vec<(i32, i32)>;
/// A fully evaluated assignment value.
pub enum AV { S(B), A(Vec<(Option<Subscript>, bool, B)>) }
enum Proc { Pid(i32), Done(i32) }

impl Shell {
    // ---- failure bookkeeping ----
    fn is_answer(c: &Cmd) -> bool {
        match &c.kind {
            K::Arith(_) | K::Cond(_) => true,
            K::Simple(s) => {
                let Some(Arg::W(w)) = s.words.first() else { return false };
                let t = w.text();
                let b = t.rsplit(|&c| c == b'/').next().unwrap();
                match b {
                    b"grep" | b"egrep" | b"fgrep" | b"zgrep" | b"rg" | b"ugrep" | b"diff" | b"cmp" | b"test" | b"[" | b"let" | b"expr" | b"pgrep" | b"pkill" | b"pidof" | b"which" | b"type" | b"read" => true,
                    b"command" => matches!(s.words.get(1), Some(Arg::W(w)) if matches!(w.text(), b"-v" | b"-V")),
                    _ => false,
                }
            }
            _ => false,
        }
    }
    fn report(&mut self, c: &Cmd, st: i32, stage: Option<(usize, usize)>, whole: bool) {
        if !self.rep.on || st == 1 && Self::is_answer(c) { return; }
        let mut t = format!("exit {}", st).into_bytes();
        if let Some((i, n)) = stage { t.extend(format!(" in stage {} of {}", i, n).bytes()); }
        t.extend(b": ");
        t.extend(print::report_text(c));
        let i = match self.rep.list.iter().position(|e| e.0 == t) {
            Some(i) => { self.rep.list[i].1 += 1; i }
            None if self.rep.list.len() < 20 => { self.rep.list.push((t, 1)); self.rep.list.len() - 1 }
            None => { self.rep.more += 1; 20 }
        };
        if whole { self.rep.last = Some((i, st, self.seq)); }
    }
    pub fn write_reports(&mut self, exit: Option<i32>) {
        if !self.rep.on { return; }
        if let (Some(st), Some((i, s, q)), false) = (exit, self.rep.last, self.rep.keep) {
            if s == st && q == self.seq { if i < 20 { self.rep.list[i].1 -= 1; } else { self.rep.more -= 1; } }
        }
        let mut o = B::new();
        let stamp = self.rep.set[0] == b'+';
        let head = if stamp { format!("{} {} ", sys::now(0).sec, self.mypid) } else { String::new() };
        for (t, n) in self.rep.list.drain(..) {
            if n == 0 { continue; }
            o.extend(head.bytes());
            o.extend(b"[shell] ");
            o.extend(t);
            if n > 1 { o.extend(format!(" (x{})", n).bytes()); }
            o.push(b'\n');
        }
        if self.rep.more > 0 { o.extend(format!("{}[shell] {} more failures\n", head, self.rep.more).bytes()); }
        self.rep.more = 0;
        self.rep.last = None;
        if o.is_empty() { return; }
        if self.rep.fd >= 0 { let _ = sys::write_all(self.rep.fd, &o); return; }
        let fd = sys::open(&self.rep.set[stamp as usize..], sys::O_WRONLY | sys::O_CREAT | sys::O_APPEND | sys::O_CLOEXEC, 0o600);
        if fd >= 0 { let _ = sys::write_all(fd, &o); sys::close(fd); }
    }
    /// Records a finished command and applies ERR trap, report and errexit rules.
    fn done(&mut self, c: &Cmd, st: i32) -> i32 { self.pst.clear(); self.pst.push(st); self.finished(c, st, None, false) }
    fn finished(&mut self, c: &Cmd, st: i32, stage: Option<(usize, usize)>, passed: bool) -> i32 {
        self.status = st;
        if !passed { self.seq += 1; }
        if !self.out.is_empty() { self.age += 1; if self.age > 200 { self.flush(); } }
        if st != 0 && !self.noerr && self.uw == Uw::None {
            if !passed { self.report(c, st, stage, true); }
            // After a function, the trap still sees the command that failed inside it.
            if !self.in_trap && self.last_func.is_none() { self.cur_cmd = Some(c.clone()); }
            if self.traps[T_ERR].is_some() { self.run_trap(T_ERR); self.status = st; }
            if self.o.errexit && self.uw == Uw::None { self.uw = Uw::Exit; self.exit_code = st; }
        }
        st
    }
    pub fn in_func(&self) -> bool { self.frames.iter().any(|f| f.is_func) }

    // ---- traps ----
    pub fn run_trap(&mut self, n: usize) {
        // A trap never interrupts itself, and nothing but signals interrupts DEBUG.
        let bit = if n >= T_ERR { 1 << (n - T_ERR) } else { 0 };
        if self.trap_on & bit != 0 || n >= T_ERR && self.trap_on & DEBUG_ON != 0 { return; }
        let Some(t) = self.traps[n].clone() else { return };
        if t.is_empty() { return; }
        let (st, was, pst, line, ne) = (self.status, self.in_trap, self.pst.clone(), self.line, self.noerr);
        let uw = core::mem::replace(&mut self.uw, Uw::None);
        self.in_trap = n >= T_ERR;
        self.trap_on |= bit;
        self.run_src(t, line, false);
        self.trap_on &= !bit;
        self.trap_st = self.status;
        self.in_trap = was;
        self.noerr = ne;
        self.line = line;
        self.pst = pst;
        match self.uw { Uw::None | Uw::Discard => { self.uw = uw; self.status = st; } _ => {} }
    }
    pub fn run_pending(&mut self) {
        loop {
            let p = PENDING.swap(0, Relaxed);
            if p == 0 { return; }
            for i in 1..64 {
                if p >> i & 1 == 0 { continue; }
                if self.traps[i].is_some() { self.run_trap(i); }
                else if i != sys::SIGCHLD as usize && self.traps[0].is_some() {
                    self.status = 128 + i as i32;
                    self.run_exit_trap();
                    self.flush();
                    self.write_reports(None);
                    sys::set_signal(i as i32, sys::SIG_DFL);
                    { sys::kill(sys::getpid(), i as i32); sys::_exit(128 + i as i32); }
                }
            }
        }
    }
    fn run_exit_trap(&mut self) {
        if let Some(t) = self.traps[0].take() {
            if t.is_empty() { return; }
            self.uw = Uw::None;
            let st = self.status;
            self.run_src(t, 1, false);
            if self.uw == Uw::Exit { self.status = self.exit_code; } else { self.status = st; }
        }
    }
    /// Ends this process the way a shell does: EXIT trap, buffered output, reports.
    pub fn finish(&mut self, st: i32) -> ! {
        self.status = st;
        if !self.trap_show { self.run_exit_trap(); }
        self.sync_read();
        self.flush();
        let st = self.status & 255;
        self.write_reports(Some(st));
        sys::_exit(st)
    }

    // ---- running source text ----
    pub fn run_src(&mut self, src: B, line: u32, tail: bool) -> i32 {
        let mut p = P::new(src);
        p.base_line = line;
        self.evaldepth += 1;
        let mut any = false;
        loop {
            crate::parse::POSIX.store(self.o.posix, Relaxed);
            p.extglob = self.so[so::extglob];
            match p.next_in(self) {
                Ok(None) => break,
                Ok(Some(c)) => {
                    any = true;
                    if self.o.noexec { continue; }
                    if tail { self.tail = matches!(p.at_end(), Ok(true)); }
                    self.run(&c);
                    self.tail = false;
                    if self.uw != Uw::None { break; }
                }
                Err(e) => {
                    any = true;
                    self.line = e.line;
                    self.err(&e.msg);
                    self.status = e.code;
                    if e.code == 127 { self.exit_code = if self.cstring { 127 } else { 1 }; self.uw = Uw::Exit; }
                    break;
                }
            }
        }
        if !any { self.status = 0; }
        self.evaldepth -= 1;
        self.status
    }

    // ---- commands ----
    pub fn run(&mut self, c: &Cmd) -> i32 {
        let tail = core::mem::take(&mut self.tail);
        if PENDING.load(Relaxed) != 0 { self.run_pending(); if self.uw != Uw::None { return self.status; } }
        match &c.kind {
            K::Simple(s) => return self.simple(c, s, tail),
            K::Seq(v) => {
                let n = v.len();
                for (i, x) in v.iter().enumerate() {
                    self.tail = tail && i + 1 == n;
                    self.run(x);
                    if self.uw != Uw::None { break; }
                }
                return self.status;
            }
            K::And(b) | K::Or(b) => {
                let old = core::mem::replace(&mut self.noerr, true);
                let st = self.run(&b.0);
                self.noerr = old;
                if self.uw != Uw::None || (st == 0) != matches!(c.kind, K::And(_)) { return st; }
                self.tail = tail;
                return self.run(&b.1);
            }
            K::Not(x) => {
                let old = core::mem::replace(&mut self.noerr, true);
                let st = self.run(x);
                self.noerr = old;
                if self.uw == Uw::None { self.status = (st == 0) as i32; }
                return self.status;
            }
            K::Bg(x) => { self.background(x); self.status = 0; return 0; }
            K::Pipe(v) => return self.pipeline(c, v),
            K::Func(f) => {
                if f.name.iter().any(|c| b"$'\"`\\<>".contains(c)) { self.errf(&[b"`", &f.name, b"': not a valid identifier"]); return self.done(c, 1); }
                let y = intern(&f.name);
                if self.func(y).map_or(false, |f| f.ro) { self.errf(&[&f.name, b": readonly function"]); return self.done(c, 1); }
                if self.o.posix && crate::builtins::SPECIAL.contains(&&f.name[..]) { self.errf(&[b"`", &f.name, b"': is a special builtin"]); self.uw = Uw::Exit; self.exit_code = 2; return 2; }
                self.slash_func |= f.name.contains(&b'/');
                let src = self.cur_src();
                self.slot(y).func = Some(Rc::new(Func { def: f.clone(), src, export: false, trace: false, ro: false }));
                self.seq += 1;
                self.status = 0;
                return 0;
            }
            K::Nop => { self.status = 0; return 0; }
            K::Time(p, x) => { if let K::Subshell(_) = x.kind { self.timed = Some(c.clone()); } return self.time(*p, x); }
            K::Coproc(b) => return self.coproc(b),
            K::Subshell(l) => {
                self.line = c.line;
                let timed = self.timed.take();
                if tail && self.is_child && self.traps[0].is_none() {
                    // Already in a throwaway process: no need for another.
                    if !self.redirect_forever(&c.redirs) { self.finish(1); }
                    self.level += 1;
                    self.in_sub = true;
                    self.tail = true;
                    self.run(l);
                    self.end_child();
                }
                let pid = self.fork_child(false);
                if pid == 0 {
                    self.in_sub = true;
                    if !self.redirect_forever(&c.redirs) { self.finish(1); }
                    self.tail = true;
                    self.run(l);
                    self.end_child();
                }
                let st = self.wait_fg(pid, Some(c));
                return self.done(timed.as_ref().unwrap_or(c), st);
            }
            _ => {}
        }
        let np = self.psub_fds.len();
        let mut saved = Saved::new();
        if !c.redirs.is_empty() {
            self.line = c.line;
            let ok = match self.plan(&c.redirs) { Ok(p) => self.apply(&p, Some(&mut saved)).is_ok(), Err(_) => false };
            if !ok {
                self.undo(saved);
                self.close_psubs(np);
                if self.uw != Uw::None { return self.status; }
                return self.done(c, 1);
            }
        }
        let input = saved.iter().any(|s| s.0 == 0) as u32;
        self.stdin_set += input;
        let st = self.compound(c);
        self.stdin_set -= input;
        if !saved.is_empty() || !c.redirs.is_empty() { self.flush(); self.undo(saved); }
        self.close_psubs(np);
        match c.kind { K::Cond(_) | K::Arith(_) if self.uw == Uw::None => self.done(c, st), _ => st }
    }
    /// Ends a forked child after its body ran.
    fn end_child(&mut self) -> ! { let st = if self.uw == Uw::Exit { self.exit_code } else { self.status }; self.finish(st) }

    fn cond_run(&mut self, c: &Cmd) -> i32 {
        let old = core::mem::replace(&mut self.noerr, true);
        let st = self.run(c);
        self.noerr = old;
        st
    }
    /// After a loop body: true if the loop must stop.
    fn loop_stop(&mut self) -> bool {
        match self.uw {
            Uw::None => false,
            Uw::Break(n) => { self.uw = if n > 1 { Uw::Break(n - 1) } else { Uw::None }; true }
            Uw::Continue(n) => { if n > 1 { self.uw = Uw::Continue(n - 1); true } else { self.uw = Uw::None; false } }
            _ => true,
        }
    }
    /// Runs the DEBUG trap before a command. True if the command must be skipped (extdebug).
    fn debug_trap(&mut self, c: &Cmd) -> bool {
        if !(self.any_dbg && self.trap_on & DEBUG_ON == 0) { return false; }
        self.cur_cmd = Some(c.clone());
        self.trap_st = 0;
        self.run_trap(T_DEBUG);
        if self.trap_st == 0 || !self.so[so::extdebug] { return false; }
        if self.trap_st == 2 && (self.in_func() || self.sourced > 0) && self.uw == Uw::None { self.uw = Uw::Return; }
        true
    }
    /// The DEBUG trap for one part of a `for ((`.
    fn debug_arith(&mut self, c: &Cmd, a: &Arith) -> bool {
        let t = Rc::new(Command { kind: K::Arith(Box::new(Arith::new(if a.raw.is_empty() { b"1" } else { &a.raw }))), redirs: vec![], line: c.line });
        let r = self.debug_trap(&t);
        self.cur_cmd = Some(c.clone());
        r
    }
    fn compound(&mut self, c: &Cmd) -> i32 {
        if let K::Case(_) | K::Arith(_) | K::Cond(_) = c.kind { self.line = c.line; if self.debug_trap(c) || self.uw != Uw::None { return self.status; } }
        match &c.kind {
            K::Group(l) => { self.run(l); self.status }
            K::If(b) => {
                for (t, th) in &b.0 {
                    let st = self.cond_run(t);
                    if self.uw != Uw::None { return self.status; }
                    if st == 0 { return self.run(th); }
                }
                match &b.1 { Some(e) => self.run(e), None => { self.status = 0; 0 } }
            }
            K::While(until, b) => {
                let mut st = 0;
                self.loops += 1;
                loop {
                    let t = self.cond_run(&b.0);
                    if self.uw != Uw::None { if self.loop_stop() { break; } continue; }
                    if (t == 0) == *until { break; }
                    st = self.run(&b.1);
                    if self.uw != Uw::None && self.loop_stop() { st = self.status; break; }
                }
                self.loops -= 1;
                if self.uw == Uw::None { self.status = st; }
                self.status
            }
            K::For(b) => {
                self.line = c.line;
                if !crate::parse::is_name(b.0.name()) { self.errf(&[b"`", b.0.name(), b"': not a valid identifier"]); self.status = 1; if self.o.posix { self.uw = Uw::Exit; self.exit_code = 1; } return 1; }
                let items = match &b.1 { Some(w) => match self.expand_words(w) { Ok(v) => v, Err(_) => return self.status }, None => self.params.clone() };
                if b.3 { return self.select(b.0, &items, &b.2); }
                self.status = 0;
                self.loops += 1;
                for x in items {
                    if self.any_dbg && self.debug_trap(c) { if self.uw != Uw::None { break; } continue; }
                    if self.o.xtrace { let ws = match &b.1 { Some(w) => w.iter().map(|w| w.text().to_vec()).collect::<Vec<_>>().join(&b' '), None => b"\"$@\"".to_vec() }; self.trace(&[b"for ", b.0.name(), b" in ", &ws].concat()); }
                    // A nameref loop variable is pointed at each word in turn.
                    if self.at(b.0) & NAMEREF != 0 { self.var(b.0).val = Val::Str(x); }
                    else if self.set_var(b.0, x).is_err() { self.status = 1; if self.uw == Uw::None { self.uw = Uw::Discard; } break; }
                    self.run(&b.2);
                    if self.uw != Uw::None && self.loop_stop() { break; }
                }
                self.loops -= 1;
                self.status
            }
            K::ForArith(b) => {
                let ev = |me: &mut Shell, i: usize| -> Option<i64> {
                    me.line = c.line;
                    if me.any_dbg { me.debug_arith(c, &b.0[i]); if me.uw != Uw::None { return None; } }
                    if b.0[i].raw.is_empty() { return Some(1); }
                    match me.arith(&b.0[i]) { Ok(n) => Some(n), Err(m) => { if !m.is_empty() { me.err(&m); } me.status = 1; None } }
                };
                if ev(self, 0).is_none() { return self.status; }
                self.status = 0;
                let mut st = 0;
                self.loops += 1;
                loop {
                    match ev(self, 1) { Some(0) => break, None => { st = 1; break; } _ => {} }
                    st = self.run(&b.1);
                    if self.uw != Uw::None && self.loop_stop() { st = self.status; break; }
                    if PENDING.load(Relaxed) != 0 { self.run_pending(); if self.uw != Uw::None { break; } }
                    if ev(self, 2).is_none() { st = 1; break; }
                }
                self.loops -= 1;
                if self.uw == Uw::None { self.status = st; }
                self.status
            }
            K::Case(b) => {
                self.line = c.line;
                let Ok(v) = self.expand_str(&b.0) else { return self.status };
                if self.o.xtrace { self.trace(&[b"case ", b.0.text(), b" in"].concat()); }
                let mut po = self.po(false);
                po.nocase = self.so[so::nocasematch];
                self.status = 0;
                let mut i = 0;
                while i < b.1.len() {
                    let it = &b.1[i];
                    let mut hit = false;
                    for p in &it.pats {
                        hit = match &p.parts[..] {
                            [Part::Lit(l)] if p.fl & W_GLOB == 0 && !po.nocase => l[..] == v[..],
                            [Part::Lit(l)] if l[..] == b"*"[..] => true,
                            _ => { let Ok(p) = self.expand_pattern(p) else { return self.status }; Pat::new(&p, po).matches(&v) }
                        };
                        if hit { break; }
                    }
                    if !hit { i += 1; continue; }
                    loop {
                        self.run(&b.1[i].body);
                        if self.uw != Uw::None { return self.status; }
                        let t = b.1[i].term;
                        i += 1;
                        if t == 0 { return self.status; }
                        if t == 2 || i >= b.1.len() { break; }
                    }
                }
                self.status
            }
            K::Arith(a) => {
                self.line = c.line;
                if self.o.xtrace { self.trace(&[b"(( ", &a.raw[..], b" ))"].concat()); }
                match self.arith(a) { Ok(n) => (n == 0) as i32, Err(m) => { if !m.is_empty() { self.err(&m); } 1 } }
            }
            K::Cond(x) => {
                self.line = c.line;
                match self.cond(x) { Ok(b) => !b as i32, Err(n) => n }
            }
            _ => 0,
        }
    }
    fn select(&mut self, v: Sym, items: &[B], body: &Cmd) -> i32 {
        if items.is_empty() { return 0; }
        self.loops += 1;
        let mut show = true;
        loop {
            let mut m = B::new();
            if show { for (i, x) in items.iter().enumerate() { m.extend(format!("{}) ", i + 1).bytes()); m.extend(x); m.push(b'\n'); } }
            m.extend(self.get_var(s::PS3).map_or(b"#? ".to_vec(), |s| s.to_vec()));
            self.flush();
            let _ = sys::write_all(2, &m);
            if crate::builtins::read(self, &[b"read".to_vec(), b"-r".to_vec()]) != 0 { self.w(b"\n"); self.status = 1; break; }
            let r = self.get_str(s::REPLY);
            if r.is_empty() { show = true; continue; }
            show = false;
            let ch = crate::arith::atoi(&r).and_then(|n| items.get((n - 1) as usize)).cloned().unwrap_or_default();
            let _ = self.set_var(v, ch);
            self.run(body);
            if self.uw != Uw::None && self.loop_stop() { break; }
        }
        self.loops -= 1;
        self.status
    }
    fn time(&mut self, posix: bool, x: &Cmd) -> i32 {
        let ru = || {
            let (mut a, mut b) = (sys::Rusage::default(), sys::Rusage::default());
            sys::getrusage(0, &mut a);
            sys::getrusage(-1, &mut b);
            let f = |t: sys::Timeval| t.sec as f64 + t.usec as f64 / 1e6;
            (f(a.utime) + f(b.utime), f(a.stime) + f(b.stime))
        };
        let (t0, r0) = (sys::now(1), ru());
        let st = self.run(x);
        let (t1, r1) = (sys::now(1), ru());
        let v = [(t1.sec - t0.sec) as f64 + (t1.nsec - t0.nsec) as f64 / 1e9, r1.0 - r0.0, r1.1 - r0.1];
        let f = if posix { b"real %2R\nuser %2U\nsys %2S".to_vec() } else { self.get_var(s::TIMEFORMAT).map_or(b"\nreal\t%3lR\nuser\t%3lU\nsys\t%3lS".to_vec(), |s| s.to_vec()) };
        if f.is_empty() { return st; }
        let mut o = String::new();
        let mut it = f.iter().copied().peekable();
        while let Some(c) = it.next() {
            if c != b'%' { o.push(c as char); continue; }
            let (mut prec, mut long) = (3usize, false);
            while let Some(&d) = it.peek() { if d.is_ascii_digit() { prec = ((d - b'0') as usize).min(6); } else if d == b'l' { long = true; } else { break; } it.next(); }
            let x = match it.next() { Some(b'R') => v[0], Some(b'U') => v[1], Some(b'S') => v[2], Some(b'P') => { o.push_str(&format!("{:.2}", if v[0] > 0.0 { (v[1] + v[2]) / v[0] * 100.0 } else { 0.0 })); continue; } Some(c) => { o.push(c as char); continue; } None => { o.push('%'); break; } };
            if long { let m = (x / 60.0) as u64; o.push_str(&format!("{}m{:.*}s", m, prec, x - m as f64 * 60.0)); } else { o.push_str(&format!("{:.*}", prec, x)); }
        }
        o.push('\n');
        self.flush();
        let _ = sys::write_all(2, o.as_bytes());
        st
    }
    pub fn trace(&mut self, t: &[u8]) {
        if !self.o.xtrace { return; }
        let st = self.status;
        self.o.xtrace = false;
        let ps = match self.get_var(s::PS4) { Some(p) => p.to_vec(), None => b"+ ".to_vec() };
        let ps = if ps.iter().any(|c| matches!(c, b'$' | b'\\' | b'`')) { self.prompt(&ps) } else { ps };
        self.o.xtrace = true;
        self.status = st;
        let mut o = B::new();
        if let Some(&f) = ps.first() { for _ in 0..self.evaldepth.max(1) - 1 + self.level.min(8) * 0 { o.push(f); } }
        o.extend(ps);
        o.extend(t);
        o.push(b'\n');
        self.flush();
        let fd = self.get_var(s::BASH_XTRACEFD).and_then(crate::arith::atoi).unwrap_or(2) as i32;
        let _ = sys::write_all(fd, &o);
    }
    pub fn cur_src(&self) -> Rc<[u8]> { self.src.clone() }

    // ---- assignments ----
    /// `assoc`: the list goes to an associative array, whose bare words neither split nor glob.
    fn eval_aval(&mut self, v: &AVal, assoc: bool) -> Result<AV, ()> {
        Ok(match v {
            AVal::Word(w) => AV::S(self.expand_str(w)?),
            AVal::Array(es) => {
                let mut o = Vec::with_capacity(es.len());
                for e in es {
                    if assoc && e.key.is_none() { let x = self.expand_str(&e.val)?; o.push((None, false, x)); }
                    else if e.key.is_some() { let x = self.expand_str(&e.val)?; o.push((e.key.clone(), e.append, x)); }
                    else { for x in self.expand_words(core::slice::from_ref(&e.val))? { o.push((None, false, x)); } }
                }
                AV::A(o)
            }
        })
    }
    fn is_map(&self, a: &Assign) -> bool { matches!(a.val, AVal::Array(_)) && matches!(self.vars_val(self.deref(a.name)), Val::Map(_)) }
    pub fn store_array(&mut self, v: Sym, append: bool, items: Vec<(Option<Subscript>, bool, B)>) -> Result<(), ()> {
        if self.readonly(v) { return Err(()); }
        self.var(v).at &= !BARE;
        let at = self.at(v);
        if let Val::Map(_) = self.vars_val(v) {
            let keyed = items.first().map_or(false, |e| e.0.is_some());
            let mut stray = None;
            // Keys may read the old contents, so evaluate them all first.
            let mut kv = Vec::new();
            let mut it = items.into_iter();
            while let Some((k, a, x)) = it.next() {
                match k { Some(k) => { let k = self.key_word(&k)?; kv.push((k, a, x)); } None if keyed => { stray = Some(x); break; } None => { let val = it.next().map(|e| e.2).unwrap_or_default(); kv.push((x, false, val)); } }
            }
            if !append { self.var(v).val = Val::Map(Box::new(Map::new())); }
            for (k, a, x) in kv { if k.is_empty() { self.errf(&[v.name(), b": bad array subscript"]); return Err(()); } self.set_key(v, &k, x, a)?; }
            if let Some(x) = stray { self.errf(&[v.name(), b": '", &x, b"': must use subscript when assigning associative array"]); return self.discard(1); }
            return Ok(());
        }
        if at & (INT | LOWER | UPPER | CAPS) == 0 && items.iter().all(|e| e.0.is_none()) {
            if append { let a = self.arr(v); let mut n = a.next(); a.0.reserve(items.len()); for (_, _, x) in items { a.0.push((n, x)); n += 1; } }
            else { self.var(v).val = Val::Arr(Arr(items.into_iter().enumerate().map(|(i, e)| (i as i64, e.2)).collect())); }
        } else {
            if !append { self.var(v).val = Val::Arr(Arr::default()); } else { self.arr(v); }
            let mut n = self.arr(v).next();
            for (k, a, x) in items {
                if let Some(k) = k { n = self.index(&k)?; }
                self.set_idx(v, n, x, a)?;
                n += 1;
            }
        }
        if v.is_hooked() { self.hook(v); }
        Ok(())
    }
    pub fn assign_av(&mut self, name: Sym, sub: &Option<Subscript>, append: bool, av: AV) -> Result<(), ()> {
        match (sub, av) {
            (Some(sb), AV::A(_)) => { self.errf(&[name.name(), b"[", &sb.arith.raw, b"]: cannot assign list to array member"]); Err(()) }
            (None, AV::S(x)) => {
                if self.at(name) & NAMEREF == 0 || self.ref_sub(name).is_some() { return self.assign_var(name, x, append); }
                let t = self.deref(name);
                if t == name { if let Val::Unset = self.vars_val(name) {
                    let b = x.iter().position(|&c| c == b'[').filter(|_| x.ends_with(b"]")).unwrap_or(x.len());
                    if !crate::parse::is_name(&x[..b]) { self.errf(&[b"`", &x, b"': not a valid identifier"]); return Err(()); }
                    self.var(name).val = Val::Str(x);
                    return Ok(());
                } }
                self.assign_var(t, x, append)
            }
            (None, AV::A(v)) => { let n = self.deref(name); self.store_array(n, append, v) }
            (Some(sb), AV::S(x)) => {
                let n = self.deref(name);
                if n.is_dynamic() { self.refresh(n); }
                if let Val::Map(_) = self.vars_val(n) {
                    let k = self.key_word(sb)?;
                    if k.is_empty() { self.errf(&[n.name(), b"[]: bad array subscript"]); return Err(()); }
                    self.set_key(n, &k, x, append)
                } else if sb.arith.raw.is_empty() { self.errf(&[n.name(), b"[]: bad array subscript"]); Err(()) }
                else { let i = self.index(sb)?; self.set_idx(n, i, x, append) }
            }
        }
    }
    fn assign(&mut self, a: &Assign) -> Result<(), ()> {
        let av = self.eval_aval(&a.val, self.is_map(a))?;
        if self.o.xtrace {
            let u = self.utf8;
            let v = match &av { AV::S(x) => quote_if(x, u), AV::A(v) => [b"(", &v.iter().map(|e| quote_if(&e.2, u)).collect::<Vec<_>>().join(&b' ')[..], b")"].concat() };
            let v = if v == b"''" { B::new() } else { v };
            let k = a.sub.as_ref().map_or(B::new(), |s| [b"[", &s.arith.raw[..], b"]"].concat());
            self.trace(&[a.name.name(), &k, if a.append { b"+=" } else { b"=" }, &v].concat());
        }
        self.assign_av(a.name, &a.sub, a.append, av)
    }
    /// Sets command-prefix variables, returning what to restore.
    fn temp_env(&mut self, asg: &[Assign], old: &mut Vec<(Sym, Var)>) -> Result<(), ()> {
        for a in asg {
            let v = a.name;
            if self.at(v) & RO != 0 { self.readonly(v); continue; }
            let av = self.eval_aval(&a.val, false)?;
            self.ensure(v);
            let prev = self.vars[v.0 as usize].clone();
            if !a.append { self.vars[v.0 as usize] = Var { val: Val::Unset, at: EXPORT }; }
            old.push((v, prev));
            self.assign_av(v, &a.sub, a.append, av)?;
            self.vars[v.0 as usize].at |= EXPORT;
            self.env_dirty = true;
        }
        Ok(())
    }
    fn restore_env(&mut self, old: Vec<(Sym, Var)>) {
        for (v, o) in old.into_iter().rev() { self.vars[v.0 as usize] = o; self.env_dirty = true; if v.is_hooked() { self.hook(v); } }
    }

    // ---- simple commands ----
    fn expansion_failed(&mut self, c: &Cmd, np: usize) -> i32 {
        self.close_psubs(np);
        if self.uw != Uw::None { return self.status; }
        self.done(c, 1)
    }
    fn simple(&mut self, c: &Cmd, sc: &Simple, tail: bool) -> i32 {
        self.line = c.line;
        if self.any_dbg && (self.debug_trap(c) || self.uw != Uw::None) { return self.status; }
        if !self.in_trap { self.cur_cmd = Some(c.clone()); }
        if self.o.keyword && sc.words.iter().any(|w| matches!(w, Arg::W(w) if w.fl & W_ASSIGN != 0)) {
            // set -k: assignments count wherever they stand.
            let mut n = Simple { assigns: sc.assigns.clone(), words: vec![] };
            for w in &sc.words { match w { Arg::W(x) if x.fl & W_ASSIGN != 0 => match P::parse_assign(x.text(), self.so[so::extglob]) { Ok(Some(a)) => n.assigns.push(a), _ => n.words.push(w.clone()) }, _ => n.words.push(w.clone()) } }
            self.o.keyword = false;
            let c2 = Rc::new(Command { kind: K::Nop, redirs: c.redirs.clone(), line: c.line });
            let st = self.simple(&c2, &n, false);
            self.o.keyword = true;
            return st;
        }
        let np = self.psub_fds.len();
        if sc.words.is_empty() {
            self.sub_ran = false;
            for a in &sc.assigns {
                if self.assign(a).is_err() {
                    self.close_psubs(np);
                    if self.uw == Uw::None { self.uw = Uw::Discard; self.status = 1; }
                    // POSIX: a failed assignment ends the shell.
                    if self.o.posix && self.uw == Uw::Discard { self.uw = Uw::Exit; self.exit_code = 127; }
                    return self.status;
                }
            }
            let mut st = if self.sub_ran { self.status } else { 0 };
            if !c.redirs.is_empty() {
                let mut saved = Saved::new();
                match self.plan(&c.redirs) { Ok(p) => if self.apply(&p, Some(&mut saved)).is_err() { st = 1; }, Err(_) => { if self.uw != Uw::None { return self.status; } st = 1; } }
                self.undo(saved);
            }
            self.close_psubs(np);
            return self.done(c, st);
        }
        // Expand arguments; declaration arguments keep their structure.
        let mut sk = crate::expand::Sink::new(crate::expand::M::Split, self);
        let mut decl: Vec<(usize, &Assign, AV)> = Vec::new();
        for w in &sc.words {
            let r = match w {
                Arg::W(w) => self.expand_into(w, &mut sk),
                Arg::A(a, raw) => { let m = self.is_map(a) || sk.out.iter().any(|x| x.starts_with(b"-") && x.contains(&b'A')); self.eval_aval(&a.val, m) }.map(|av| { decl.push((sk.out.len(), a, av)); sk.out.push(raw.to_vec()); }),
            };
            if r.is_err() { return self.expansion_failed(c, np); }
        }
        let mut args = sk.out;
        if !args.is_empty() && c.redirs.is_empty() && sc.assigns.is_empty() && decl.is_empty() && !self.o.xtrace && !self.o.posix && !args[0].contains(&b'/') {
            // Most commands: a function or builtin with nothing else to set up.
            let (f, b) = match self.cmds.get(intern(&args[0]).0 as usize) { Some(s) if !s.odd => (s.func.clone(), s.builtin), _ => (None, None) };
            if let Some(f) = f { let st = self.call_with(f, &mut args, vec![], c); return self.leave(c, st, args, true, np); }
            if let Some(b) = b { let st = b(self, &args); if !self.may_defer() { self.flush(); } return self.leave(c, st, args, false, np); }
        }
        if args.is_empty() {
            self.sub_ran = false;
            let st = self.status;
            for a in &sc.assigns { if self.assign(a).is_err() { if self.uw == Uw::None { self.uw = Uw::Discard; self.status = 1; } return self.status; } }
            let had = sc.words.iter().any(|w| matches!(w, Arg::W(w) if w.parts.iter().any(|p| matches!(p, Part::Cmd(_)) || matches!(p, Part::DQ(d) if d.iter().any(|p| matches!(p, Part::Cmd(_)))))));
            let mut st = if had { st } else if self.sub_ran { self.status } else { 0 };
            if !c.redirs.is_empty() { let mut saved = Saved::new(); match self.plan(&c.redirs) { Ok(p) => if self.apply(&p, Some(&mut saved)).is_err() { st = 1; }, Err(_) => st = 1 } self.undo(saved); }
            self.close_psubs(np);
            return self.done(c, st);
        }
        if self.o.xtrace {
            let u = self.utf8;
            let mut t = B::new();
            for a in &sc.assigns { if let AVal::Word(w) = &a.val { if let Ok(v) = self.expand_str(w) { self.trace(&[a.name.name(), b"=", &quote_if(&v, u)].concat()); } } }
            for (i, a) in args.iter().enumerate() { if i > 0 { t.push(b' '); }
                match decl.iter().find(|d| d.0 == i) { Some((_, a, AV::S(x))) => { t.extend(a.name.name()); t.extend(if a.append { &b"+="[..] } else { b"=" }); t.extend(quote_if(x, u)); } _ => t.extend(quote_if(a, u)) } }
            self.trace(&t);
        }
        // `command` and `builtin` prefixes.
        let (mut nofunc, mut only_builtin) = (false, false);
        while args.len() > 1 && (args[0] == b"command" || args[0] == b"builtin") && !(args[0] == b"command" && self.func(intern(b"command")).is_some() && !nofunc) {
            let mut k = 1;
            if args[0] == b"command" && args[1] == b"-p" { k = 2; }
            if args.get(k).map_or(false, |a| a == b"--") { k += 1; }
            if k >= args.len() || k == 1 && args[k].first() == Some(&b'-') { break; }
            only_builtin |= args[0] == b"builtin";
            nofunc = true;
            args.drain(..k);
            for d in &mut decl { d.0 -= k; }
        }
        let y = if args[0].contains(&b'/') && !self.slash_func { None } else { Some(intern(&args[0])) };
        let by_command = nofunc;
        // POSIX finds special builtins before functions.
        if self.o.posix && crate::builtins::SPECIAL.contains(&&args[0][..]) { nofunc = true; }
        let f = match y { Some(y) if !nofunc => self.func(y).cloned(), _ => None };
        let b = match y { Some(y) if f.is_none() => self.cmds.get(y.0 as usize).and_then(|s| s.builtin), _ => None };
        if f.is_none() && b.is_none() {
            if only_builtin { self.errf(&[b"builtin: ", &args[0], b": not a shell builtin"]); return self.done(c, 1); }
            let st = self.external(c, &sc.assigns, &mut args, tail);
            self.close_psubs(np);
            self.set_last(args);
            if self.uw != Uw::None { return self.status; }
            return self.done(c, st);
        }
        // In-process command: redirect, run, restore.
        let plan = match self.plan(&c.redirs) { Ok(p) => p, Err(_) => return self.expansion_failed(c, np) };
        let is_exec = b.is_some() && args[0] == b"exec";
        let mut saved = Saved::new();
        // A lone output redirection of echo/printf needs no descriptor shuffling.
        let direct = match (&plan[..], b.is_some() && matches!(&args[0][..], b"echo" | b"printf")) {
            ([RA::Open(1, p, fl)], true) => { self.flush(); match self.open_file(p, *fl) { Ok(fd) => Some(fd), Err(_) => return self.expansion_failed(c, np) } }
            _ => None,
        };
        if let Some(fd) = direct { self.out_fd = fd; }
        else if !plan.is_empty() && self.apply(&plan, Some(&mut saved)).is_err() {
            self.undo(saved);
            self.close_psubs(np);
            return self.done(c, 1);
        }
        let mut old = Vec::new();
        let st;
        if self.temp_env(&sc.assigns, &mut old).is_err() {
            self.restore_env(old);
            if let Some(fd) = direct { self.out_fd = 1; sys::close(fd); }
            self.undo(saved);
            return self.expansion_failed(c, np);
        }
        let mut passes = false;
        if let Some(f) = f {
            passes = true;
            let input = saved.iter().any(|s| s.0 == 0) as u32;
            self.stdin_set += input;
            st = self.call_with(f, &mut args, old, c);
            self.stdin_set -= input;
        } else {
            let bf = b.unwrap();
            let decl_cmd = !decl.is_empty() || matches!(&args[0][..], b"declare" | b"typeset" | b"local" | b"export" | b"readonly");
            if is_exec {
                if args.len() == 1 { for (_, o) in saved.drain(..) { if o >= 0 { sys::close(o); } } self.psub_fds.truncate(np); st = 0; }
                else { st = self.exec_builtin(&args); if self.uw == Uw::None { self.undo(core::mem::take(&mut saved)); } }
            } else if decl_cmd {
                let shift = |s: &[u8], c: u8| s.first() == Some(&b'-') && s.contains(&c);
                if !old.is_empty() && matches!(&args[0][..], b"declare" | b"typeset" | b"local") && !args[1..].iter().any(|x| shift(x, b'p') || shift(x, b'f') || shift(x, b'F')) && (self.in_func() || args[1..].iter().any(|x| shift(x, b'x') || shift(x, b'r'))) {
                    let mut add = false;
                    for (k, a) in args.iter_mut().enumerate().skip(1) {
                        if decl.iter().any(|d| d.0 == k) { continue; }
                        let Some(p) = old.iter().position(|(v, _)| v.name() == &a[..]) else { continue };
                        let (v, prev) = old.remove(p);
                        let now = core::mem::replace(&mut self.vars[v.0 as usize], prev);
                        self.env_dirty = true;
                        if v.is_hooked() { self.hook(v); }
                        if let Val::Str(t) = now.val { a.push(b'='); a.extend(t); add = true; }
                    }
                    if add { args.insert(1, b"-x".to_vec()); for d in &mut decl { d.0 += 1; } }
                }
                st = crate::builtins::declare(self, &args, decl);
            } else {
                passes = !by_command && matches!(&args[0][..], b"eval" | b"source" | b".");
                st = bf(self, &args);
            }
            // POSIX: assignments before a special builtin last.
            if decl_cmd && !old.is_empty() && (matches!(&args[0][..], b"export" | b"readonly") || args[1..].iter().any(|x| x.starts_with(b"-") && x.contains(&b'x'))) { old.retain(|(v, _)| !args[1..].iter().any(|x| x == v.name())); }
            if !(self.o.posix && !by_command && !old.is_empty() && crate::builtins::SPECIAL.contains(&&args[0][..])) { self.restore_env(old); }
        }
        if direct.is_some() || !saved.is_empty() || !self.may_defer() { self.flush(); }
        if let Some(fd) = direct { self.out_fd = 1; sys::close(fd); }
        self.undo(saved);
        self.leave(c, st, args, passes, np)
    }
    /// Calls a function with `args`, name first, and leaves only the last one, for $_.
    fn call_with(&mut self, f: Rc<Func>, args: &mut Vec<B>, temp: Vec<(Sym, Var)>, c: &Cmd) -> i32 {
        let last = args.last().cloned();
        args.remove(0);
        let st = self.call(&f, core::mem::take(args), temp);
        args.extend(last);
        self.line = c.line;
        self.last_func = Some(f);
        if !self.may_defer() { self.flush(); }
        st
    }
    /// The end of an in-process command. `passes`: it may only be passing on a status already reported.
    fn leave(&mut self, c: &Cmd, mut st: i32, args: Vec<B>, passes: bool, np: usize) -> i32 {
        if self.out_err { self.out_err = false; if st == 0 { st = 1; } }
        self.close_psubs(np);
        self.set_last(args);
        if let (Uw::Break(_), true) = (self.uw, st != 0) { let u = core::mem::replace(&mut self.uw, Uw::None); self.done(c, st); if self.uw == Uw::None { self.uw = u; } return st; }
        if self.uw != Uw::None { self.status = if self.uw == Uw::Exit { self.exit_code } else { st }; return self.status; }
        if !passes { self.last_func = None; return self.done(c, st); }
        let passed = st != 0 && self.rep.last.map_or(false, |l| l.1 == st && l.2 == self.seq);
        if st == 0 || !passed { self.pst.clear(); self.pst.push(st); }
        let r = self.finished(c, st, None, passed);
        self.last_func = None;
        r
    }
    fn set_last(&mut self, mut args: Vec<B>) {
        if let Some(l) = args.pop() { let v = self.var(s::UNDERSCORE_); v.val = Val::Str(l); }
    }

    pub fn restore_dbg(&mut self, t: Option<B>) {
        if self.traps[T_DEBUG].is_none() { self.traps[T_DEBUG] = t; }
        self.any_dbg = self.traps[T_DEBUG].is_some();
    }
    /// Runs a function with `args` as its positional parameters.
    pub fn call(&mut self, f: &Rc<Func>, args: Vec<B>, temp: Vec<(Sym, Var)>) -> i32 {
        let here = 0u8;
        if self.stack0.saturating_sub(&here as *const u8 as usize) > 7 << 20 {
            self.errf(&[&f.def.name, b": maximum function nesting level exceeded"]);
            self.restore_env(temp);
            self.uw = Uw::Discard;
            self.status = 1;
            return 1;
        }
        if !matches!(self.vars[s::FUNCNEST.0 as usize].val, Val::Unset) {
            let max = self.get_var(s::FUNCNEST).and_then(crate::arith::atoi).unwrap_or(0);
            if max > 0 && self.frames.iter().filter(|f| f.is_func).count() as i64 >= max {
                self.errf(&[&f.def.name, b": maximum function nesting level exceeded"]);
                self.restore_env(temp);
                self.uw = Uw::Discard;
                self.status = 1;
                return 1;
            }
        }
        self.frames.push(Frame { saved: temp, func: f.def.name.clone(), line: self.line, src: f.src.clone(), is_func: true, opts: None });
        let params = core::mem::replace(&mut self.params, args);
        let loops = core::mem::replace(&mut self.loops, 0);
        let src = core::mem::replace(&mut self.src, f.src.clone());
        let goff = self.getopt_pos;
        let set = core::mem::replace(&mut self.params_set, false);
        self.tail = false;
        // DEBUG, RETURN and ERR traps fire only in the function that set them, unless traced.
        let dbg = if self.o.functrace || f.trace { None } else { self.any_dbg = false; self.traps[T_DEBUG].take() };
        let err = if self.o.errtrace { None } else { self.traps[T_ERR].take() };
        let outer = if self.o.functrace || f.trace { None } else { self.traps[T_RETURN].take() };
        if self.any_dbg { let t = Rc::new(Command { kind: K::Simple(Simple { assigns: vec![], words: core::iter::once(&*f.def.name).chain(&self.params).map(|a| Arg::W(crate::parse::lit_word(a))).collect() }), redirs: vec![], line: f.def.body.line }); self.line = t.line; self.debug_trap(&t); self.cur_cmd = None; }
        if self.uw == Uw::None { self.run(&f.def.body); }
        if self.uw == Uw::Return { self.uw = Uw::None; }
        if self.traps[T_RETURN].is_some() { self.line = f.def.body.line; self.run_trap(T_RETURN); }
        if self.traps[T_RETURN].is_none() { self.traps[T_RETURN] = outer; }
        if self.traps[T_ERR].is_none() { self.traps[T_ERR] = err; }
        self.restore_dbg(dbg);
        self.params = params;
        self.params_set = set;
        self.loops = loops;
        self.src = src;
        let opt = if self.frames.last().map_or(false, |f| f.saved.iter().any(|e| e.0 == s::OPTIND)) { Some(goff) } else { None };
        self.pop_frame();
        if let Some(n) = opt { self.getopt_pos = n; }
        self.status
    }

    // ---- external commands ----
    pub fn find_path(&mut self, name: &[u8]) -> Option<Rc<B>> {
        let y = intern(name);
        if let Some(h) = &mut self.slot(y).hash { h.1 = h.1.wrapping_add(1).max(1); return Some(h.0.clone()); }
        let p = self.search(name, true)?;
        let r = Rc::new(sys::cstr(&p));
        if self.o.hashall { self.slot(y).hash = Some((r.clone(), 1)); }
        Some(r)
    }
    /// Walks PATH. With `exec` false any existing file is accepted.
    pub fn search(&mut self, name: &[u8], exec: bool) -> Option<B> {
        let path = self.get_str(s::PATH);
        let mut fallback = None;
        for d in path.split(|&c| c == b':') {
            let mut p = if d.is_empty() { b".".to_vec() } else { d.to_vec() };
            if p.last() != Some(&b'/') { p.push(b'/'); }
            p.extend_from_slice(name);
            if let Some(st) = sys::do_stat(&p, true) {
                if st.mode & sys::S_IFMT == sys::S_IFDIR { continue; }
                if sys::faccessat(-100, &p, 1, 0x200) == 0 { return Some(p); }
                if fallback.is_none() { fallback = Some(p); }
            }
        }
        if exec && fallback.is_none() || !exec { None } else { fallback }
    }
    pub fn build_env(&mut self) {
        if !self.env_dirty { return; }
        self.env_dirty = false;
        self.env.clear();
        self.env.push(B::new());
        for i in 0..self.vars.len() {
            let mut v = &self.vars[i];
            // An unset local doesn't hide the exported value it shadows.
            if v.at & EXPORT == 0 && matches!(v.val, Val::Unset) && !self.frames.is_empty() {
                if let Some(o) = self.frames.iter().rev().flat_map(|f| f.saved.iter()).find(|e| e.0 .0 as usize == i && e.1.at & EXPORT != 0) { v = &o.1; }
            }
            if v.at & EXPORT == 0 || i == s::UNDERSCORE_.0 as usize { continue; }
            if let Val::Str(x) = &v.val {
                let n = Sym(i as u32).name();
                let mut e = B::with_capacity(n.len() + x.len() + 2);
                e.extend_from_slice(n);
                e.push(b'=');
                e.extend_from_slice(x);
                e.push(0);
                self.env.push(e);
            }
        }
        for i in 0..self.cmds.len() {
            if let Some(f) = &self.cmds[i].func { if f.export && !f.def.name.iter().any(|c| matches!(c, b'=' | b'/')) {
                let t = print::function(&f.def);
                let n = &f.def.name;
                self.env.push([b"BASH_FUNC_", &n[..], b"%%=() { ", &t[n.len() + 8..], b"\0"].concat());
            } }
        }
    }
    fn external(&mut self, c: &Cmd, asg: &[Assign], args: &mut Vec<B>, tail: bool) -> i32 {
        let plan = match self.plan(&c.redirs) { Ok(p) => p, Err(_) => return if self.uw != Uw::None { self.status } else { 1 } };
        let mut old = Vec::new();
        if self.temp_env(asg, &mut old).is_err() { self.restore_env(old); if self.uw == Uw::None { self.status = 1; } return 1; }
        let path = match self.resolve(&args[0]) {
            Some(p) => p,
            None => {
                self.restore_env(old);
                let mut saved = Saved::new();
                if self.apply(&plan, Some(&mut saved)).is_err() { self.undo(saved); return 1; }
                let h = intern(b"command_not_found_handle");
                let st = if let Some(f) = self.func(h).cloned() {
                    let pid = self.fork_child(false);
                    if pid == 0 { self.call(&f, core::mem::take(args), vec![]); self.end_child(); }
                    self.wait_fg(pid, None)
                } else { self.errf(&[&args[0], b": command not found"]); 127 };
                self.undo(saved);
                return st;
            }
        };
        if tail && self.traps.iter().all(|t| t.is_none()) && self.can_exec() {
            if self.apply(&plan, None).is_err() { return 1; }
            self.exec_now(&path, args, false);
        }
        let pid = self.spawn(&path, args, &plan, &[], false);
        if !old.is_empty() { self.restore_env(old); }
        if pid < 0 { return 126; }
        let st = self.wait_fg(pid, Some(c));
        if st == 127 && !args[0].contains(&b'/') { let y = intern(&args[0]); self.slot(y).hash = None; }
        st
    }
    fn can_exec(&self) -> bool { !self.frames.iter().any(|f| f.is_func) }
    pub fn resolve(&mut self, name: &[u8]) -> Option<Rc<B>> {
        if name.contains(&b'/') { return Some(Rc::new(sys::cstr(name))); }
        if name.is_empty() { return None; }
        self.find_path(name)
    }
    /// Replaces the process. Only returns (by exiting) on failure.
    pub fn exec_now(&mut self, path: &[u8], args: &[B], login: bool) -> ! {
        self.sync_read();
        self.flush();
        self.write_reports(None);
        self.build_env();
        self.env[0] = [b"_=", path].concat();
        let mut words;
        let args = if login {
            words = args.to_vec();
            words[0].insert(0, b'-');
            &words
        } else { args };
        let e = ExecError::Program(ShellExec::new(path, args, &self.env).run());
        self.exec_error(path, e);
        sys::_exit(e.status())
    }
    fn exec_error(&mut self, path: &[u8], err: ExecError) {
        let name = path.strip_suffix(&[0]).unwrap_or(path);
        match err {
            ExecError::Redirect(e) => self.errf(&[name, b": ", &sys::strerr(e)]),
            ExecError::Program(sys::ENOEXEC) => self.errf(&[name, b": cannot execute binary file: Exec format error"]),
            ExecError::Program(_) if sys::is_dir(name) => self.errf(&[name, b": Is a directory"]),
            ExecError::Program(e) => self.errf(&[name, b": ", &sys::strerr(e)]),
        }
    }
    fn spawn(&mut self, path: &[u8], args: &[B], plan: &[RA], pre: &[(i32, i32)], bg: bool) -> i32 {
        // The suspended parent must never lend a mutable shell to a child.
        let open = match plan {
            [] => None,
            [RA::Open(to @ (0 | 1), p, flags)] if flags & sys::O_EXCL == 0 &&
                !p.starts_with(b"/dev/tcp/") && !p.starts_with(b"/dev/udp/") &&
                (pre.is_empty() && !bg || !sys::do_stat(p, true).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFIFO)) =>
                Some((*to, p.as_slice(), *flags)),
            _ => {
                let pid = self.fork_child(bg);
                if pid != 0 { return pid; }
                for &(a, b) in pre { if proc::redirect(a, b).is_err() { sys::_exit(1); } }
                if bg { self.background_io(false); }
                if self.apply(plan, None).is_err() { sys::_exit(1); }
                self.exec_now(path, args, false);
            }
        };
        self.sync_read();
        self.flush();
        self.build_env();
        self.env[0] = [b"_=", path].concat();
        match ShellExec::new(path, args, &self.env).spawn(pre, open, bg) {
            Ok((pid, error)) => {
                if let Some(e) = error {
                    let file = if matches!(e, ExecError::Redirect(_)) { open.map_or(path, |o| o.1) } else { path };
                    self.exec_error(file, e);
                }
                pid
            }
            Err(e) => { self.errf(&[b"fork: ", &sys::strerr(e)]); -1 }
        }
    }
    fn exec_builtin(&mut self, args: &[B]) -> i32 {
        let (mut i, mut login, mut clean, mut name) = (1, false, false, None);
        while i < args.len() && args[i].first() == Some(&b'-') && args[i].len() > 1 {
            match &args[i][..] { b"--" => { i += 1; break; } b"-l" => login = true, b"-c" => clean = true, b"-a" => { i += 1; name = args.get(i).cloned(); } _ => { self.errf(&[b"exec: ", &args[i], b": invalid option"]); return 2; } }
            i += 1;
        }
        if i >= args.len() { return 0; }
        let mut a = args[i..].to_vec();
        let fail = |me: &mut Shell, st: i32| { if !me.so[so::execfail] { me.uw = Uw::Exit; me.exit_code = st; } me.status = st; st };
        let Some(p) = self.resolve(&a[0]) else { self.errf(&[b"exec: ", &a[0], b": not found"]); return fail(self, 127); };
        let plain = &p[..p.len() - 1];
        if sys::access(&p, 1) != 0 || sys::is_dir(plain) { let e = sys::strerr(sys::errno()); let ne = sys::do_stat(plain, true).is_none(); self.errf(&[b"exec: ", plain, b": ", &e]); return fail(self, if ne { 127 } else { 126 }); }
        if let Some(n) = name { a[0] = n; }
        if clean { for v in &mut self.vars { v.at &= !EXPORT; } self.env_dirty = true; }
        // If that's another shell, as when an agent loads a profile first, it reports in our place.
        if self.rep.on && !self.is_child { *self.var(intern(b"SHELL_REPORT")) = Var { val: Val::Str(self.rep.set.clone()), at: EXPORT }; self.env_dirty = true; }
        self.restore_signals();
        self.exec_now(&p, &a, login)
    }
    fn restore_signals(&mut self) { for i in 1..65 { if self.traps[i].as_ref().map_or(false, |t| !t.is_empty()) { sys::set_signal(i as i32, sys::SIG_DFL); } } }

    // ---- processes ----
    /// Forks a subshell. In the child, resets everything a subshell must not inherit.
    pub fn fork_child(&mut self, bg: bool) -> i32 {
        self.sync_read();
        self.flush();
        // agentsh is single-threaded. This path executes arbitrary shell code.
        #[expect(unsafe_code, reason = "fork isolates mutable subshell state and blocking redirects")]
        let pid = unsafe { sys::fork() };
        if pid < 0 { let e = sys::strerr(sys::errno()); self.errf(&[b"fork: ", &e]); return pid; }
        if pid == 0 {
            self.is_child = true;
            self.mypid = sys::getpid();
            self.level += 1;
            if !self.jobs.is_empty() { self.old_jobs = core::mem::take(&mut self.jobs); }
            self.rep.list.clear();
            self.rep.more = 0;
            self.rep.last = None;
            self.rep.keep = false;
            self.psub_fds.clear();
            self.tail = false;
            if bg { self.shared = true; }
            self.restore_signals();
            PENDING.store(0, Relaxed);
            if self.traps[0].is_some() { for s in [1, 2, 15] { if self.traps[s].is_none() { sys::set_signal(s as i32, sys::SIG_DFL); } } }
            // Trap texts stay visible to a bare `trap` until the child sets its own.
            self.trap_show = self.traps.iter().any(|t| t.is_some());
            if self.trap_show { self.shown = core::mem::take(&mut self.traps); self.traps = vec![None; 68];
                for i in 1..65 { if self.shown[i].as_ref().map_or(false, |t| t.is_empty()) { self.traps[i] = Some(B::new()); } }
                if self.o.errtrace { self.traps[T_ERR] = self.shown[T_ERR].clone(); }
                if self.o.functrace { self.traps[T_DEBUG] = self.shown[T_DEBUG].clone(); self.traps[T_RETURN] = self.shown[T_RETURN].clone(); }
                self.any_dbg = self.traps[T_DEBUG].is_some();
                self.trap_show = false;
            }
            if self.seed != 0 { self.seed ^= self.mypid as u32; }
        }
        pid
    }
    pub fn decode_status(st: i32) -> i32 { if st & 127 == 0 { st >> 8 & 255 } else { 128 + (st & 127) } }
    /// Waits for one child; signal traps that arrive meanwhile run afterwards.
    pub fn wait_pid(&mut self, pid: i32) -> i32 {
        let mut st = 0;
        loop {
            let r = sys::waitpid(pid, &mut st, 0);
            if r == pid { return st; }
            if sys::errno() == sys::EINTR { if PENDING.load(Relaxed) & !(1 << sys::SIGCHLD) != 0 && self.traps[0].is_some() && self.traps.iter().skip(1).take(64).all(|t| t.is_none()) { self.run_pending(); } continue; }
            return self.take_job_status(pid).unwrap_or(127) << 8;
        }
    }
    fn wait_fg(&mut self, pid: i32, c: Option<&Cmd>) -> i32 {
        if pid < 0 { return 128; }
        let st = self.wait_pid(pid);
        self.signal_note(st, pid, c);
        let st = Self::decode_status(st);
        if PENDING.load(Relaxed) != 0 { self.status = st; self.run_pending(); }
        st
    }
    pub fn signal_note(&mut self, st: i32, pid: i32, c: Option<&Cmd>) {
        let sig = st & 127;
        if sig == 0 || sig == sys::SIGINT || sig == sys::SIGPIPE { return; }
        let t = c.map_or(B::new(), print::cmd_line);
        let m = format!("{} {}{}", pid, crate::builtins::sig_desc(sig), if st & 128 != 0 { " (core dumped)" } else { "" });
        self.errf(&[m.as_bytes(), b"  ", &t]);
    }
    fn take_job_status(&mut self, pid: i32) -> Option<i32> { self.jobs.iter().flat_map(|j| j.pids.iter()).find(|p| p.0 == pid).and_then(|p| p.1) }

    /// True if a pipeline stage or substitution can be started straight from this process.
    fn fast_ok(&mut self, c: &Cmd, builtin: bool) -> bool {
        let K::Simple(sc) = &c.kind else { return false };
        if !sc.assigns.is_empty() || self.o.nounset || self.o.xtrace || self.any_dbg || self.so[so::failglob] { return false; }
        let Some(Arg::W(w)) = sc.words.first() else { return false };
        let name: &[u8] = match &w.parts[..] { [Part::Lit(l)] if w.fl & (W_GLOB | W_BRACE) == 0 => l, _ => return false };
        for a in &sc.words { if !matches!(a, Arg::W(w) if w.fl & W_PURE != 0) { return false; } }
        if !name.contains(&b'/') {
            let y = intern(name);
            let sl = self.slot(y);
            if sl.func.is_some() || sl.builtin.is_some() != builtin { return false; }
            if builtin {
                return c.redirs.is_empty() && match name {
                    b"echo" | b"pwd" | b"type" => true,
                    b"printf" => !matches!(sc.words.get(1), Some(Arg::W(w)) if !matches!(&w.parts[..], [Part::Quoted(_)] | [Part::DQ(_)] | [Part::Lit(_)]) || w.text() == b"-v"),
                    b"command" => matches!(sc.words.get(1), Some(Arg::W(w)) if matches!(w.text(), b"-v" | b"-V")),
                    _ => false,
                };
            }
            let cold = self.slot(y).hash.is_none();
            if self.find_path(name).is_none() { return false; }
            // A real shell would have remembered this path only in the child.
            if cold { if let Some(h) = &mut self.slot(y).hash { h.1 = u32::MAX; } }
        } else if builtin { return false; }
        c.redirs.iter().all(|r| !matches!(r.fd, RFd::Var(_)) && r.word.fl & W_PURE != 0 && r.here.as_ref().map_or(true, |h| h.quoted || !h.raw.borrow().iter().any(|c| matches!(c, b'$' | b'`'))))
    }
    /// Runs a side-effect-free builtin with its output captured.
    fn capture_builtin(&mut self, c: &Cmd) -> (i32, B) {
        let K::Simple(sc) = &c.kind else { unreachable!() };
        let old = core::mem::take(&mut self.out);
        let cap = core::mem::replace(&mut self.capture, true);
        let mut sk = crate::expand::Sink::new(crate::expand::M::Split, self);
        for a in &sc.words { if let Arg::W(w) = a { let _ = self.expand_into(w, &mut sk); } }
        let f = self.cmds[intern(&sk.out[0]).0 as usize].builtin.unwrap();
        let st = f(self, &sk.out);
        self.capture = cap;
        (st, core::mem::replace(&mut self.out, old))
    }
    fn fast_spawn(&mut self, c: &Cmd, pre: &[(i32, i32)], bg: bool) -> i32 {
        let K::Simple(sc) = &c.kind else { unreachable!() };
        let mut sk = crate::expand::Sink::new(crate::expand::M::Split, self);
        for a in &sc.words { if let Arg::W(w) = a { let _ = self.expand_into(w, &mut sk); } }
        self.line = c.line;
        let known = if sk.out[0].contains(&b'/') { None } else { self.slot(intern(&sk.out[0])).hash.as_ref().map(|h| h.0.clone()) };
        let Some(p) = known.or_else(|| self.resolve(&sk.out[0])) else { return -1 };
        let Ok(plan) = self.plan(&c.redirs) else { return -1 };
        let pid = self.spawn(&p, &sk.out, &plan, pre, bg);
        pid
    }
    /// Starts every stage of a pipeline. `out` replaces the last stage's stdout.
    fn launch(&mut self, v: &[Cmd], bg: bool, out: Option<i32>, lastpipe: bool) -> (Vec<Proc>, i32) {
        let n = v.len();
        let mut r = Vec::with_capacity(n);
        let mut input = -1;
        self.flush();
        for (i, c) in v.iter().enumerate() {
            let last = i + 1 == n;
            if last && lastpipe { return (r, input); }
            let (rd, wr) = if last { (-1, out.unwrap_or(-1)) } else { match sys::pipe() { Some(p) => p, None => { self.err("pipe error"); break; } } };
            if i == 0 && !last && !bg && self.fast_ok(c, true) {
                let (st, o) = self.capture_builtin(c);
                if o.len() <= 4096 || o.len() <= sys::fcntl(wr, 1032, 0).max(0) as usize {
                    let _ = sys::write_all(wr, &o);
                    r.push(Proc::Done(st));
                } else {
                    let pid = self.fork_child(false);
                    if pid == 0 { sys::close(rd); self.rep.on = false; let _ = sys::write_all(wr, &o); sys::_exit(st) }
                    r.push(Proc::Pid(pid));
                }
            } else {
                let mut pre = [(0, 0); 2];
                let mut k = 0;
                if input >= 0 { pre[k] = (input, 0); k += 1; }
                if wr >= 0 { pre[k] = (wr, 1); k += 1; }
                let pid = if self.fast_ok(c, false) { if bg && i == 0 && self.stdin_set == 0 { let nul = Self::devnull(); let mut p2 = vec![(nul, 0)]; p2.extend(&pre[..k]); let p = self.fast_spawn(c, &p2, true); sys::close(nul); p } else { self.fast_spawn(c, &pre[..k], bg) } } else {
                    let pid = self.fork_child(bg);
                    if pid == 0 {
                        for &(a, b) in &pre[..k] { if self.redirect(a, b).is_err() { sys::_exit(1); } sys::close(a); }
                        if rd >= 0 { sys::close(rd); }
                        if input >= 0 { self.stdin_set += 1; }
                        self.defer = 0;
                        self.loops = 0;
                        if bg { self.background_io(i == 0); }
                        self.tail = true;
                        if let K::Subshell(_) | K::Simple(_) = c.kind { self.level -= 1; }
                        self.run(c);
                        self.end_child();
                    }
                    pid
                };
                r.push(if pid < 0 { Proc::Done(1) } else { Proc::Pid(pid) });
            }
            if input >= 0 { sys::close(input); } if wr >= 0 && !last { sys::close(wr); }
            input = rd;
        }
        (r, -1)
    }
    fn devnull() -> i32 { sys::high(sys::open(b"/dev/null\0", sys::O_RDONLY | sys::O_CLOEXEC, 0)) }
    fn background_io(&mut self, stdin: bool) {
        self.bg_ign = true;
        sys::set_signal(sys::SIGINT, sys::SIG_IGN);
        sys::set_signal(sys::SIGQUIT, sys::SIG_IGN);
        if stdin && self.stdin_set == 0 { let n = Self::devnull(); if self.redirect(n, 0).is_err() { sys::_exit(1); } sys::close(n); }
    }
    fn collect(&mut self, procs: Vec<Proc>, v: &[Cmd]) -> Vec<i32> {
        let mut r = Vec::with_capacity(procs.len());
        let n = procs.len();
        for (i, p) in procs.into_iter().enumerate() {
            r.push(match p { Proc::Done(s) => s, Proc::Pid(p) => { let st = self.wait_pid(p); if i + 1 == n { self.signal_note(st, p, v.get(i)); } Self::decode_status(st) } });
        }
        if PENDING.load(Relaxed) != 0 { self.run_pending(); }
        r
    }
    /// Reports stages, sets PIPESTATUS, and returns the pipeline's status.
    fn pipe_status(&mut self, v: &[Cmd], sts: Vec<i32>) -> i32 {
        let n = v.len();
        for (i, &s) in sts.iter().enumerate() { if i + 1 < n && s != 0 && s != 141 { self.report(&v[i], s, Some((i + 1, n)), false); } }
        let mut st = *sts.last().unwrap_or(&1);
        if self.o.pipefail && st == 0 { st = sts.iter().rev().copied().find(|&s| s != 0).unwrap_or(0); }
        self.pst = sts;
        st
    }
    fn pipeline(&mut self, c: &Cmd, v: &[Cmd]) -> i32 {
        let lp = self.so[so::lastpipe] && !self.o.monitor;
        if self.any_dbg { for x in v { if let K::Simple(_) = x.kind { self.debug_trap(x); } } }
        let ne = self.noerr;
        let (procs, input) = self.launch(v, false, None, lp);
        self.noerr = ne;
        let mut sts;
        if lp {
            self.sync_read();
            let mut saved = Saved::new();
            let ready = self.save_fd(0, &mut Some(&mut saved)).is_ok() && self.redirect(input, 0).is_ok();
            sys::close(input);
            self.stdin_set += 1;
            let st = if ready { self.run(v.last().unwrap()) } else { 1 };
            self.sync_read();
            self.stdin_set -= 1;
            self.undo(saved);
            sts = self.collect(procs, v);
            sts.push(st);
            if self.uw != Uw::None { return self.status; }
        } else { sts = self.collect(procs, v); }
        let own = *sts.last().unwrap_or(&1);
        let st = self.pipe_status(v, sts);
        // With pipefail the culprit stage has been reported already.
        if own == 0 && st != 0 { return self.finished(c, st, None, true); }
        self.finished(v.last().unwrap(), st, Some((v.len(), v.len())), false)
    }
    fn background(&mut self, x: &Cmd) {
        self.reap();
        let pids: Vec<i32> = if let K::Pipe(v) = &x.kind {
            self.launch(v, true, None, false).0.into_iter().map(|p| match p { Proc::Pid(p) => p, _ => -1 }).collect()
        } else if self.fast_ok(x, false) {
            if self.stdin_set > 0 { vec![self.fast_spawn(x, &[], true)] } else {
                let nul = Self::devnull();
                let p = self.fast_spawn(x, &[(nul, 0)], true);
                sys::close(nul);
                vec![p]
            }
        } else {
            let pid = self.fork_child(true);
            if pid == 0 {
                self.background_io(true);
                self.loops = 0;
                self.noerr = false;
                self.tail = true;
                self.defer = 0;
                if let K::Subshell(_) | K::Simple(_) = x.kind { self.level -= 1; }
                self.run(x);
                self.end_child();
            }
            vec![pid]
        };
        self.shared = true;
        self.last_bg = *pids.last().unwrap();
        self.add_job(pids, x.clone(), false);
    }
    pub fn add_job(&mut self, pids: Vec<i32>, cmd: Cmd, hidden: bool) {
        if self.jobs.len() > 1000 { let n = self.jobs.len() - 500; let mut k = 0; self.jobs.retain(|j| { k += 1; k > n || !j.done() }); }
        let id = self.jobs.iter().filter(|j| !j.hidden).map(|j| j.id).max().unwrap_or(0) + !hidden as u32;
        self.jobs.push(Job { id, pids: pids.into_iter().map(|p| (p, if p < 0 { Some(1) } else { None })).collect(), cmd, hidden });
    }
    pub fn note_exit(&mut self, pid: i32, st: i32) {
        if let Some((p, r, w, n)) = self.coproc { if p == pid {
            self.coproc = None;
            sys::close(r); sys::close(w);
            self.unset_var(n);
            self.unset_var(intern(&[n.name(), b"_PID"].concat()));
        } }
        for j in &mut self.jobs { for p in &mut j.pids { if p.0 == pid && p.1.is_none() { p.1 = Some(st); return; } } }
    }
    /// Collects finished background children without blocking.
    pub fn reap(&mut self) {
        if self.jobs.iter().all(|j| j.done()) { return; }
        loop {
            let mut st = 0;
            let p = sys::waitpid(-1, &mut st, 1);
            if p <= 0 { return; }
            self.note_exit(p, Self::decode_status(st));
        }
    }
    fn coproc(&mut self, b: &Rc<(B, Cmd)>) -> i32 {
        let Some((r1, w1)) = sys::pipe() else { return 1 };
        let Some((r2, w2)) = sys::pipe() else { sys::close(r1); sys::close(w1); return 1 };
        let pid = self.fork_child(true);
        if pid == 0 {
            if self.redirect(r1, 0).is_err() || self.redirect(w2, 1).is_err() { sys::_exit(1); }
            for f in [r1, w1, r2, w2] { sys::close(f); }
            self.defer = 0;
            self.noerr = true;
            self.tail = true;
            self.run(&b.1);
            self.end_child();
        }
        // User-visible descriptors sit at 63 and below, like process substitution.
        sys::close(r1); sys::close(w2);
        if pid < 0 { sys::close(r2); sys::close(w1); return 1; }
        // bash holds all four ends when it picks these, so the numbers come out as the 1st and 4th free ones.
        let free: Vec<i32> = Self::visible_fds().filter(|&n| sys::fcntl(n, sys::F_GETFD, 0) < 0).take(4).collect();
        let put = |fd: i32, k: usize| match free.get(k) {
            Some(&n) if sys::dup2(fd, n) >= 0 => { sys::fcntl(n, sys::F_SETFD, 1); sys::close(fd); n }
            _ => Self::to_free_fd(fd, true),
        };
        let (r, w) = (put(r2, 0), put(w1, 3));
        self.shared = true;
        self.last_bg = pid;
        let n = intern(&b.0);
        self.var(n).val = Val::Arr(Arr::from_list(vec![crate::arith::itoa(r as i64), crate::arith::itoa(w as i64)]));
        let _ = self.set_var(intern(&[&b.0[..], b"_PID"].concat()), crate::arith::itoa(pid as i64));
        self.coproc = Some((pid, r, w, n));
        self.add_job(vec![pid], b.1.clone(), false);
        self.status = 0;
        0
    }
    fn visible_fds() -> impl Iterator<Item = i32> {
        (10..sys::limit(7).unwrap_or(64).min(64) as i32).rev()
    }
    /// Moves an internal descriptor to the highest free slot at or below 63.
    fn to_free_fd(fd: i32, cloexec: bool) -> i32 {
        for n in Self::visible_fds() {
            if sys::fcntl(n, sys::F_GETFD, 0) < 0 && sys::dup2(fd, n) >= 0 { if cloexec { sys::fcntl(n, sys::F_SETFD, 1); } sys::close(fd); return n; }
        }
        sys::fcntl(fd, sys::F_SETFD, cloexec as i32);
        fd
    }
    pub fn close_psubs(&mut self, keep: usize) { while self.psub_fds.len() > keep { let f = self.psub_fds.pop().unwrap(); sys::close(f); } }
    pub fn procsub(&mut self, b: &Rc<(bool, Cmd)>) -> Result<B, ()> {
        let (r, w) = sys::pipe().ok_or(())?;
        let (mine, theirs, tfd) = if b.0 { (w, r, 0) } else { (r, w, 1) };
        let pid = self.fork_child(true);
        if pid == 0 {
            if self.redirect(theirs, tfd).is_err() { sys::_exit(1); } sys::close(theirs); sys::close(mine);
            self.defer = 0;
            self.loops = 0;
            self.noerr = false;
            self.rep.keep = true;
            self.tail = true;
            self.run(&b.1);
            self.end_child();
        }
        sys::close(theirs);
        let fd = Self::to_free_fd(mine, false);
        self.psub_fds.push(fd);
        self.shared = true;
        self.last_bg = pid;
        self.add_job(vec![pid], Rc::new(Command { kind: K::Nop, redirs: vec![], line: 0 }), true);
        Ok(format!("/dev/fd/{}", fd).into_bytes())
    }
    pub fn cmdsub(&mut self, cs: &CmdSub) -> Result<B, ()> {
        if cs.body.get().is_none() {
            let mut p = P::new(cs.backtick.as_ref().unwrap().to_vec());
            p.base_line = cs.line;
            p.extglob = self.so[so::extglob];
            let mut v = Vec::new();
            loop {
                match p.next_in(self) { Ok(Some(c)) => v.push(c), Ok(None) => break, Err(e) => { self.err(&e.msg); self.status = 2; self.sub_ran = true; return Ok(B::new()); } }
            }
            let c = if v.len() == 1 { v.pop().unwrap() } else if v.is_empty() { Rc::new(Command { kind: K::Nop, redirs: vec![], line: 0 }) } else { Rc::new(Command { line: v[0].line, kind: K::Seq(v), redirs: vec![] }) };
            let _ = cs.body.set(c);
        }
        let c = cs.body.get().unwrap();
        self.sub_ran = true;
        let mut out = B::new();
        match &c.kind {
            K::Nop => { self.status = 0; return Ok(out); }
            K::Simple(sc) if sc.words.is_empty() && sc.assigns.is_empty() && c.redirs.len() == 1 && c.redirs[0].op == ROp::In && matches!(c.redirs[0].fd, RFd::Def | RFd::Num(0)) => {
                let f = self.one_field(&c.redirs[0]);
                self.flush();
                let Ok(f) = f else { self.status = 1; return if self.uw == Uw::None { Ok(out) } else { Err(()) } };
                match self.open_file(&f, sys::O_RDONLY) { Ok(fd) => { let _ = sys::read_all(fd, &mut out); sys::close(fd); self.status = 0; } Err(_) => self.status = 1 }
                self.trim_sub(&mut out);
                return Ok(out);
            }
            K::Simple(_) if self.fast_ok(c, true) => {
                let line = self.line;
                let (st, mut o) = self.capture_builtin(c);
                self.line = line;
                self.status = st;
                self.trim_sub(&mut o);
                return Ok(o);
            }
            _ => {}
        }
        let (r, w) = match sys::pipe() { Some(p) => p, None => { self.err("cannot make pipe"); return self.discard(1).map(|_| B::new()); } };
        let line = self.line;
        if self.fast_ok(c, false) {
            let pid = self.fast_spawn(c, &[(w, 1)], false);
            sys::close(w);
            let _ = sys::read_all(r, &mut out);
            sys::close(r);
            let st = if pid < 0 { 1 << 8 } else { self.wait_pid(pid) };
            self.signal_note(st, pid, Some(c));
            self.status = Self::decode_status(st);
        } else if let (K::Pipe(v), false) = (&c.kind, self.o.xtrace || self.so[so::lastpipe]) {
            // The pipeline runs directly under this shell, but reports as its own process would.
            let rep = core::mem::take(&mut self.rep);
            let pst = core::mem::take(&mut self.pst);
            self.rep = Reports { on: rep.on, fd: rep.fd, set: rep.set.clone(), ..Default::default() };
            let (procs, _) = self.launch(v, false, Some(w), false);
            sys::close(w);
            let _ = sys::read_all(r, &mut out);
            sys::close(r);
            let sts = self.collect(procs, v);
            self.status = self.pipe_status(v, sts);
            self.write_reports(None);
            self.rep = rep;
            self.pst = pst;
        } else {
            let pid = self.fork_child(false);
            if pid == 0 {
                if self.redirect(w, 1).is_err() { sys::_exit(1); } sys::close(w); sys::close(r);
                self.defer = 0;
                self.loops = 0;
                self.in_sub = true;
                self.evaldepth += 1;
                if !self.so[so::inherit_errexit] && !self.o.posix { self.o.errexit = false; }
                self.tail = true;
                self.run(c);
                self.end_child();
            }
            sys::close(w);
            let _ = sys::read_all(r, &mut out);
            sys::close(r);
            self.status = self.wait_fg(pid, None);
        }
        self.line = line;
        self.trim_sub(&mut out);
        Ok(out)
    }
    fn trim_sub(&mut self, o: &mut B) {
        if sys::find_byte(o, 0).is_some() { o.retain(|&c| c != 0); self.err("warning: command substitution: ignored null byte in input"); }
        let n = o.iter().rposition(|&c| c != b'\n').map_or(0, |n| n + 1);
        o.truncate(n);
    }
    /// ${ cmd; } and ${| cmd; }: runs in this shell with stdout captured.
    pub fn funsub(&mut self, b: &Rc<(bool, Cmd)>) -> Result<B, ()> {
        self.sub_ran = true;
        self.frames.push(Frame { saved: vec![], func: Rc::new(b"funsub".to_vec()), line: self.line, src: self.src.clone(), is_func: true, opts: None });
        let mut out = B::new();
        if b.0 {
            self.make_local(s::REPLY);
            self.run(&b.1);
            out = self.get_str(s::REPLY);
        } else {
            self.flush();
            let m = Fd(sys::high(sys::memfd_create(c"sub", 1)));
            let mut saved = Saved::new();
            if m.0 < 0 || self.save_fd(1, &mut Some(&mut saved)).is_err() || self.redirect(m.0, 1).is_err() {
                if m.0 < 0 { self.fd_error(1, sys::errno()); }
                self.undo(saved);
                self.pop_frame();
                self.status = 1;
                return Err(());
            }
            self.run(&b.1);
            self.undo(saved);
            if sys::lseek(m.0, 0, 0) < 0 || sys::read_all(m.0, &mut out).is_err() {
                self.pop_frame();
                self.status = 1;
                return Err(());
            }
            self.trim_sub(&mut out);
        }
        self.pop_frame();
        self.sub_ran = true;
        if self.uw == Uw::Return { self.uw = Uw::None; }
        if self.uw != Uw::None { return Err(()); }
        Ok(out)
    }

    // ---- redirections ----
    fn plan(&mut self, rs: &[Redir]) -> Result<Vec<RA>, ()> {
        let mut v = Vec::with_capacity(rs.len());
        for r in rs { v.push(self.plan1(r)?); }
        Ok(v)
    }
    fn plan1(&mut self, r: &Redir) -> Result<RA, ()> {
        let out = matches!(r.op, ROp::Out | ROp::Append | ROp::Clobber | ROp::DupOut | ROp::AndOut | ROp::AndAppend);
        let fd = match &r.fd { RFd::Num(n) => *n, _ => out as i32 };
        let wrap = |a: RA| if let RFd::Var(v) = &r.fd { RA::Var(v.clone(), Box::new(a)) } else { a };
        if matches!(r.op, ROp::Here | ROp::HereStrip | ROp::HereStr) {
            let body = match &r.here { Some(h) => self.heredoc_body(h)?, None => { let mut b = self.expand_str(&r.word)?; b.push(b'\n'); b } };
            return Ok(wrap(RA::Here(body, fd)));
        }
        let t = if let [Part::Lit(l)] = &r.word.parts[..] { if r.word.fl & (W_GLOB | W_BRACE) == 0 { l.to_vec() } else { self.one_field(r)? } } else { self.one_field(r)? };
        Ok(wrap(match r.op {
            ROp::In => RA::Open(fd, t, sys::O_RDONLY),
            ROp::RW => RA::Open(fd, t, sys::O_RDWR | sys::O_CREAT),
            ROp::Out if self.o.noclobber => RA::Open(fd, t, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_EXCL),
            ROp::Out | ROp::Clobber => RA::Open(fd, t, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC),
            ROp::Append => RA::Open(fd, t, sys::O_WRONLY | sys::O_CREAT | sys::O_APPEND),
            ROp::AndOut => RA::Both(t, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | if self.o.noclobber { sys::O_EXCL } else { 0 }),
            ROp::AndAppend => RA::Both(t, sys::O_WRONLY | sys::O_CREAT | sys::O_APPEND),
            _ => {
                self.dup_text = if r.word.text().first() == Some(&b'$') { r.word.text().to_vec() } else { B::new() };
                if t == b"-" || t.is_empty() && !matches!(r.word.parts[..], [Part::Lit(_)]) { RA::Close(fd) }
                else if let Some(n) = t.strip_suffix(b"-").and_then(crate::arith::atoi) { RA::Move(n as i32, fd) }
                else if let (Some(n), true) = (crate::arith::atoi(&t), t.iter().all(|c| c.is_ascii_digit())) { RA::Dup(n as i32, fd) }
                else if r.op == ROp::DupOut && matches!(r.fd, RFd::Def | RFd::Num(1)) && !t.is_empty() { RA::Both(t, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC) }
                else { self.errf(&[&t, b": ambiguous redirect"]); return Err(()); }
            }
        }))
    }
    fn one_field(&mut self, r: &Redir) -> Result<B, ()> {
        let old = self.o.noglob;
        self.o.noglob |= self.o.posix;
        let v = self.expand_words(core::slice::from_ref(&r.word));
        self.o.noglob = old;
        let mut v = v?;
        if v.len() != 1 { self.errf(&[r.word.text(), b": ambiguous redirect"]); return Err(()); }
        Ok(v.pop().unwrap())
    }
    // Create each here-document only when applying it. A later redirect
    // can then reuse the temporary descriptor without aliasing it.
    fn open_redirect(&mut self, a: &RA) -> Result<Fd, ()> {
        let (body, fd) = match a {
            RA::Open(_, p, fl) | RA::Both(p, fl) => return self.open_file(p, *fl).map(Fd),
            RA::Here(b, f) => (b, *f),
            _ => return Err(()),
        };
        if body.len() <= 4096 {
            let (rd, wr) = sys::pipe().ok_or_else(|| self.fd_error(fd, sys::errno()))?;
            let rd = Fd(rd);
            let result = sys::write_all(wr, body);
            sys::close(wr);
            result.map_err(|e| self.fd_error(fd, e))?;
            Ok(rd)
        } else {
            let m = Fd(sys::high(sys::memfd_create(c"heredoc", 1)));
            if m.0 < 0 { return Err(self.fd_error(fd, sys::errno())); }
            sys::write_all(m.0, body).map_err(|e| self.fd_error(fd, e))?;
            if sys::lseek(m.0, 0, 0) < 0 { return Err(self.fd_error(fd, sys::errno())); }
            Ok(m)
        }
    }
    pub fn open_file(&mut self, p: &[u8], fl: i32) -> Result<i32, ()> {
        if p.starts_with(b"/dev/tcp/") || p.starts_with(b"/dev/udp/") {
            let mut it = p[9..].splitn(2, |&c| c == b'/');
            let (h, port) = (sys::cstr(it.next().unwrap_or(b"")), sys::cstr(it.next().unwrap_or(b"")));
            return match sys::connect_to(&h, &port, p[5] == b't') { Ok(fd) => { let n = sys::high(fd); if n >= 0 { Ok(n) } else { Err(self.fd_error(fd, sys::errno())) } }, Err(m) => { self.errf(&[b"connect: ", &m]); self.errf(&[p, b": ", &m]); Err(()) } };
        }
        let c = sys::cstr(p);
        let mut fl2 = fl;
        if fl & sys::O_EXCL != 0 {
            match sys::do_stat(p, true) {
                Some(s) if s.mode & sys::S_IFMT == sys::S_IFREG => { self.errf(&[p, b": cannot overwrite existing file"]); return Err(()); }
                Some(_) => fl2 &= !sys::O_EXCL,
                None => {}
            }
        }
        loop {
            let fd = sys::open(&c, fl2 | sys::O_CLOEXEC, 0o666);
            if fd >= 0 {
                let moved = sys::high(fd);
                if moved >= 0 { return Ok(moved); }
            }
            let e = sys::errno();
            if e == sys::EINTR { continue; }
            self.errf(&[p, b": ", &sys::strerr(e)]);
            return Err(());
        }
    }
    fn fd_error(&mut self, fd: i32, e: i32) {
        self.errf(&[fd.to_string().as_bytes(), b": ", &sys::strerr(e)]);
    }
    fn save_fd(&mut self, fd: i32, save: &mut Option<&mut Saved>) -> Result<(), ()> {
        if fd == 1 { self.defer = 0; }
        if self.rep.on && fd == self.rep.fd {
            let n = sys::dup_high(fd);
            if n < 0 { return Err(self.fd_error(fd, sys::errno())); }
            self.rep.fd = n;
            sys::close(fd);
        }
        if let Some(s) = save {
            if s.iter().any(|e| e.0 == fd) { return Ok(()); }
            // A script may choose the descriptor holding an earlier backup.
            if let Some((_, backup)) = s.iter_mut().find(|e| e.1 == fd && fd >= 0) {
                let n = sys::dup_high(fd);
                if n < 0 { return Err(self.fd_error(fd, sys::errno())); }
                *backup = n;
                sys::close(fd);
            }
            let old = sys::dup_high(fd);
            if old < 0 && sys::errno() != 9 { return Err(self.fd_error(fd, sys::errno())); }
            s.push((fd, old));
        }
        Ok(())
    }
    fn redirect(&mut self, from: i32, to: i32) -> Result<(), ()> {
        proc::redirect(from, to).map_err(|e| self.fd_error(to, e))
    }
    pub fn apply(&mut self, plan: &[RA], mut save: Option<&mut Saved>) -> Result<(), ()> {
        if save.is_some() { self.flush(); }
        for a in plan { self.apply1(a, &mut save)?; }
        Ok(())
    }
    fn check_source(&mut self, fd: i32) -> Result<(), ()> {
        let flags = sys::fcntl(fd, sys::F_GETFD, 0);
        let coproc = self.coproc.is_some_and(|(_, r, w, _)| fd == r || fd == w);
        if flags < 0 || flags != 0 && !coproc || self.rep.on && fd == self.rep.fd {
            let n = if self.dup_text.is_empty() { fd.to_string().into_bytes() } else { self.dup_text.clone() };
            self.errf(&[&n, b": Bad file descriptor"]);
            return Err(());
        }
        Ok(())
    }
    fn apply1(&mut self, a: &RA, save: &mut Option<&mut Saved>) -> Result<(), ()> {
        let to = match a { RA::Open(f, ..) | RA::Dup(_, f) | RA::Move(_, f) | RA::Close(f) | RA::Here(_, f) => *f, _ => 1 };
        if self.rd.fd == to || self.rd.fd >= 0 && matches!(a, RA::Dup(..) | RA::Move(..)) { self.sync_read(); }
        match a {
            RA::Open(to, ..) | RA::Here(_, to) => {
                self.save_fd(*to, save)?;
                let fd = self.open_redirect(a)?;
                self.redirect(fd.0, *to)?;
                if fd.0 == *to { core::mem::forget(fd); }
            }
            RA::Both(..) => {
                self.save_fd(1, save)?;
                self.save_fd(2, save)?;
                let fd = self.open_redirect(a)?;
                self.redirect(fd.0, 1)?;
                self.redirect(fd.0, 2)?;
            }
            RA::Dup(from, to) | RA::Move(from, to) => {
                self.check_source(*from)?;
                if from != to {
                    self.save_fd(*to, save)?;
                    if matches!(a, RA::Move(..)) { self.save_fd(*from, save)?; }
                }
                self.redirect(*from, *to)?;
                if from != to && matches!(a, RA::Move(..)) { sys::close(*from); }
            }
            RA::Close(fd) => { self.save_fd(*fd, save)?; sys::close(*fd); }
            RA::Var(v, b) => {
                let name = v.0;
                let set = |me: &mut Shell, fd: i32| -> Result<(), ()> { let av = AV::S(crate::arith::itoa(fd as i64)); me.assign_av(name, &v.1, false, av) };
                if let RA::Close(_) = **b {
                    let x = match &v.1 { None => self.get_str(name), Some(sb) => { let i = self.index(sb)?; self.get_idx(name, i).unwrap_or_default() } };
                    match crate::arith::atoi(&x) { Some(n) => { sys::close(n as i32); } None => { self.errf(&[name.name(), b": Bad file descriptor"]); return Err(()); } }
                    return Ok(());
                }
                let (fd, owned) = match **b {
                    RA::Dup(f, _) | RA::Move(f, _) => { self.check_source(f)?; (f, None) }
                    _ => { let f = self.open_redirect(b)?; (f.0, Some(f)) }
                };
                let n = if fd == 10 && owned.is_some() {
                    self.redirect(fd, fd)?;
                    // The open already picked the first user descriptor.
                    core::mem::forget(owned);
                    fd
                } else {
                    let n = sys::fcntl(fd, sys::F_DUPFD, 10);
                    if n < 0 { return Err(self.fd_error(fd, sys::errno())); }
                    if matches!(**b, RA::Move(..)) { sys::close(fd); }
                    n
                };
                if set(self, n).is_err() { sys::close(n); return Err(()); }
            }
        }
        Ok(())
    }
    pub fn undo(&mut self, saved: Saved) {
        for (fd, old) in saved.into_iter().rev() {
            if fd == self.rd.fd { self.sync_read(); }
            if fd == 1 { self.flush(); self.defer = 0; }
            if old < 0 { sys::close(fd); } else {
                if self.redirect(old, fd).is_err() { sys::close(fd); }
                sys::close(old);
            }
        }
    }
    fn redirect_forever(&mut self, rs: &[Redir]) -> bool {
        if rs.is_empty() { return true; }
        match self.plan(rs) { Ok(p) => { if p.iter().any(|a| matches!(a, RA::Open(0, ..) | RA::Dup(_, 0) | RA::Move(_, 0) | RA::Here(_, 0))) { self.stdin_set += 1; } let r = self.apply(&p, None).is_ok(); self.defer = 0; r } Err(_) => false }
    }
}
