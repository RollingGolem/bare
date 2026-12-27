// Shell state: options, variables, scopes, dynamic variables, and quoting helpers.
use crate::prelude::*;
use crate::arith::{atoi, itoa};
use crate::ast::*;
use crate::pattern::PO;
use crate::sys;
use crate::vars::*;
use alloc::rc::Rc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Uw { None, Break(u32), Continue(u32), Return, Exit, Discard }

#[derive(Default, Clone)]
pub struct Opts {
    pub errexit: bool, pub nounset: bool, pub xtrace: bool, pub noglob: bool, pub noclobber: bool, pub pipefail: bool, pub verbose: bool, pub noexec: bool,
    pub allexport: bool, pub brace: bool, pub hashall: bool, pub posix: bool, pub physical: bool, pub functrace: bool, pub errtrace: bool, pub keyword: bool,
    pub onecmd: bool, pub privileged: bool, pub monitor: bool, pub notify: bool, pub emacs: bool, pub vi: bool, pub history: bool, pub histexpand: bool,
    pub ignoreeof: bool, pub icomments: bool, pub nolog: bool,
}
impl Opts {
    pub fn set_short(&mut self, c: u8, on: bool) -> bool { match self.table().into_iter().find(|t| t.1 == c) { Some(t) => { *t.2 = on; true } None => false } }
    /// (long name, short letter or 0, value), in `set -o` order.
    pub fn table(&mut self) -> [(&'static str, u8, &mut bool); 27] {
        [("allexport", b'a', &mut self.allexport), ("braceexpand", b'B', &mut self.brace), ("emacs", 0, &mut self.emacs), ("errexit", b'e', &mut self.errexit),
         ("errtrace", b'E', &mut self.errtrace), ("functrace", b'T', &mut self.functrace), ("hashall", b'h', &mut self.hashall), ("histexpand", b'H', &mut self.histexpand),
         ("history", 0, &mut self.history), ("ignoreeof", 0, &mut self.ignoreeof), ("interactive-comments", 0, &mut self.icomments), ("keyword", b'k', &mut self.keyword),
         ("monitor", b'm', &mut self.monitor), ("noclobber", b'C', &mut self.noclobber), ("noexec", b'n', &mut self.noexec), ("noglob", b'f', &mut self.noglob),
         ("nolog", 0, &mut self.nolog), ("notify", b'b', &mut self.notify), ("nounset", b'u', &mut self.nounset), ("onecmd", b't', &mut self.onecmd),
         ("physical", b'P', &mut self.physical), ("pipefail", 0, &mut self.pipefail), ("posix", 0, &mut self.posix), ("privileged", b'p', &mut self.privileged),
         ("verbose", b'v', &mut self.verbose), ("vi", 0, &mut self.vi), ("xtrace", b'x', &mut self.xtrace)]
    }
}

macro_rules! shopts { ($($n:ident $d:expr),*) => {
    #[allow(non_camel_case_types)] enum So { $($n),*, _N }
    #[allow(non_upper_case_globals, dead_code)] pub mod so { use super::So; $(pub const $n: usize = So::$n as usize;)* }
    pub static SHOPTS: &[(&str, bool)] = &[$((stringify!($n), $d)),*];
    pub const NSHOPT: usize = So::_N as usize;
} }
shopts! { array_expand_once false, assoc_expand_once false, autocd false, bash_source_fullpath false, cdable_vars false, cdspell false, checkhash false, checkjobs false,
    checkwinsize true, cmdhist true, compat31 false, compat32 false, compat40 false, compat41 false, compat42 false, compat43 false, compat44 false, complete_fullquote true,
    direxpand false, dirspell false, dotglob false, execfail false, expand_aliases false, extdebug false, extglob false, extquote true, failglob false, force_fignore true,
    globasciiranges true, globskipdots true, globstar false, gnu_errfmt false, histappend false, histreedit false, histverify false, hostcomplete true, huponexit false,
    inherit_errexit false, interactive_comments true, lastpipe false, lithist false, localvar_inherit false, localvar_unset false, login_shell false, mailwarn false,
    no_empty_cmd_completion false, nocaseglob false, nocasematch false, noexpand_translation false, nullglob false, patsub_replacement true, progcomp true, progcomp_alias false,
    promptvars true, restricted_shell false, shift_verbose false, sourcepath true, varredir_close false, xpg_echo false }

pub struct Frame { pub saved: Vec<(Sym, Var)>, pub func: Rc<B>, pub line: u32, pub src: Rc<[u8]>, pub is_func: bool, pub opts: Option<Box<Opts>> }
pub type BFn = fn(&mut Shell, &[B]) -> i32;
#[derive(Clone, Default)]
pub struct Slot { pub func: Option<Rc<Func>>, pub builtin: Option<BFn>, pub odd: bool, pub hash: Option<(Rc<B>, u32)>, pub alias: Option<B> }
pub struct Func { pub def: Rc<FuncDef>, pub src: Rc<[u8]>, pub export: bool, pub trace: bool, pub ro: bool }
pub struct Job { pub id: u32, pub pids: Vec<(i32, Option<i32>)>, pub cmd: Rc<Cmd>, pub hidden: bool }
impl Job {
    pub fn done(&self) -> bool { self.pids.iter().all(|p| p.1.is_some()) }
    pub fn status(&self) -> i32 { self.pids.last().and_then(|p| p.1).unwrap_or(0) }
}
#[derive(Default)]
pub struct Reports { pub on: bool, pub fd: i32, pub set: B, pub list: Vec<(B, u32)>, pub more: u32, pub last: Option<(usize, i32, u64)>, pub keep: bool }

pub struct Shell {
    pub vars: Vec<Var>, pub cmds: Vec<Slot>, pub frames: Vec<Frame>, pub params: Vec<B>, pub arg0: B, pub name: B,
    pub o: Opts, pub so: [bool; NSHOPT],
    pub status: i32, pub uw: Uw, pub noerr: bool, pub tail: bool, pub line: u32, pub seq: u64, pub pst: Vec<i32>, pub sub_ran: bool,
    pub loops: u32, pub level: u32, pub pid: i32, pub mypid: i32, pub last_bg: i32, pub jobs: Vec<Job>, pub shared: bool, pub is_child: bool, pub in_sub: bool,
    pub ifs: B, pub ifs_t: [u8; 256], pub utf8: bool, pub tmp: B, pub holes: Vec<i64>, pub hole_base: usize, pub arith_depth: u32,
    pub env: Vec<B>, pub env_dirty: bool,
    pub out: B, pub out_fd: i32, pub capture: bool, pub defer: u8, pub age: u32, pub out_err: bool,
    pub rd: crate::builtins::ReadBuf,
    pub rep: Reports, pub traps: Vec<Option<B>>, pub in_trap: bool, pub trap_show: bool,
    pub psub_fds: Vec<i32>, pub cur_cmd: *const Cmd, pub timed: *const Cmd, pub src: Rc<[u8]>, pub dirs: Vec<B>, pub seed: u32, pub last_rand: u32, pub t0: sys::Timespec, pub sec_base: i64,
    pub getopt_pos: usize, pub exit_code: i32, pub cstring: bool, pub stack0: usize, pub main_file: bool, pub sourced: u32, pub stdin_set: u32, pub params_set: bool, pub last_func: Option<Rc<Func>>, pub trap_on: u8, pub bg_ign: bool, pub slash_func: bool, pub hole_txt: Vec<B>, pub trap_st: i32, pub coproc: Option<(i32, i32, i32, Sym)>, pub dup_text: B,
    pub loc: [B; 3], pub any_dbg: bool, pub reg: Vec<(B, crate::regex::Mode, crate::regex::Regex)>, pub evaldepth: u32, pub shown: Vec<Option<B>>, pub old_jobs: Vec<Job>,
}

/// $'...' if there are control or invalid characters, else None.
fn ansi_quote(s: &[u8], utf8: bool) -> Option<B> {
    let bad = |s: &[u8]| s.iter().any(|&c| c < 32 || c == 127) || !s.is_ascii() && (!utf8 || core::str::from_utf8(s).is_err());
    if !bad(s) { return None; }
    let mut o = b"$'".to_vec();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        match c {
            b'\n' => o.extend(b"\\n"), b'\t' => o.extend(b"\\t"), b'\r' => o.extend(b"\\r"), 7 => o.extend(b"\\a"), 8 => o.extend(b"\\b"),
            27 => o.extend(b"\\E"), 12 => o.extend(b"\\f"), 11 => o.extend(b"\\v"), b'\\' => o.extend(b"\\\\"), b'\'' => o.extend(b"\\'"),
            32..=126 => o.push(c),
            _ => {
                let (d, n) = crate::locale::decode(s, i, utf8);
                if c >= 0x80 && n > 1 && d < 0x110000 { o.extend_from_slice(&s[i..i + n]); i += n; continue; }
                o.extend(format!("\\{:03o}", c).bytes());
            }
        }
        i += 1;
    }
    o.push(b'\'');
    Some(o)
}
pub fn squote(s: &[u8]) -> B {
    let mut o = B::with_capacity(s.len() + 2);
    if s == b"'" { return b"\\'".to_vec(); }
    o.push(b'\'');
    for &c in s { if c == b'\'' { o.extend(b"'\\''"); } else { o.push(c); } }
    o.push(b'\'');
    o
}
/// ${x@Q} style.
pub fn quote_q(s: &[u8], utf8: bool) -> B { ansi_quote(s, utf8).unwrap_or_else(|| squote(s)) }
/// `set` / `alias` / xtrace style: only quoted when needed.
pub fn quote_if(s: &[u8], utf8: bool) -> B {
    if let Some(a) = ansi_quote(s, utf8) { return a; }
    if s.is_empty() { return b"''".to_vec(); }
    let special = s.iter().enumerate().any(|(i, &c)| matches!(c, b' ' | b'\'' | b'"' | b'\\' | b'|' | b'&' | b';' | b'(' | b')' | b'<' | b'>' | b'!' | b'{' | b'}' | b'*' | b'[' | b']' | b'?' | b'^' | b'$' | b'`')
        || c == b'#' && i == 0 || c == b'~' && (i == 0 || matches!(s[i - 1], b'=' | b':')));
    if special { squote(s) } else { s.to_vec() }
}
/// declare -p style.
pub fn quote_dq(s: &[u8], utf8: bool) -> B {
    if let Some(a) = ansi_quote(s, utf8) { return a; }
    let mut o = B::with_capacity(s.len() + 2);
    o.push(b'"');
    for &c in s { if matches!(c, b'"' | b'$' | b'`' | b'\\') { o.push(b'\\'); } o.push(c); }
    o.push(b'"');
    o
}
/// printf %q style.
pub fn quote_bs(s: &[u8], utf8: bool) -> B {
    if s.is_empty() { return b"''".to_vec(); }
    if let Some(a) = ansi_quote(s, utf8) { return a; }
    let mut o = B::with_capacity(s.len() + 8);
    for (i, &c) in s.iter().enumerate() {
        if matches!(c, b' ' | b'\'' | b'"' | b'\\' | b'|' | b'&' | b';' | b'(' | b')' | b'<' | b'>' | b'!' | b'{' | b'}' | b'*' | b'[' | b']' | b'?' | b'^' | b'$' | b'`' | b',')
            || c == b'#' && i == 0 || c == b'~' && (i == 0 || matches!(s[i - 1], b'=' | b':')) { o.push(b'\\'); }
        o.push(c);
    }
    o
}

