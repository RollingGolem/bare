// Python for the scripts that agents write: short ones that change files, sum up JSON and search text. Nothing leaves it before
// the end, neither output nor files. So whenever something comes up that it doesn't know, or goes wrong, the original
// runs the script from the start instead, and says what there is to say.
#![no_std]
#![no_main]
#![allow(static_mut_refs)]
#[macro_use]
extern crate alloc;
use bare::prelude;
use bare::{cli, rt, sys};
use prelude::*;
mod asm;
mod builtin;
mod code;
mod files;
mod json;
mod parse;
mod re;
mod iter;
mod jit;
mod text;
mod val;
mod vm;
use val::*;
bare::program!(main, false);

pub struct All {
    pub syms: Vec<&'static [u8]>, /** The module's registers, and where the next function's may begin. */ pub base: *mut V, pub top: *mut V, pub deep: usize, /** Where a generator stopped. */ pub pause: usize,
    pub argv: Vec<V>, pub out: Vec<u8>, pub err: Vec<u8>, /** Files to be written, in order. */ pub files: Vec<(Vec<u8>, Rc<Vec<u8>>)>, pub stdin: Option<Vec<u8>>, pub cache: Vec<(Vec<u8>, Rc<re::Re>)>,
}
static mut ALL: Option<All> = None;
static mut ARGS: Vec<&'static [u8]> = vec![];
static mut ENVP: *const *const u8 = core::ptr::null();
/// All that came in on stdin, script or not. The original gets it again.
static mut CAME: Option<Vec<u8>> = None;
pub fn g() -> &'static mut All { unsafe { ALL.as_mut().unwrap_unchecked() } }
pub fn came() -> &'static [u8] { unsafe { CAME.get_or_insert_with(|| { let mut b = vec![]; if sys::read_all(0, &mut b).is_err() { cli::exit(1) } b }) } }

/// Leaves it to the original.
#[cold]
pub fn over(why: &str) -> ! {
    unsafe {
        if rt::getenv(b"BARE_PY_ONLY").is_some() { let _ = sys::write_all(2, format!("not done here: {why}\n").as_bytes()); sys::_exit(125); }
        if let Some(b) = &CAME { let fd = sys::memfd_create(b"stdin\0".as_ptr(), 0); let _ = sys::write_all(fd, b); sys::lseek(fd, 0, 0); sys::dup2(fd, 0); if fd > 0 { sys::close(fd); } }
        let v: Vec<Vec<u8>> = ARGS.iter().map(|a| sys::cstr(a)).collect(); let mut p: Vec<*const u8> = v.iter().map(|a| a.as_ptr()).collect(); p.push(core::ptr::null());
        for f in [&b"/usr/libexec/bare/python3\0"[..], b"/usr/bin/python3\0"] { sys::execve(f.as_ptr(), p.as_ptr(), ENVP); }
        cli::die(127, &[b"no Python to leave this to"])
    }
}
/// Everything that waited: files, then output.
pub fn leave(st: i32) -> ! {
    let g = g();
    for (p, b) in &g.files {
        let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o666) };
        if fd < 0 || sys::write_all(fd, b).is_err() { cli::die(1, &[p, b": ", &sys::strerr(sys::errno())]) }
        unsafe { sys::close(fd) };
    }
    let bad = sys::write_all(1, &g.out).is_err(); let _ = sys::write_all(2, &g.err);
    cli::exit(if bad { 120 } else { st })
}
unsafe fn main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32 {
    ENVP = envp; ARGS = cli::args(argc, argv);
    bare::RESCUE.with(|r| *r = Some(|| over("a mistake of ours")));
    cli::locale();
    for n in ["PYTHONPATH", "PYTHONSTARTUP", "PYTHONWARNINGS", "PYTHONIOENCODING", "PYTHONINSPECT", "PYTHONHOME", "PYTHONOPTIMIZE"] { if rt::getenv(n.as_bytes()).is_some_and(|v| !v.is_empty()) { over("a setting") } }
    let mut i = 1;
    let (mut code, mut dir, mut name) = (None, vec![], &b"-"[..]);
    while i < ARGS.len() {
        let a = ARGS[i];
        if a == b"-c" { if i + 1 >= ARGS.len() { over("an option") } code = Some(ARGS[i + 1]); name = b"-c"; i += 2; break; }
        if a == b"-" { i += 1; break; }
        if a.first() != Some(&b'-') { let Ok(b) = sys::read_file(a) else { over("a missing script") }; code = Some(b.leak()); name = a; dir = match a.iter().rposition(|c| *c == b'/') { Some(k) => a[..k + 1].to_vec(), None => vec![] }; i += 1; break; }
        if !matches!(a, b"-u" | b"-B" | b"-s" | b"-S" | b"-E" | b"-I") { over("an option") }
        i += 1;
    }
    let code = match code { Some(c) => c, None => { if sys::isatty(0) == 1 { over("a terminal") } let c = came(); CAME = Some(c.to_vec()); let c: &'static [u8] = c.to_vec().leak(); c } };
    if core::str::from_utf8(code).is_err() || code.contains(&0) || code.starts_with(b"#") && code[..code.len().min(200)].windows(6).any(|w| w == b"coding") { over("another encoding") }
    let mut args = vec![files::utf8(name.to_vec())]; args.extend(ARGS[i.min(ARGS.len())..].iter().map(|a| files::utf8(a.to_vec())));
    // Pages of it exist once they're used.
    let regs = rt::call(9, 0, 1 << 28, 3, 0x4022, usize::MAX, 0) as *mut V; // mmap, NORESERVE
    ALL = Some(All { syms: vec![], base: regs, top: regs, deep: 0, pause: usize::MAX, argv: args, out: vec![], err: vec![], files: vec![], stdin: None, cache: vec![] });
    let t = parse::parse(code);
    // A file of the same name goes before a module.
    for m in &t.mods { for e in [&b".py\0"[..], b"\0"] { if *m != b"sys" && *m != b"time" && sys::access([&dir[..], m, e].concat().as_ptr(), 0) == 0 { over("a module of its own") } } }
    let c = code::compile(&t); g().syms = t.syms;
    vm::exec(c, regs, 0);
    leave(0)
}
