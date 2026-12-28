// Python for batch scripts. Unsupported operations hand off with the original input and no published effects.
#![no_std]
#![allow(static_mut_refs)]
#[macro_use]
extern crate alloc;
use bare::prelude;
use bare::{cli, fs, rt, sys};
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
    pub argv: Vec<V>, pub stdin: Option<V>, pub cache: Vec<(Vec<u8>, Rc<re::Re>)>, pub out: out::Out,
    /** Exceptions: their classes, who catches them, the one on its way, and those being dealt with. */ pub kinds: Vec<(N, V)>, pub guards: Vec<*mut err::Back>, pub exc: V, pub handled: Vec<V>, /** Location, library frames and suggested names for tracebacks. */ pub dot: usize, pub piece: usize, pub library: Option<Obj>, pub near: Option<(Obj, V)>, /** The same of the next one. */ pub in_library: bool, pub hint: Option<V>, pub codes: Vec<&'static code::Code>, pub src: &'static [u8], pub file: Vec<u8>, pub code_bytes: usize,
}
static mut ALL: Option<All> = None;
static mut ARGS: Vec<&'static [u8]> = vec![];
/// The second is for before ours takes its name.
pub static ORIGINALS: [&[u8]; 2] = [b"/usr/libexec/bare/python3\0", b"/usr/bin/python3.15\0"];
#[inline(always)]
pub fn g() -> &'static mut All { unsafe { ALL.as_mut().unwrap() } }
/// Snapshot batch input without changing the file offset or draining a pipe.
fn input() -> &'static fs::Snapshot {
    if sys::do_fstat(0).is_some_and(|s| fs::kind(&s) == sys::S_IFREG) { files::ordinary(0); }
    Box::leak(Box::new(fs::Snapshot::read(0, 64 << 20).unwrap_or_else(|| over("live or large stdin"))))
}

/// Leaves it to the original.
#[cold]
pub fn over(why: &str) -> ! {
    if out::committed() { cli::die(1, &[b"cannot restart after I/O: ", why.as_bytes()]); }
    unsafe {
        if rt::getenv(b"BARE_PY_ONLY").is_some() { let _ = sys::write_all(2, format!("not done here{}: {why}\n", if ALL.is_some() && !g().syms.is_empty() { ", on the way" } else { "" }).as_bytes()); sys::_exit(125); }
        let v: Vec<Vec<u8>> = ARGS.iter().map(|a| sys::cstr(a)).collect(); let mut p: Vec<*const u8> = v.iter().map(|a| a.as_ptr()).collect(); p.push(core::ptr::null());
        for f in ORIGINALS { sys::execve(f.as_ptr(), p.as_ptr(), rt::envp()); }
        cli::die(127, &[b"no Python to leave this to"])
    }
}
pub fn leave(st: i32) -> ! { out::commit(); cli::exit(st) }
pub fn quit(v: &V) -> ! { leave(match v { V::None => 0, V::Int(i) => *i as i32, V::Bool(b) => *b as i32, _ => over("a SystemExit message") }) }
pub fn main(args: &[&'static [u8]]) -> i32 { unsafe { run(args) } }
unsafe fn run(args: &[&'static [u8]]) -> i32 {
    ARGS = args.to_vec();
    bare::RESCUE.with(|r| *r = Some(|| over("a mistake of ours")));
    // Its rules are those of 3.15, and its text is UTF-8.
    if bare::path::readlink(b"/usr/libexec/bare/python3").is_ok_and(|p| !p.ends_with(b"python3.15")) { over("another version") }
    if fs::privileged() { over("a privileged process") }
    let ctype = [&b"LC_ALL"[..], b"LC_CTYPE", b"LANG"].iter().filter_map(|n| rt::getenv(n)).find(|v| !v.is_empty()).unwrap_or(b"C").to_ascii_lowercase(); if !(ctype.ends_with(b"utf-8") || ctype.ends_with(b"utf8") || matches!(&ctype[..], b"c" | b"posix")) { over("another encoding") }
    for n in ["PYTHONPATH", "PYTHONSTARTUP", "PYTHONWARNINGS", "PYTHONIOENCODING", "PYTHONINSPECT", "PYTHONHOME", "PYTHONOPTIMIZE"] { if rt::getenv(n.as_bytes()).is_some_and(|v| !v.is_empty()) { over("a setting") } }
    if rt::getenv(b"PYTHONUNBUFFERED").is_some_and(|v| !v.is_empty()) { over("unbuffered output") }
    let mut i = 1;
    let (mut code, mut dir, mut name, mut file) = (None, vec![], &b"-"[..], b"<stdin>".to_vec());
    while i < ARGS.len() {
        let a = ARGS[i];
        if a == b"-c" { if i + 1 >= ARGS.len() { over("an option") } code = Some(ARGS[i + 1]); name = b"-c"; file = b"<string>".to_vec(); i += 2; break; }
        if a == b"-" { i += 1; break; }
        if a.first() != Some(&b'-') {
            let Ok(fd) = fs::regular(fs::CWD, a, false) else { over("a non-regular or missing script") };
            files::ordinary(fd.0);
            let mut b = vec![];
            if sys::read_all(fd.0, &mut b).is_err() { over("an unreadable script") }
            code = Some(b.leak());
            name = a;
            file = if a[0] == b'/' { a.to_vec() } else { [&sys::cwd().unwrap_or_default()[..], b"/", a].concat() };
            if let Some(k) = a.iter().rposition(|c| *c == b'/') { dir = a[..k + 1].to_vec(); }
            i += 1;
            break;
        }
        if !matches!(a, b"-B" | b"-s" | b"-S" | b"-E" | b"-I") { over("an option") }
        i += 1;
    }
    let source = code.is_none().then(input);
    let code = code.unwrap_or_else(|| &source.unwrap().data);
    if core::str::from_utf8(code).is_err() || code.contains(&0) || code.starts_with(b"#") && code[..code.len().min(200)].windows(6).any(|w| w == b"coding") { over("another encoding") }
    let mut args = vec![files::utf8(name.to_vec())]; args.extend(ARGS[i.min(ARGS.len())..].iter().map(|a| files::utf8(a.to_vec())));
    // Pages of it exist once they're used.
    let regs = rt::call(9, 0, 1 << 28, 3, 0x4022, usize::MAX, 0) as *mut V; // mmap, NORESERVE
    if regs as usize > -4096isize as usize { over("too little memory") }
    ALL = Some(All { syms: vec![], base: regs, top: regs, deep: 0, calls: [0; vm::DEEP + 8], at: 0, pause: usize::MAX, gen: 0, flow: 0, argv: args, stdin: None, cache: vec![], out: out::Out::new(source), kinds: vec![], guards: vec![], exc: V::None, handled: vec![], dot: 0, piece: 0, library: None, near: None, in_library: false, hint: None, codes: vec![], src: code, file, code_bytes: 0 });
    let t = parse::parse(code);
    // A file of the same name goes before a module.
    for m in &t.mods { for e in [&b".py"[..], b""] { if *m != b"sys" && *m != b"time" && sys::check_access(&[&dir[..], m, e].concat(), 0).is_ok() { over("a module of its own") } } }
    let c = code::compile(&t); g().syms = t.syms;
    vm::exec(c, regs, 0);
    leave(0)
}
