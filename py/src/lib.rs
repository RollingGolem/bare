// Python for batch scripts. Unsupported operations hand off with the original input and no published effects.
#![no_std]
#![deny(unsafe_code)]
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
#[allow(unsafe_code)]
mod math;
#[allow(unsafe_code)]
mod text;
mod val;
mod vm;
use val::*;

use core::{cell::{Cell, OnceCell, RefCell}, sync::atomic::{AtomicPtr, Ordering::Relaxed}};

#[repr(C)]
struct All {
    syms: RefCell<Vec<&'static [u8]>>,
    stack: OnceCell<Box<[vm::Slot]>>,
    top: Cell<*mut V>,
    // The JIT addresses calls relative to deep.
    deep: Cell<usize>,
    calls: [Cell<usize>; vm::DEEP + 8],
    at: Cell<usize>,
    saved: [Cell<u64>; 32],
    gen: Cell<usize>,
    argv: Vec<V>,
    stdin: OnceCell<V>,
    cache: RefCell<Vec<(Vec<u8>, Rc<re::Re>)>>,
    out: RefCell<out::Out>,
    kinds: RefCell<Vec<(N, V)>>,
    guard: Cell<Option<usize>>,
    exc: Cell<V>,
    handled: RefCell<Vec<V>>,
    dot: Cell<usize>,
    piece: Cell<usize>,
    library: RefCell<Option<Obj>>,
    near: RefCell<Option<(Obj, V)>>,
    in_library: Cell<bool>,
    reporting: Cell<bool>,
    hint: Cell<Option<V>>,
    codes: RefCell<Vec<&'static code::Code>>,
    src: &'static [u8],
    file: Vec<u8>,
    code_bytes: Cell<usize>,
}
impl All {
    #[inline(always)]
    fn stack(&self) -> &[vm::Slot] { self.stack.get().unwrap() }
    #[inline(always)]
    fn index(&self, p: *mut V) -> usize {
        let bytes = p.addr().checked_sub(self.stack().as_ptr().addr()).unwrap();
        assert!(bytes.is_multiple_of(size_of::<vm::Slot>()));
        bytes / size_of::<vm::Slot>()
    }
    #[inline(always)]
    fn tail(&self, p: *mut V) -> &[vm::Slot] { &self.stack()[self.index(p)..] }
    #[inline(always)]
    fn globals(&self) -> &[vm::Slot] { &self.stack()[1..] }
    fn name(&self, i: usize) -> &'static [u8] { self.syms.borrow()[i] }
    fn intern(&self, k: &[u8]) -> u32 {
        let mut names = self.syms.borrow_mut();
        if let Some(i) = names.iter().position(|s| *s == k) { return i as u32; }
        let i = names.len();
        names.push(k.to_vec().leak());
        i as u32
    }
}
static ALL: AtomicPtr<All> = AtomicPtr::new(core::ptr::null_mut());
static ARGS: bare::thread::Lock<Option<&'static [&'static [u8]]>> = bare::thread::Lock::new(None);
/// The second is for before ours takes its name.
pub static ORIGINALS: [&[u8]; 2] = [b"/usr/libexec/bare/python3\0", b"/usr/bin/python3.15\0"];
#[inline(always)]
#[expect(unsafe_code, reason = "one process-lifetime VM shared with generated code on its owner thread")]
fn g() -> &'static All {
    // main installs one leaked instance. The VM and JIT run on this thread only.
    unsafe { ALL.load(Relaxed).as_ref().unwrap() }
}
/// Snapshot batch input without changing the file offset or draining a pipe.
fn input() -> &'static fs::Snapshot {
    if sys::do_fstat(0).is_some_and(|s| fs::kind(&s) == sys::S_IFREG) { files::ordinary(0); }
    Box::leak(Box::new(fs::Snapshot::read(0, 64 << 20).unwrap_or_else(|| over("live or large stdin"))))
}

