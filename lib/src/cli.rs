// What every command line program needs: its name, messages, options the way getopt_long reads them, and output.
use crate::{prelude::*, rt, sys};

static NAME: crate::thread::Lock<&'static [u8]> = crate::thread::Lock::new(b"");
/// The name the program was called by, for messages.
pub fn name() -> &'static [u8] { NAME.with(|n| *n) }
pub fn set_name(n: &'static [u8]) { NAME.with(|v| *v = n) }
pub fn base(p: &[u8]) -> &[u8] { &p[rt::memrchr(p, b'/').map_or(0, |k| k + 1)..] }
/// The arguments, which last as long as the program.
pub unsafe fn args(argc: i32, argv: *const *const u8) -> Vec<&'static [u8]> { (0..argc as usize).map(|i| { let p = *argv.add(i); core::slice::from_raw_parts(p, sys::strlen(p)) }).collect() }
/// "NAME: ..." with a line end.
pub fn message(m: &[&[u8]]) -> Vec<u8> { [&[name(), b": "], m, &[b"\n"]].concat().concat() }
pub fn say(m: &[&[u8]]) { let _ = sys::write_all(2, &message(m)); }
pub fn exit(st: i32) -> ! { sys::_exit(st) }
pub fn die(st: i32, m: &[&[u8]]) -> ! { say(m); exit(st) }

/// Hand off before consuming input, changing state or writing output. BARE_ONLY makes tests catch handoffs.
#[cold]
pub fn original(args: &[&[u8]]) -> ! {
    if rt::getenv(b"BARE_ONLY").is_some() { die(125, &[b"not done here"]); }
    let tool: &[u8] = match base(name()) {
        b"awk" => b"gawk", b"gtar" => b"tar", b"pstree.x11" => b"pstree", b"rpm2cpio" => b"rpm2archive",
        b"convert" | b"identify" | b"montage" => b"magick",
        b"bunzip2" | b"bzcat" => b"bzip2",
        b"unxz" | b"xzcat" => b"xz",
        b"unzstd" | b"zstdcat" | b"zstdmt" => b"zstd", n => n,
    };
    let words: Vec<_> = args.iter().map(|a| sys::cstr(a)).collect();
    let mut argv: Vec<_> = words.iter().map(|a| a.as_ptr()).collect();
    argv.push(core::ptr::null());
    let saved = [b"/usr/libexec/bare/", tool, b"\0"].concat();
    unsafe { sys::execve(saved.as_ptr(), argv.as_ptr(), rt::envp()); }
    // Before installation the system copy still has its usual name.
    if sys::errno() == sys::ENOENT {
        let p = [b"/usr/bin/", tool].concat();
        if let (Some(a), Some(b)) = (sys::do_stat(&p, true), sys::do_stat(b"/proc/self/exe", true)) {
            let same = |s: sys::Stat| (a.dev, a.ino) == (s.dev, s.ino);
            if !same(b) && !sys::do_stat(b"/usr/bin/bare", true).is_some_and(same) {
                unsafe { sys::execve(sys::cstr(&p).as_ptr(), argv.as_ptr(), rt::envp()); }
            }
        }
    }
    die(127, &[b"cannot run the original ", tool, b": ", &sys::strerr(sys::errno())])
}
/// The user's locale from the environment, for character types, sorting and dates.
pub fn locale() -> bool {
    let env = |n: &[u8]| rt::getenv(n).filter(|v| !v.is_empty());
    let all = env(b"LC_ALL");
    let lang = all.or_else(|| env(b"LANG")).unwrap_or(b"C");
    let category = |n: &[u8]| all.or_else(|| env(n)).unwrap_or(lang);
    let known = |v: &[u8]| matches!(v, b"C" | b"POSIX" | b"C.UTF-8" | b"C.utf8" | b"en_US.UTF-8" | b"en_US.utf8");
    let mut supported = true;
    for (k, n) in [(0, &b"LC_CTYPE"[..]), (1, b"LC_COLLATE"), (2, b"LC_TIME")] {
        let value = category(n);
        crate::locale::set(k, value);
        supported &= known(value);
    }
    supported && known(category(b"LC_NUMERIC")) && known(category(b"LC_MESSAGES")) &&
        env(b"LANGUAGE").is_none_or(|v| matches!(v, b"en" | b"en_US" | b"C"))
}
/// Quotation marks for messages.
pub fn quote(s: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    crate::quote::quote(s, crate::quote::Style::Locale, &mut out);
    out
}

/// Name, code (a letter's, or anything above 255) and argument: 0 none, 1 needed, 2 only after `=`.
pub struct Long(pub &'static str, pub u32, pub u8);
pub struct Options<'a> {
    args: &'a [&'static [u8]], i: usize, rest: &'static [u8],
    /** Letters that need an argument, and letters that only take what's attached. */ pub needs: &'a [u8], pub takes: &'a [u8], pub long: &'a [Long],
    /** Options end at the first operand. */ pub strict: bool, /** Words can't be shortened, and wrong ones are worded as ripgrep does. */ pub exact: bool, /** The last option was the first in its argument. */ pub fresh: bool, /** Operands so far. */ pub free: Vec<&'static [u8]>, pub usage: fn() -> !,
}
impl<'a> Options<'a> {
    pub fn new(args: &'a [&'static [u8]], needs: &'a [u8], takes: &'a [u8], long: &'a [Long], usage: fn() -> !) -> Self { Options { args, i: 1, rest: &[], needs, takes, long, strict: rt::getenv(b"POSIXLY_CORRECT").is_some(), exact: false, fresh: false, free: vec![], usage } }
    fn following(&mut self) -> Option<&'static [u8]> { let a = self.args.get(self.i).copied(); self.i += 1; a }
    /// The next option and its argument. None at the end, when `free` holds all operands.
    pub fn next(&mut self) -> Option<(u32, Option<&'static [u8]>)> {
        self.try_next().unwrap_or_else(|_| (self.usage)())
    }
    /// Like next, but return after an option diagnostic so callers can keep reading arguments.
    pub fn try_next(&mut self) -> Result<Option<(u32, Option<&'static [u8]>)>, ()> {
        while self.rest.is_empty() {
            let Some(a) = self.following() else { return Ok(None) };
            self.fresh = true;
            if a == b"--" || a.len() < 2 || a[0] != b'-' {
                if a != b"--" { self.free.push(a); if !self.strict { continue; } }
                self.free.extend_from_slice(self.args.get(self.i..).unwrap_or(&[]));
                self.i = self.args.len();
                return Ok(None);
            }
            if a[1] == b'-' && !self.long.is_empty() { return self.long(&a[2..]).map(Some); }
            self.rest = &a[1..];
        }
        let c = self.rest[0];
        self.fresh &= self.rest.as_ptr() as usize == self.args[self.i - 1].as_ptr() as usize + 1;
        self.rest = &self.rest[1..];
        if self.needs.contains(&c) {
            if !self.rest.is_empty() { return Ok(Some((c as u32, Some(core::mem::take(&mut self.rest))))); }
            let Some(a) = self.following() else { if self.exact { say(&[b"missing value for flag -", &[c], b": missing argument for option '-", &[c], b"'"]); return Err(()) } say(&[b"option requires an argument -- '", &[c], b"'"]); return Err(()) };
            return Ok(Some((c as u32, Some(a))));
        }
        if self.takes.contains(&c) { let r = core::mem::take(&mut self.rest); return Ok(Some((c as u32, if r.is_empty() { None } else { Some(r) }))); }
        Ok(Some((c as u32, None)))
    }
    fn long(&mut self, a: &'static [u8]) -> Result<(u32, Option<&'static [u8]>), ()> {
        let (name, val) = match sys::find_byte(a, b'=') { Some(k) => (&a[..k], Some(&a[k + 1..])), None => (a, None) };
        let mut found: Option<&Long> = None;
        let mut ambiguous = false;
        for l in self.long {
            if l.0.as_bytes() == name { found = Some(l); ambiguous = false; break; }
            if !self.exact && l.0.as_bytes().starts_with(name) {
                if let Some(f) = found { ambiguous |= (f.1, f.2) != (l.1, l.2); } else { found = Some(l); }
            }
        }
        let Some(l) = found else { if self.exact { say(&[b"unrecognized flag --", name]); return Err(()) } say(&[b"unrecognized option '--", a, b"'"]); return Err(()) };
        if ambiguous {
            let mut t = vec![];
            for x in self.long {
                if x.0.as_bytes().starts_with(name) && (core::ptr::eq(l, x) || (x.1, x.2) != (l.1, l.2)) {
                    t.extend(b" '--"); t.extend(x.0.as_bytes()); t.push(b'\'');
                }
            }
            say(&[b"option '--", a, b"' is ambiguous; possibilities:", &t]); return Err(())
        }
        if let (0, Some(v), true) = (l.2, val, self.exact) { say(&[b"invalid CLI arguments: unexpected argument for option '--", name, b"': \"", v, b"\""]); return Err(()) }
        if l.2 == 0 && val.is_some() { say(&[b"option '--", l.0.as_bytes(), b"' doesn't allow an argument"]); return Err(()) }
        if l.2 != 1 || val.is_some() { return Ok((l.1, val)); }
        let Some(v) = self.following() else { if self.exact { say(&[b"missing value for flag --", name, b": missing argument for option '--", name, b"'"]); return Err(()) } say(&[b"option '--", l.0.as_bytes(), b"' requires an argument"]); return Err(()) };
        Ok((l.1, Some(v)))
    }
    /// For a letter that isn't an option.
    pub fn invalid(&self, c: u32) -> ! { say(&[b"invalid option -- '", &[c as u8], b"'"]); (self.usage)() }
}