static UNSET: Val = Val::Unset;

impl Shell {
    pub fn err(&mut self, m: &str) { self.errb(m.as_bytes()); }
    pub fn errb(&mut self, m: &[u8]) {
        self.flush();
        let mut b = self.arg0.clone();
        b.extend_from_slice(format!(": line {}: ", self.line).as_bytes());
        b.extend_from_slice(m);
        b.push(b'\n');
        let _ = sys::write_all(2, &b);
    }
    pub fn errf(&mut self, a: &[&[u8]]) { let m = a.concat(); self.errb(&m); }

    // ---- output ----
    pub fn w(&mut self, b: &[u8]) {
        self.out.extend_from_slice(b);
        if self.out.len() >= 1 << 16 && !self.capture { self.flush(); }
    }
    pub fn flush(&mut self) -> bool {
        if self.out.is_empty() || self.capture { return true; }
        let r = sys::write_all(self.out_fd, &self.out);
        self.out.clear();
        self.age = 0;
        if let Err(e) = r {
            self.out_err = true;
            let m = [b"write error: ".to_vec(), sys::strerr(e)].concat();
            self.errb(&m);
            return false;
        }
        true
    }
    /// True when builtin output may stay buffered across commands: nobody else can observe the delay.
    pub fn may_defer(&mut self) -> bool {
        if self.capture { return true; }
        if self.out_fd != 1 || self.shared { return false; }
        if self.defer == 0 {
            let ok = sys::do_fstat(1).map_or(false, |s| matches!(s.mode & sys::S_IFMT, sys::S_IFREG | sys::S_IFIFO)) && sys::get_signal(sys::SIGPIPE) == 0;
            self.defer = if ok { 1 } else { 2 };
        }
        self.defer == 1
    }

