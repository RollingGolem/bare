// Python for the scripts that agents write: short ones that change files, sum up JSON and search text. When something comes up that
// it doesn't know, the original runs the script from the start instead, as if nothing had been.
#![no_std]
#![allow(static_mut_refs)]
#[macro_use]
extern crate alloc;
use bare::prelude;
use bare::{cli, rt, sys};
use prelude::*;
mod asm;
mod big;
mod err;
mod out;
mod builtin;
mod code;
mod files;
mod json;
mod parse;
mod re;
mod iter;
mod jit;
mod math;
mod text;
mod val;
mod vm;
use val::*;

#[repr(C)]
pub struct All {
    pub syms: Vec<&'static [u8]>, /** The module's registers, and where the next function's may begin. */ pub base: *mut V, pub top: *mut V, /** How many functions are running, where each was when it called the next, and where the last one is. */ pub deep: usize, pub calls: [usize; vm::DEEP + 8], pub at: usize, /** Where a generator stopped, and where a guarded part did. */ pub pause: usize, /** How deep the last running one is. */ pub gen: usize, pub flow: usize,
    pub argv: Vec<V>, pub stdin: Option<V>, pub cache: Vec<(Vec<u8>, Rc<re::Re>)>, pub out: out::Out, /** Files to be written, in order, and what was there before. */ pub files: Vec<out::New>, pub undo: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    /** Exceptions: their classes, who catches them, the one on its way, and those being dealt with. */ pub kinds: Vec<(N, V)>, pub guards: Vec<*mut err::Back>, pub exc: V, pub handled: Vec<V>, /** For the report: at a method's name, in which piece of a text, how to get there again, and names to suggest. */ pub dot: usize, pub piece: usize, pub again: Option<(Obj, V)>, pub near: Option<(Obj, V)>, /** The same of the next one. */ pub soon: Option<(V, Vec<V>)>, pub hint: Option<V>, pub codes: Vec<&'static code::Code>, pub src: &'static [u8], pub file: Vec<u8>,
}
static mut ALL: Option<All> = None;
static mut ARGS: Vec<&'static [u8]> = vec![];
/// All that came in on stdin, script or not, unless one can go back there: then where it began. The original gets it again.
static mut CAME: Vec<u8> = vec![];
static mut BEGAN: i64 = -1;
static mut ENDED: bool = false;
/// The second is for before ours takes its name.
pub static ORIGINALS: [&[u8]; 2] = [b"/usr/libexec/bare/python3\0", b"/usr/bin/python3.15\0"];
#[inline(always)]
pub fn g() -> &'static mut All { unsafe { ALL.as_mut().unwrap_unchecked() } }
/// More of stdin, behind what's in b, which has room for n bytes more.
pub fn came(b: &mut Vec<u8>, n: usize) -> isize { unsafe { let at = b.len(); let k = sys::read(0, b.as_mut_ptr().add(at), n); if k > 0 { b.set_len(at + k as usize); if BEGAN < 0 { CAME.extend_from_slice(&b[at..]); } } else if k == 0 { ENDED = true; } k as isize } }