/// Files on disk like large writes.
const FULL: usize = 128 << 10;
/// Buffered standard output.
pub struct Out { pub buf: Vec<u8> }
impl Out {
    pub const fn new() -> Out { Out { buf: Vec::new() } }
    #[inline]
    pub fn put(&mut self, s: &[u8]) { self.buf.extend_from_slice(s); if self.buf.len() >= FULL { self.flush(); } }
    pub fn flush(&mut self) { if !self.buf.is_empty() { write(&self.buf); self.buf.clear(); } }
}
/// Writes to standard output, or ends the program.
pub fn write(b: &[u8]) { if let Err(e) = sys::write_all(1, b) { write_error(e); } }
#[cold]
pub fn write_error(e: i32) -> ! {
    let n = base(name());
    let code = match n { b"ls" | b"dir" | b"vdir" | b"grep" | b"egrep" | b"fgrep" | b"sort" | b"[" => 2, b"tty" | b"expr" => 3, _ => 1 };
    let prefix = match n { b"grep" | b"egrep" | b"fgrep" | b"rg" | b"sed" | b"find" | b"xargs" | b"git" => name(), _ => n };
    let detail = if e == 0 { vec![] } else { [&b": "[..], &sys::strerr(e)].concat() };
    let _ = sys::write_all(2, &[prefix, b": write error", &detail, b"\n"].concat());
    exit(code)
}
/// The path that this program was started from, which the kernel leaves behind the environment.
pub unsafe fn file(mut envp: *const *const u8) -> Option<&'static [u8]> {
    while !(*envp).is_null() { envp = envp.add(1); }
    let mut aux = envp.add(1) as *const usize;
    while *aux != 0 { if *aux == 31 { let p = *aux.add(1) as *const u8; return Some(core::slice::from_raw_parts(p, sys::strlen(p))); } aux = aux.add(2); }
    None
}