    // ---- variables ----
    pub fn ensure(&mut self, v: Sym) {
        if v.0 as usize >= self.vars.len() { let n = sym_count() + 64; self.vars.resize_with(n, Default::default); }
    }
    pub fn slot(&mut self, v: Sym) -> &mut Slot {
        if v.0 as usize >= self.cmds.len() { let n = sym_count() + 64; self.cmds.resize_with(n, Default::default); }
        &mut self.cmds[v.0 as usize]
    }
    pub fn func(&self, v: Sym) -> Option<&Rc<Func>> { self.cmds.get(v.0 as usize)?.func.as_ref() }
    pub fn vars_val(&self, v: Sym) -> &Val { match self.vars.get(v.0 as usize) { Some(x) => &x.val, None => &UNSET } }
    pub fn at(&self, v: Sym) -> u16 { self.vars.get(v.0 as usize).map_or(0, |x| x.at) }
    pub fn var(&mut self, v: Sym) -> &mut Var { self.ensure(v); &mut self.vars[v.0 as usize] }
    pub fn deref(&self, mut v: Sym) -> Sym {
        let mut n = 0;
        while self.at(v) & NAMEREF != 0 {
            match self.vars_val(v) {
                Val::Str(s) if !s.is_empty() => { let e = sys::find_byte(s, b'[').unwrap_or(s.len()); v = intern(&s[..e]); }
                _ => return v,
            }
            n += 1;
            if n > 16 { return v; }
        }
        v
    }
    /// Subscript text of a nameref that targets an array element.
    pub fn ref_sub(&self, v: Sym) -> Option<B> {
        if self.at(v) & NAMEREF == 0 { return None; }
        match self.vars_val(v) { Val::Str(s) => { let i = sys::find_byte(s, b'[')?; if s.ends_with(b"]") { Some(s[i + 1..s.len() - 1].to_vec()) } else { None } } _ => None }
    }
    pub fn scalar(&self, v: Sym) -> Option<&[u8]> {
        match self.vars_val(v) { Val::Str(s) => Some(s), Val::Unset => None, Val::Arr(a) => a.get(0).map(|b| &b[..]), Val::Map(m) => m.get(b"0").map(|b| &b[..]) }
    }
    pub fn get_var(&mut self, v: Sym) -> Option<&[u8]> {
        if v.is_dynamic() { self.refresh(v); }
        if self.at(v) & NAMEREF != 0 {
            let t = self.deref(v);
            if let Some(k) = self.ref_sub(v) { let r = self.get_sub(t, &k); self.tmp = r?; return Some(&self.tmp); }
            return if t == v { None } else { self.get_var(t) };
        }
        self.scalar(v)
    }
    pub fn get_str(&mut self, v: Sym) -> B { self.get_var(v).map_or(B::new(), |s| s.to_vec()) }
    pub fn get_idx(&mut self, v: Sym, mut i: i64) -> Option<B> {
        if v.is_dynamic() { self.refresh(v); }
        match self.vars_val(v) {
            Val::Arr(a) => { if i < 0 { i += a.next(); } a.get(i).cloned() }
            Val::Str(s) if i == 0 || i == -1 => Some(s.clone()),
            Val::Map(m) => m.get(&itoa(i)).cloned(),
            _ => None,
        }
    }
    pub fn get_key(&mut self, v: Sym, k: &[u8]) -> Option<B> {
        if v.is_dynamic() { self.refresh(v); }
        match self.vars_val(v) { Val::Map(m) => m.get(k).cloned(), _ => None }
    }
    /// Element by subscript text (already expanded).
    pub fn get_sub(&mut self, v: Sym, k: &[u8]) -> Option<B> {
        if v.is_dynamic() { self.refresh(v); }
        if let Val::Map(_) = self.vars_val(v) { return self.get_key(v, k); }
        match self.arith_text(k) { Ok(i) => self.get_idx(v, i), Err(m) => { self.err(&m); None } }
    }
    pub fn readonly(&mut self, v: Sym) -> bool {
        if self.at(v) & RO != 0 { self.errf(&[v.name(), b": readonly variable"]); return true; }
        false
    }
    /// Applies integer and case attributes to a value about to be stored.
    fn cook(&mut self, at: u16, val: B, append_to: Option<B>) -> Result<B, ()> {
        if at & INT != 0 {
            let add = match append_to { Some(p) => self.str_int(&p), None => Ok(0) };
            return match add.and_then(|add| Ok((self.str_int(&val)?, add))) { Ok((n, add)) => Ok(itoa(n.wrapping_add(add))), Err(m) => { self.err(&m); self.uw = Uw::Discard; self.status = 1; Err(()) } };
        }
        let mut v = match append_to { Some(mut p) => { p.extend_from_slice(&val); p } None => val };
        if at & (LOWER | UPPER | CAPS) != 0 { v = crate::expand::case_map(&v, if at & UPPER != 0 { 1 } else { 0 }, true, None, self.utf8); if at & CAPS != 0 { v = crate::expand::case_map(&v, 1, false, None, self.utf8); } }
        Ok(v)
    }
    pub fn set_var(&mut self, v: Sym, val: B) -> Result<(), ()> { self.assign_var(v, val, false) }
    pub fn assign_var(&mut self, v0: Sym, val: B, append: bool) -> Result<(), ()> {
        let v = self.deref(v0);
        if v != v0 { if let Some(k) = self.ref_sub(v0) { return self.set_sub(v, &k, val, append); } }
        self.ensure(v);
        let at = self.vars[v.0 as usize].at;
        if at & (RO | INT | LOWER | UPPER | CAPS) != 0 || self.o.allexport {
            if self.readonly(v) { return Err(()); }
            let prev = if append { Some(self.get_str(v)) } else { None };
            let val = self.cook(at, val, prev)?;
            if self.o.allexport { self.vars[v.0 as usize].at |= EXPORT; }
            self.store(v, val);
        } else if append {
            if let Val::Str(s) = &mut self.vars[v.0 as usize].val { s.extend_from_slice(&val); }
            else { let mut p = self.get_str(v); p.extend_from_slice(&val); self.store(v, p); }
        } else { self.store(v, val); }
        if at & EXPORT != 0 || self.o.allexport { self.env_dirty = true; }
        if v.is_hooked() { self.hook(v); }
        Ok(())
    }
    fn store(&mut self, v: Sym, val: B) {
        match &mut self.vars[v.0 as usize].val { Val::Arr(a) => *a.slot(0) = val, Val::Map(m) => *m.slot(b"0") = val, x => *x = Val::Str(val) }
    }
    pub fn set_int(&mut self, v: Sym, n: i64) -> Result<(), String> { self.set_var(v, itoa(n)).map_err(|_| String::new()) }
    /// Makes v an indexed array (keeping a scalar as element 0) and returns it.
    pub fn arr(&mut self, v: Sym) -> &mut Arr {
        self.ensure(v);
        let x = &mut self.vars[v.0 as usize].val;
        match x { Val::Arr(_) => {} Val::Str(s) => { let s = core::mem::take(s); *x = Val::Arr(Arr(vec![(0, s)])); } _ => *x = Val::Arr(Arr::default()) }
        match x { Val::Arr(a) => a, _ => unreachable!() }
    }
    pub fn set_idx(&mut self, v: Sym, mut i: i64, val: B, append: bool) -> Result<(), ()> {
        if self.readonly(v) { return Err(()); }
        if i < 0 {
            let n = match self.vars_val(v) { Val::Arr(a) => a.next(), Val::Str(_) => 1, _ => 0 };
            i += n;
            if i < 0 { self.errf(&[v.name(), b": bad array subscript"]); return Err(()); }
        }
        if v == s::DIRSTACK { if let Some(d) = self.dirs.get_mut(i as usize - (i > 0) as usize) { if i > 0 { *d = val; } } return Ok(()); }
        let at = self.at(v);
        if at & (INT | LOWER | UPPER | CAPS) != 0 {
            let prev = if append { Some(self.get_idx(v, i).unwrap_or_default()) } else { None };
            let val = self.cook(at, val, prev)?;
            *self.arr(v).slot(i) = val;
        } else {
            let s = self.arr(v).slot(i);
            if append { s.extend_from_slice(&val); } else { *s = val; }
        }
        Ok(())
    }
    pub fn set_key(&mut self, v: Sym, k: &[u8], val: B, append: bool) -> Result<(), ()> {
        if self.readonly(v) { return Err(()); }
        let at = self.at(v);
        let prev = if append { Some(self.get_key(v, k).unwrap_or_default()) } else { None };
        let val = self.cook(at, val, prev)?;
        if v == s::BASH_ALIASES { let y = intern(k); self.slot(y).alias = Some(val); return Ok(()); }
        if v == s::BASH_CMDS { let y = intern(k); self.slot(y).hash = Some((Rc::new(sys::cstr(&val)), 0)); return Ok(()); }
        let x = self.var(v);
        x.at &= !BARE;
        if let Val::Map(m) = &mut x.val { *m.slot(k) = val; }
        Ok(())
    }
    pub fn set_sub(&mut self, v: Sym, k: &[u8], val: B, append: bool) -> Result<(), ()> {
        if let Val::Map(_) = self.vars_val(v) { return self.set_key(v, k, val, append); }
        match self.arith_text(k) { Ok(i) => self.set_idx(v, i, val, append), Err(m) => { self.err(&m); Err(()) } }
    }
    pub fn unset_var(&mut self, v: Sym) -> bool {
        if self.at(v) & RO != 0 { self.errf(&[b"unset: ", v.name(), b": cannot unset: readonly variable"]); return false; }
        self.ensure(v);
        let x = &mut self.vars[v.0 as usize];
        if x.at & EXPORT != 0 { self.env_dirty = true; }
        *x = Var::default();
        // Unsetting a caller's local uncovers the value it shadowed.
        let depth = self.frames.len();
        for d in (0..depth).rev() {
            if let Some(p) = self.frames[d].saved.iter().position(|e| e.0 == v) {
                if d + 1 < depth && self.frames[d + 1..].iter().any(|f| f.is_func) {
                    let (_, old) = self.frames[d].saved.remove(p);
                    self.vars[v.0 as usize] = old;
                }
                break;
            }
        }
        if v.is_hooked() { self.hook(v); }
        true
    }
    pub fn make_local(&mut self, v: Sym) {
        self.ensure(v);
        let inherit = self.so[so::localvar_inherit];
        let f = self.frames.last_mut().unwrap();
        if f.saved.iter().any(|e| e.0 == v) { return; }
        let old = core::mem::take(&mut self.vars[v.0 as usize]);
        if old.at & EXPORT != 0 { self.env_dirty = true; }
        if inherit { self.vars[v.0 as usize] = old.clone(); }
        f.saved.push((v, old));
    }
    pub fn pop_frame(&mut self) {
        let f = self.frames.pop().unwrap();
        if let Some(o) = f.opts { self.o = *o; }
        for (v, old) in f.saved.into_iter().rev() {
            if (old.at | self.vars[v.0 as usize].at) & EXPORT != 0 { self.env_dirty = true; }
            self.vars[v.0 as usize] = old;
            if v.is_hooked() { self.hook(v); }
        }
    }
    pub fn hook(&mut self, v: Sym) {
        match v {
            s::IFS => {
                self.ifs = self.scalar(v).map_or(b" \t\n".to_vec(), |s| s.to_vec());
                self.ifs_t = [0; 256];
                for &c in &self.ifs { self.ifs_t[c as usize] = if c.is_ascii_whitespace() || c == 11 { 1 } else { 2 }; }
            }
            s::PATH => { for c in &mut self.cmds { c.hash = None; } }
            s::LANG | s::LC_ALL | s::LC_CTYPE => {
                let l = self.locale(s::LC_CTYPE);
                let l = l.to_ascii_lowercase();
                self.utf8 = l.ends_with(b"utf-8") || l.ends_with(b"utf8");
            }
            s::OPTIND => self.getopt_pos = 0,
            s::RANDOM => { self.seed = self.scalar(v).and_then(atoi).unwrap_or(0) as u32; self.last_rand = 0; }
            s::SECONDS => { self.sec_base = self.scalar(v).and_then(atoi).unwrap_or(0) - 0; self.t0 = sys::now(1); }
            s::BASH_ARGV0 => { self.arg0 = self.get_raw(v); }
            s::TZ => {
                let c = self.scalar(v).map(sys::cstr);
                unsafe { match c { Some(c) => sys::setenv(b"TZ\0".as_ptr(), c.as_ptr(), 1), None => sys::unsetenv(b"TZ\0".as_ptr()) }; sys::tzset(); }
            }
            s::POSIXLY_CORRECT => self.o.posix = true,
            _ => {}
        }
    }
    fn get_raw(&self, v: Sym) -> B { self.scalar(v).map_or(B::new(), |s| s.to_vec()) }
    /// Effective locale name for a category variable.
    pub fn locale(&self, cat: Sym) -> &[u8] {
        for v in [s::LC_ALL, cat, s::LANG] { if let Some(x) = self.scalar(v) { if !x.is_empty() { return x; } } }
        b"C"
    }
    /// Points libc at the current locale for a category (0 ctype, 1 collate, 2 time), only when it changed.
    pub fn use_locale(&mut self, which: usize) -> bool {
        let (var, cat) = match which { 0 => (s::LC_CTYPE, 0), 1 => (s::LC_COLLATE, 3), _ => (intern(b"LC_TIME"), 2) };
        let l = self.locale(var);
        let real = l != b"C" && l != b"POSIX";
        if self.loc[which] != l {
            unsafe { if sys::setlocale(cat, sys::cstr(l).as_ptr()).is_null() { sys::setlocale(cat, b"C\0".as_ptr()); } }
            self.loc[which] = l.to_vec();
        }
        real
    }
    pub fn po(&self, ext: bool) -> PO { PO { ext: ext || self.so[so::extglob], nocase: false, utf8: self.utf8, iso: false } }