/// Leaves it to the original.
#[cold]
pub fn over(why: &str) -> ! {
    unsafe {
        if rt::getenv(b"BARE_PY_ONLY").is_some() { let _ = sys::write_all(2, format!("not done here{}: {why}\n", if ALL.is_some() && !g().syms.is_empty() { ", on the way" } else { "" }).as_bytes()); sys::_exit(125); }
        if ALL.is_some() { out::give_way(); }
        if BEGAN >= 0 { sys::lseek(0, BEGAN, 0); } else if ENDED { let fd = sys::memfd_create(b"stdin\0".as_ptr(), 0); let _ = sys::write_all(fd, &CAME); sys::lseek(fd, 0, 0); sys::dup2(fd, 0); if fd > 0 { sys::close(fd); } } else if !CAME.is_empty() {
            // Somebody has to pass on the rest.
            if let Some(p) = sys::pipe() { let c = sys::fork(); if c == 0 { if sys::fork() == 0 { sys::close(p.0); let mut b = core::mem::take(&mut CAME); BEGAN = 0; loop { if sys::write_all(p.1, &b).is_err() { break; } b.clear(); b.reserve(1 << 16); if came(&mut b, 1 << 16) <= 0 { break; } } } sys::_exit(0); } sys::waitpid(c, &mut 0, 0); sys::dup2(p.0, 0); }
        }
        let v: Vec<Vec<u8>> = ARGS.iter().map(|a| sys::cstr(a)).collect(); let mut p: Vec<*const u8> = v.iter().map(|a| a.as_ptr()).collect(); p.push(core::ptr::null());
        for f in ORIGINALS { sys::execve(f.as_ptr(), p.as_ptr(), rt::ENVP); }
        cli::die(127, &[b"no Python to leave this to"])
    }
}
/// The end: what waited is written.
pub fn leave(st: i32) -> ! { out::flush_files(); out::finish(); cli::exit(if g().out.broken { 120 } else { st }) }
/// As sys.exit does.
pub fn quit(v: &V) -> ! { leave(match v { V::None => 0, V::Int(i) => (*i & 255) as i32, V::Bool(b) => *b as i32, V::Big(_) => 255, v => { let mut t = text::string(v); t.push(b'\n'); out::print(2, &t); 1 } }) }
extern "C" fn stopped(_: i32) { out::finish(); sys::set_signal(2, 0); unsafe { sys::kill(sys::getpid(), 2); } }
pub fn main(args: &[&'static [u8]]) -> i32 { unsafe { run(args) } }
unsafe fn run(args: &[&'static [u8]]) -> i32 {
    ARGS = args.to_vec();
    bare::RESCUE.with(|r| *r = Some(|| over("a mistake of ours")));
    // Its rules are those of 3.15, and its text is UTF-8.
    let mut b = [0u8; 256]; let n = rt::call(89, ORIGINALS[0].as_ptr() as usize, b.as_mut_ptr() as usize, 256, 0, 0, 0); if n > 0 && !b[..n as usize].ends_with(b"python3.15") { over("another version") } // readlink
    let ctype = [&b"LC_ALL"[..], b"LC_CTYPE", b"LANG"].iter().filter_map(|n| rt::getenv(n)).find(|v| !v.is_empty()).unwrap_or(b"C").to_ascii_lowercase(); if !(ctype.ends_with(b"utf-8") || ctype.ends_with(b"utf8") || matches!(&ctype[..], b"c" | b"posix")) { over("another encoding") }
    for n in ["PYTHONPATH", "PYTHONSTARTUP", "PYTHONWARNINGS", "PYTHONIOENCODING", "PYTHONINSPECT", "PYTHONHOME", "PYTHONOPTIMIZE"] { if rt::getenv(n.as_bytes()).is_some_and(|v| !v.is_empty()) { over("a setting") } }
    let mut i = 1; let mut at_once = false;
    let (mut code, mut dir, mut name, mut file) = (None, vec![], &b"-"[..], b"<stdin>".to_vec());
    while i < ARGS.len() {
        let a = ARGS[i];
        if a == b"-c" { if i + 1 >= ARGS.len() { over("an option") } code = Some(ARGS[i + 1]); name = b"-c"; file = b"<string>".to_vec(); i += 2; break; }
        if a == b"-" { i += 1; break; }
        if a.first() != Some(&b'-') { let Ok(b) = sys::read_file(a) else { over("a missing script") }; code = Some(b.leak()); name = a; file = if a[0] == b'/' { a.to_vec() } else { [&sys::cwd().unwrap_or_default()[..], b"/", a].concat() }; dir = match a.iter().rposition(|c| *c == b'/') { Some(k) => a[..k + 1].to_vec(), None => vec![] }; i += 1; break; }
        if !matches!(a, b"-u" | b"-B" | b"-s" | b"-S" | b"-E" | b"-I") { over("an option") } at_once |= a == b"-u";
        i += 1;
    }
    BEGAN = sys::lseek(0, 0, 1) as i64;
    let code = match code { Some(c) => c, None => { if sys::isatty(0) == 1 { over("a terminal") } let mut c = vec![]; loop { c.reserve(1 << 16); if came(&mut c, 1 << 16) <= 0 { break; } } c.leak() } };
    if core::str::from_utf8(code).is_err() || code.contains(&0) || code.starts_with(b"#") && code[..code.len().min(200)].windows(6).any(|w| w == b"coding") { over("another encoding") }
    let mut args = vec![files::utf8(name.to_vec())]; args.extend(ARGS[i.min(ARGS.len())..].iter().map(|a| files::utf8(a.to_vec())));
    // Pages of it exist once they're used.
    let regs = rt::call(9, 0, 1 << 28, 3, 0x4022, usize::MAX, 0) as *mut V; // mmap, NORESERVE
    if regs as usize > -4096isize as usize { over("too little memory") }
    ALL = Some(All { syms: vec![], base: regs, top: regs, deep: 0, calls: [0; vm::DEEP + 8], at: 0, pause: usize::MAX, gen: 0, flow: 0, argv: args, stdin: None, cache: vec![], out: out::Out::new(at_once), files: vec![], undo: vec![], kinds: vec![], guards: vec![], exc: V::None, handled: vec![], dot: 0, piece: 0, again: None, near: None, soon: None, hint: None, codes: vec![], src: code, file });
    let t = parse::parse(code);
    // A file of the same name goes before a module.
    for m in &t.mods { for e in [&b".py\0"[..], b"\0"] { if *m != b"sys" && *m != b"time" && sys::access([&dir[..], m, e].concat().as_ptr(), 0) == 0 { over("a module of its own") } } }
    let c = code::compile(&t); g().syms = t.syms;
    // What the reader reports as a mistake is one here as well; Ctrl-C lets out what's there.
    sys::set_signal(13, 1); if sys::get_signal(2) == 0 { sys::set_signal(2, stopped as *const () as usize); }
    vm::exec(c, regs, 0);
    leave(0)
}