/// Leaves it to the original.
#[cold]
fn over(why: &str) -> ! {
    if out::committed() { cli::die(1, &[b"cannot restart after I/O: ", why.as_bytes()]); }
    if rt::getenv(b"BARE_PY_ONLY").is_some() {
        let started = !ALL.load(Relaxed).is_null() && g().syms.try_borrow().is_ok_and(|s| !s.is_empty());
        let _ = sys::write_all(2, format!("not done here{}: {why}\n", if started { ", on the way" } else { "" }).as_bytes());
        sys::_exit(125);
    }
    let args = ARGS.with(|a| a.unwrap());
    for f in ORIGINALS { bare::proc::exec(f, args); }
    cli::die(127, &[b"no Python to leave this to"])
}
fn leave(st: i32) -> ! { out::commit(); cli::exit(st) }
fn quit(v: &V) -> ! { leave(match v { V::None => 0, V::Int(i) => *i as i32, V::Bool(b) => *b as i32, _ => over("a SystemExit message") }) }
pub fn main(args: &[&'static [u8]]) -> i32 {
    let argv = &*args.to_vec().leak();
    if !ARGS.with(|a| { if a.is_some() { false } else { *a = Some(argv); true } }) { return 125; }
    bare::RESCUE.with(|r| *r = Some(|| over("a mistake of ours")));
    if !sys::stdio_open() { over("closed standard stream") }
    // Its rules are those of 3.15, and its text is UTF-8.
    if bare::path::readlink(b"/usr/libexec/bare/python3").is_ok_and(|p| !p.ends_with(b"python3.15")) { over("another version") }
    if fs::privileged() { over("a privileged process") }
    let ctype = [&b"LC_ALL"[..], b"LC_CTYPE", b"LANG"].iter().filter_map(|n| rt::getenv(n)).find(|v| !v.is_empty()).unwrap_or(b"C").to_ascii_lowercase(); if !(ctype.ends_with(b"utf-8") || ctype.ends_with(b"utf8") || matches!(&ctype[..], b"c" | b"posix")) { over("another encoding") }
    for n in ["PYTHONPATH", "PYTHONSTARTUP", "PYTHONWARNINGS", "PYTHONIOENCODING", "PYTHONINSPECT", "PYTHONHOME", "PYTHONOPTIMIZE"] { if rt::getenv(n.as_bytes()).is_some_and(|v| !v.is_empty()) { over("a setting") } }
    if rt::getenv(b"PYTHONUNBUFFERED").is_some_and(|v| !v.is_empty()) { over("unbuffered output") }
    let mut i = 1;
    let (mut code, mut dir, mut name, mut file) = (None, vec![], &b"-"[..], b"<stdin>".to_vec());
    while i < argv.len() {
        let a = argv[i];
        if a == b"-c" { if i + 1 >= argv.len() { over("an option") } code = Some(argv[i + 1]); name = b"-c"; file = b"<string>".to_vec(); i += 2; break; }
        if a == b"-" { i += 1; break; }
        if a.first() != Some(&b'-') {
            let Ok(fd) = files::input_file(a) else { over("a non-regular or missing script") };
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
    let mut args = vec![files::utf8(name.to_vec())]; args.extend(argv[i.min(argv.len())..].iter().map(|a| files::utf8(a.to_vec())));
    ALL.store(Box::into_raw(Box::new(All {
        syms: RefCell::default(), stack: OnceCell::new(), top: Cell::new(core::ptr::null_mut()), deep: Cell::new(0),
        calls: [const { Cell::new(0) }; vm::DEEP + 8], at: Cell::new(0), saved: Default::default(),
        gen: Cell::new(0), argv: args,
        stdin: OnceCell::new(), cache: RefCell::default(), out: RefCell::new(out::Out::new(source)),
        kinds: RefCell::default(), guard: Cell::new(None), exc: Cell::new(V::None), handled: RefCell::default(),
        dot: Cell::new(0), piece: Cell::new(0), library: RefCell::default(), near: RefCell::default(),
        in_library: Cell::new(false), reporting: Cell::new(false), hint: Cell::new(None), codes: RefCell::default(), src: code, file,
        code_bytes: Cell::new(0),
    })), Relaxed);
    let t = parse::parse(code);
    // A file of the same name goes before a module.
    for m in &t.mods { for e in [&b".py"[..], b""] { if *m != b"sys" && *m != b"time" && sys::check_access(&[&dir[..], m, e].concat(), 0).is_ok() { over("a module of its own") } } }
    let c = code::compile(&t); g().syms.replace(t.syms);
    // The module runs once. Bound every nested call by the widest function.
    let widest = g().codes.borrow().iter().filter(|k| k.def != 0).map(|k| k.regs + 1).max().unwrap_or(0);
    let n = 1 + c.regs + widest * (vm::DEEP + 8);
    let stack = g().stack.get_or_init(|| registers(n));
    if vm::exec(c, vm::Frame::new(c, stack), 0).is_err() { over("an uncaught exception") }
    leave(0)
}

/// Touch only the pages used by real calls. Slot is a transparent Cell of
/// repr(u8) V, whose zero tag is the fieldless Undef.
#[expect(unsafe_code, reason = "initializing every potential call frame faults in the entire stack")]
fn registers(n: usize) -> Box<[vm::Slot]> {
    unsafe { Box::new_zeroed_slice(n).assume_init() }
}