    /// Recomputes a dynamic variable before it is read.
    pub fn refresh(&mut self, v: Sym) {
        self.ensure(v);
        if self.vars[v.0 as usize].at & DYN == 0 { return; }
        let list = |v: Vec<B>| if v.is_empty() { Val::Unset } else { Val::Arr(Arr::from_list(v)) };
        let int = |n: i64| Val::Str(itoa(n));
        let val = match v {
            s::RANDOM => {
                let r = loop {
                    if self.seed == 0 { self.seed = 123459876; }
                    let x = self.seed as i64;
                    let t = 16807 * (x % 127773) - 2836 * (x / 127773);
                    self.seed = if t < 0 { t + 0x7fffffff } else { t } as u32;
                    let r = ((self.seed >> 16) ^ (self.seed & 65535)) & 32767;
                    if r != self.last_rand { break r; }
                };
                self.last_rand = r;
                int(r as i64)
            }
            s::SRANDOM => { let mut b = [0u8; 4]; unsafe { sys::getrandom(b.as_mut_ptr(), 4, 0) }; int(u32::from_ne_bytes(b) as i64) }
            s::SECONDS => { let n = sys::now(1); int(self.sec_base + n.sec - self.t0.sec - (n.nsec < self.t0.nsec) as i64) }
            s::LINENO => int(self.line as i64),
            s::EPOCHSECONDS => int(sys::now(0).sec),
            s::EPOCHREALTIME => { let n = sys::now(0); Val::Str(format!("{}.{:06}", n.sec, n.nsec / 1000).into_bytes()) }
            s::BASH_MONOSECONDS => int(sys::now(1).sec),
            s::BASHPID => int(self.mypid as i64),
            s::BASH_SUBSHELL => int(self.level as i64),
            s::BASH_COMMAND => if self.cur_cmd.is_null() { Val::Str(B::new()) } else { Val::Str(crate::print::command_text(unsafe { &*self.cur_cmd })) },
            s::BASH_ARGV0 => Val::Str(self.arg0.clone()),
            s::FUNCNAME => {
                let mut l: Vec<B> = self.shown_frames().map(|f| f.func.to_vec()).collect();
                if self.shown_frames().any(|f| f.is_func) { if self.main_file { l.push(b"main".to_vec()); } } else { l.clear(); }
                list(l)
            }
            s::BASH_LINENO => {
                let mut l: Vec<B> = self.shown_frames().map(|f| itoa(f.line as i64)).collect();
                if self.main_file { l.push(b"0".to_vec()); }
                list(l)
            }
            s::BASH_SOURCE => {
                let mut l: Vec<B> = self.shown_frames().map(|f| f.src.to_vec()).collect();
                if self.main_file { l.push(self.name.clone()); }
                list(l)
            }
            s::PIPESTATUS => list(self.pst.iter().map(|&n| itoa(n as i64)).collect()),
            s::DIRSTACK => { let mut l = vec![self.tilde_dir()]; l.extend(self.dirs.iter().cloned()); list(l) }
            s::GROUPS => { let mut g = [0u32; 256]; let n = unsafe { sys::getgroups(256, g.as_mut_ptr()) }.max(0) as usize; let mut l = vec![itoa(unsafe { sys::getgid() } as i64)];
                for x in &g[..n] { let b = itoa(*x as i64); if b != l[0] { l.push(b); } } list(l) }
            s::BASH_ALIASES | s::BASH_CMDS => {
                // bash sizes these two tables differently, which shows in the iteration order.
                let mut m = Map::sized(if v == s::BASH_ALIASES { 64 } else { 256 });
                for i in 0..self.cmds.len() {
                    let c = &self.cmds[i];
                    let x = if v == s::BASH_ALIASES { c.alias.clone() } else { c.hash.as_ref().map(|h| h.0[..h.0.len() - 1].to_vec()) };
                    if let Some(x) = x { *m.slot(Sym(i as u32).name()) = x; }
                }
                Val::Map(Box::new(m))
            }
            s::SHELLOPTS => { let l: Vec<&str> = self.o.table().iter().filter(|t| *t.2).map(|t| t.0).collect(); Val::Str(l.join(":").into_bytes()) }
            s::BASHOPTS => { let l: Vec<&str> = SHOPTS.iter().enumerate().filter(|(i, _)| self.so[*i]).map(|(_, t)| t.0).collect(); Val::Str(l.join(":").into_bytes()) }
            _ => return,
        };
        self.vars[v.0 as usize].val = val;
    }
    /// Call frames, innermost first, without `${ ...; }` scopes.
    fn shown_frames(&self) -> impl Iterator<Item = &Frame> { self.frames.iter().rev().filter(|f| *f.func != b"funsub") }
    pub fn tilde_dir(&mut self) -> B { self.get_str(s::PWD) }
    pub fn flags(&mut self) -> B {
        let (c, i) = (self.cstring, !self.main_file && !self.cstring);
        let mut b: B = self.o.table().iter().filter(|t| t.1 != 0 && *t.2).map(|t| t.1).collect();
        b.sort_by_key(|c| b"abefhkmnptuvxBCEHPT".iter().position(|x| x == c));
        if c { b.push(b'c'); }
        if i { b.push(b's'); }
        b
    }
}
