// Exceptions: their kinds, raising and catching them, and telling of one that nobody caught.
use crate::prelude::*;
use crate::{code::{Code, Op, O}, g, out, over, text, val::*, vm};
use bare::{rt, sys};
use core::{arch::global_asm, ptr};

/// Each with the one it's a kind of.
static KINDS: &[(N, N)] = { use N::*; &[(BaseException, BaseException), (Exception, BaseException), (SystemExit, BaseException), (KeyboardInterrupt, BaseException), (GeneratorExit, BaseException), (ArithmeticError, Exception), (ZeroDivisionError, ArithmeticError), (OverflowError, ArithmeticError), (LookupError, Exception), (IndexError, LookupError), (KeyError, LookupError), (ValueError, Exception), (UnicodeError, ValueError), (TypeError, Exception), (AttributeError, Exception), (NameError, Exception), (UnboundLocalError, NameError), (RuntimeError, Exception), (RecursionError, RuntimeError), (NotImplementedError, RuntimeError), (StopIteration, Exception), (AssertionError, Exception), (OSError, Exception), (FileNotFoundError, OSError), (FileExistsError, OSError), (PermissionError, OSError), (IsADirectoryError, OSError), (NotADirectoryError, OSError), (BrokenPipeError, OSError), (TimeoutError, OSError), (ConnectionError, OSError), (EOFError, Exception), (MemoryError, Exception), (ImportError, Exception), (ModuleNotFoundError, ImportError), (SyntaxError, Exception), (UnicodeDecodeError, UnicodeError), (UnicodeEncodeError, UnicodeError), (JSONDecodeError, ValueError)] };
/// Where every exception keeps these, in the order of their fields.
const ARGS: usize = 0; const WAY: usize = 1; const CONTEXT: usize = 2; const CAUSE: usize = 3;
pub fn class(n: N) -> Option<V> {
    let n = if matches!(n, N::IOError | N::EnvironmentError) { N::OSError } else { n };
    if let Some(k) = g().kinds.borrow().iter().find(|k| k.0 == n) { return Some(k.1.clone()); }
    let up = KINDS.iter().find(|k| k.0 == n)?.1; let base = if up == n { None } else if let Some(V::Class(k)) = class(up) { Some(k) } else { None };
    let more: &[N] = match n { N::OSError => &[N::errno, N::strerror, N::filename], N::SystemExit => &[N::code], N::StopIteration => &[N::value], N::JSONDecodeError => &[N::msg, N::doc, N::pos, N::lineno, N::colno], _ => &[] };
    let mut fields = base.as_ref().map_or_else(|| vec![N::args as u32, N::__traceback__ as u32, N::__context__ as u32, N::__cause__ as u32], |b| b.fields.borrow().clone()); fields.extend(more.iter().map(|n| *n as u32));
    let k = V::Class(Rc::new(Class { name: n as u32, own: vec![], base, fields: fields.into(), exc: true })); g().kinds.borrow_mut().push((n, k.clone())); Some(k)
}
/// One of a kind, with what it was given.
pub fn make(k: &Rc<Class>, args: Vec<V>) -> V {
    // An OSError with a number becomes the kind for that.
    if k.name == N::OSError as u32 && args.len() > 1 { if let V::Int(e) = args[0] { let n = os_kind(e as i32); if n != N::OSError { if let Some(V::Class(k)) = class(n) { return make(&k, args); } } } }
    let o = Obj::new(k.clone());
    if let Some(i) = k.fields.borrow().iter().position(|f| *f == N::code as u32) { o.set(i, args.first().cloned().unwrap_or(V::None)); }
    if let Some(i) = k.fields.borrow().iter().position(|f| *f == N::errno as u32) { for j in 0..3 { o.set(i + j, if args.len() > 1 { args.get(j).cloned().unwrap_or(V::None) } else { V::None }); } }
    let args = if k.fields.borrow().contains(&(N::errno as u32)) && args.len() == 3 { args[..2].to_vec() } else { args }; o.set(ARGS, tuple(args)); V::Obj(o)
}
#[cold]
pub fn failed(k: N, m: String) -> ! { let Some(V::Class(c)) = class(k) else { over("an unknown kind") }; let v = s(&m); drop(m); let e = make(&c, vec![v]); drop(c); throw(e, false) }
/// With something else than text.
#[cold]
pub fn fail_with(k: N, a: Vec<V>) -> ! { let Some(V::Class(c)) = class(k) else { over("an unknown kind") }; let e = make(&c, a); drop(c); throw(e, false) }
/// What the system said about a file.
#[cold]
pub fn os(e: i32, file: &[u8]) -> ! { fail_with(os_kind(e), os_args(e, file)) }
fn os_kind(e: i32) -> N { match e { 2 => N::FileNotFoundError, 17 => N::FileExistsError, 13 | 1 => N::PermissionError, 21 => N::IsADirectoryError, 20 => N::NotADirectoryError, 32 => N::BrokenPipeError, 110 => N::TimeoutError, _ => N::OSError } }
fn os_args(e: i32, file: &[u8]) -> Vec<V> { let mut v = vec![V::Int(e as i64), s(sys::strerr(e))]; if !file.is_empty() { v.push(s(file)); } v }
/// A traceback through a library function needs CPython's frames.
#[cold]
pub fn inside(k: N, a: Vec<V>) -> ! { g().in_library.set(true); fail_with(k, a) }
/// The first bytes of b that aren't text.
#[cold]
pub fn no_text(b: &[u8]) -> ! {
    let e = core::str::from_utf8(b).unwrap_err(); let (i, n) = (e.valid_up_to(), e.error_len()); let c = b[i]; let why = if n.is_none() { "unexpected end of data" } else if (0xC2..0xF5).contains(&c) { "invalid continuation byte" } else { "invalid start byte" };
    let n = n.unwrap_or(b.len() - i); let m = if n == 1 { format!("'utf-8' codec can't decode byte 0x{c:02x} in position {i}: {why}") } else { format!("'utf-8' codec can't decode bytes in position {i}-{}: {why}", i + n - 1) };
    failed(N::UnicodeDecodeError, m)
}
/// A function that the original has in Python runs f. Way: which one, as tell.py numbers them.
pub fn via<R>(way: usize, f: impl FnOnce() -> R) -> R { let g = g(); let at = g.at.get(); g.calls[g.deep.get()].set(at); g.deep.set(g.deep.get() + 1); g.at.set(way); let r = f(); g.deep.set(g.deep.get() - 1); g.at.set(at); r }
/// What the usual kinds of values can do in the original.
static CAN: [(&[u8], &str); 8] = [(&[5, 8], "capitalize casefold center count encode endswith expandtabs find format format_map index isalnum isalpha isascii isdecimal isdigit isidentifier islower isnumeric isprintable isspace istitle isupper join ljust lower lstrip maketrans partition removeprefix removesuffix replace rfind rindex rjust rpartition rsplit rstrip split splitlines startswith strip swapcase title translate upper zfill"), (&[9], "append clear copy count extend index insert pop remove reverse sort"), (&[11], "clear copy fromkeys get items keys pop popitem setdefault update values"), (&[12], "add clear copy difference difference_update discard intersection intersection_update isdisjoint issubset issuperset pop remove symmetric_difference symmetric_difference_update union update"), (&[10], "count index"), (&[2, 3, 27], "as_integer_ratio bit_count bit_length conjugate denominator from_bytes imag is_integer numerator real to_bytes"), (&[4], "as_integer_ratio conjugate from_number fromhex hex imag is_integer real"), (&[1], "")];
/// Whether it's certain that a value has nothing of that name.
pub fn lacks(o: &V, n: u32) -> bool { let n = g().name(n as usize); if n.starts_with(b"__") || matches!(o, V::Dict(d) if d.r().kind != 0) { return false; } if let V::Obj(_) = o { return true; } CAN.iter().find(|c| c.0.contains(&o.tag())).is_some_and(|c| !c.1.split(' ').any(|c| c.as_bytes() == n)) }
#[cold]
pub fn no_attr(o: &V, n: u32) -> ! {
    let name = String::from_utf8_lossy(g().name(n as usize)).into_owned(); if n >= KNOWN.len() as u32 && name.starts_with("__") { over("an attribute") }
    if let V::Class(k) = o { if k.exc || name.starts_with("__") { over("an attribute of a class") } g().dot.set(g().at.get()); fail!(AttributeError, "type object '{}' has no attribute '{name}'", String::from_utf8_lossy(g().name(k.name as usize))) }
    if !lacks(o, n) { over("an attribute") }
    let mut v = vec![s(&name), s(kind(o))]; if let V::Obj(o) = o { let mut k = Some(o.class.clone()); v.extend(o.class.fields.borrow().iter().enumerate().filter(|(i, _)| o.at(*i).is_some()).map(|(_, n)| s(g().name(*n as usize)))); while let Some(c) = k { v.extend(c.own.iter().map(|x| s(g().name(x.0 as usize)))); k = c.base.clone(); } }
    g().hint.set(Some(list(v))); g().dot.set(g().at.get()); fail!(AttributeError, "'{}' object has no attribute '{name}'", kind(o))
}
macro_rules! fail { ($k:ident, $($a:tt)*) => {{ let m = format!($($a)*); $crate::err::failed($crate::val::N::$k, m) }} }
pub(crate) use fail;
/// Whether e is one of kind k.
pub fn fits(e: &V, k: &V) -> bool {
    match (e, k) { (_, V::Tuple(k)) => k.iter().any(|k| fits(e, k)), (V::Obj(o), V::Class(k)) => { if !k.exc { fail!(TypeError, "catching classes that do not inherit from BaseException is not allowed") } let mut c = Some(o.class.clone()); while let Some(x) = c { if x.is(k) { return true; } c = x.base.clone(); } false } _ => fail!(TypeError, "catching classes that do not inherit from BaseException is not allowed") }
}
fn args(o: &Obj) -> Option<Tup> { if let Some(V::Tuple(t)) = o.at(ARGS) { Some(t) } else { None } }
/// Whether a class was there before the script.
pub fn own(k: &Rc<Class>) -> bool { g().kinds.borrow().iter().any(|x| matches!(&x.1, V::Class(c) if c.is(k))) }
pub fn is_type(n: N) -> bool { matches!(n, N::str | N::int | N::float | N::bool | N::list | N::dict | N::set | N::tuple | N::range | N::enumerate | N::zip | N::map | N::filter | N::object | N::frozenset | N::reversed | N::type_) }
/// As str() shows it.
pub fn show(o: &Obj) -> Vec<u8> {
    let get = |n: N| o.field(n as u32).filter(|v| !matches!(v, V::None));
    if let (Some(e), Some(t)) = (get(N::errno), get(N::strerror)) { let mut r = format!("[Errno {}] ", String::from_utf8_lossy(&text::string(&e))).into_bytes(); r.extend(text::string(&t)); if let Some(f) = get(N::filename) { r.extend(b": "); r.extend(text::repr(&f)); } return r; }
    match args(o).as_deref().unwrap_or_default() { [] => vec![], [a] => if class(N::KeyError).is_some_and(|k| fits(&V::Obj(o.clone()), &k)) { text::repr(a) } else { text::string(a) }, a => text::repr(&tuple(a.to_vec())) }
}
pub fn repr(o: &Obj) -> Vec<u8> { let t = args(o); let a = t.as_deref().unwrap_or_default(); let mut r = g().name(o.class.name as usize).to_vec(); if a.len() == 1 { r.push(b'('); r.extend(text::repr(&a[0])); r.push(b')'); } else { r.extend(text::repr(&tuple(a.to_vec()))); } r }

// ---- up and away ----
/// The registers that functions leave alone, and the stack, as they were.
#[repr(C)]
pub struct Back { r: [u64; 7], deep: usize, top: *mut V, handled: usize, gen: usize }
global_asm!(
    // py_guard(f, x, back): f(x), and 0. If that jumps back: 1.
    ".globl py_guard", "py_guard:", "mov [rdx], rbx", "mov [rdx+8], rbp", "mov [rdx+16], r12", "mov [rdx+24], r13", "mov [rdx+32], r14", "mov [rdx+40], r15", "mov [rdx+48], rsp",
    "sub rsp, 8", "mov rax, rdi", "mov rdi, rsi", "call rax", "add rsp, 8", "xor eax, eax", "ret",
    ".globl py_back", "py_back:", "mov rbx, [rdi]", "mov rbp, [rdi+8]", "mov r12, [rdi+16]", "mov r13, [rdi+24]", "mov r14, [rdi+32]", "mov r15, [rdi+40]", "mov rsp, [rdi+48]", "mov eax, 1", "ret");
#[allow(improper_ctypes)]
extern "C" { fn py_guard(f: extern "C" fn(*mut u8), x: *mut u8, b: *mut Back) -> usize; fn py_back(b: *const Back) -> !; }
/// Whether f(x) came to its end. What it held when it didn't stays where it is; its registers are cleared.
pub unsafe fn guard(f: extern "C" fn(*mut u8), x: *mut u8, keep: *mut V) -> bool {
    let mut b = Back { r: [0; 7], deep: g().deep.get(), top: g().top.get(), handled: g().handled.borrow().len(), gen: g().gen.get() }; g().guards.borrow_mut().push(&mut b);
    let bad = py_guard(f, x, &mut b); g().guards.borrow_mut().pop(); if bad == 0 { return true; }
    let end = g().top.get(); g().deep.set(b.deep); g().top.set(b.top); g().gen.set(b.gen); g().handled.borrow_mut().truncate(b.handled); let mut p = keep; while p < end { vm::clear(p); *(p as *mut u8) = 0; p = p.add(1); }
    false
}
/// Again: it goes on from where it was caught.
#[cold]
pub fn throw(e: V, again: bool) -> ! {
    let V::Obj(o) = &e else { over("raising such a thing") }; let g = g(); let base = g.guards.borrow().last().map_or(0, |b| unsafe { (**b).deep });
    if g.gen.get() > base && class(N::StopIteration).is_some_and(|k| fits(&e, &k)) { over("the end of something in a generator") }
    if g.in_library.take() { g.library.replace(Some(o.clone())); } if let Some(h) = g.hint.take() { g.near.replace(Some((o.clone(), h))); }
    if let (false, Some(V::Obj(h))) = (again, g.handled.borrow().last()) { if !h.is(o) && !matches!(o.at(CONTEXT), Some(V::Obj(_))) { o.set(CONTEXT, V::Obj(h.clone())); } }
    // The calls between the one that catches it and here, then those it came through before.
    let mut way: Vec<V> = (base..g.deep.get()).map(|i| V::Int(g.calls[i].get() as i64)).collect(); if !again { way.push(V::Int(g.at.get() as i64)); g.piece.set(usize::MAX); }
    if let Some(V::Tuple(t)) = o.at(WAY) { way.extend_from_slice(&t); } o.set(WAY, tuple(way));
    let guard = g.guards.borrow().last().copied();
    match guard { Some(b) => { g.exc.set(e); unsafe { py_back(b) } } None => alone(e) }
}
pub fn raise(x: V, y: V, mode: u16) -> ! {
    if mode == 2 { if let V::None = x { let Some(e) = g().handled.borrow().last().cloned() else { fail!(RuntimeError, "No active exception to reraise") }; g().handled.borrow_mut().pop(); throw(e, true) } throw(x, true) }
    let make = |x: V, mode: u16| match x { V::Class(k) if k.exc => vm::call(&V::Class(k), vec![], vec![]), V::Obj(o) if o.class.exc => V::Obj(o), _ => fail!(TypeError, "{}", if mode == 3 { "exception causes must derive from BaseException" } else { "exceptions must derive from BaseException" }) };
    let e = make(x, 0); if mode == 1 { let V::Obj(o) = &e else { over("raising such a thing") }; o.set(CAUSE, if let V::None = y { V::Bool(false) } else { make(y, 3) }); } throw(e, false)
}

// ---- when nobody catches it ----
fn alone(e: V) -> ! {
    let V::Obj(o) = &e else { over("raising such a thing") };
    if let Some(c) = o.field(N::code as u32) { crate::quit(&c) }
    // The original says it best, if it needs no time to get there again.
    if g().out.borrow().cheap() { over("an exception") }
    let d = Shared::new(Dict::new()); let put = |k: &str, v: V| d.m().put(s(k), v);
    put("src", V::Str(Str::new(g().src))); put("file", s(&g().file)); put("exc", told(o)); put("out", s(g().out.borrow_mut().take_stdout()));
    let mut t = vec![]; crate::json::write_plain(&V::Dict(d.clone()), &mut t);
    // The helper formats a traceback from data. It never runs the script.
    let fd = sys::memfd_create(c"exc", 9); // CLOEXEC | NOEXEC_SEAL
    if fd < 3 || t.len() as u64 > sys::limit(1).unwrap_or(0) || sys::write_all(fd, &t).is_err() ||
        sys::lseek(fd, 0, 0) != 0 { over("no traceback buffer") }
    out::commit();
    if unsafe { sys::dup2(fd, 0) } != 0 { bare::cli::die(1, &[b"cannot deliver traceback"]); }
    let a = [b"python3\0".as_ptr(), b"-ISc\0".as_ptr(), concat!(include_str!("tell.py"), "\0").as_ptr(), ptr::null()];
    for f in crate::ORIGINALS { unsafe { sys::execve(f.as_ptr(), a.as_ptr(), rt::envp()); } }
    bare::cli::die(1, &[b"cannot start traceback formatter"])
}
/// All that's to be told of an exception: its kind, text, way, and what led to it.
fn told(o: &Obj) -> V {
    let d = Shared::new(Dict::new()); let put = |k: &str, v: V| d.m().put(s(k), v); let name = g().name(o.class.name as usize);
    put("type", s(if o.class.name == N::JSONDecodeError as u32 { [b"json.decoder.", name].concat() } else { name.to_vec() })); put("text", s(show(o)));
    let mut f = vec![]; if let Some(V::Tuple(t)) = o.at(WAY) { for p in t.iter() { if let V::Int(p) = p { frames(*p as *const Op, &mut f); } } } put("frames", list(f));
    for (k, i) in [("cause", CAUSE), ("context", CONTEXT)] { match o.at(i) { Some(V::Obj(x)) => put(k, told(&x)), Some(V::Bool(_)) => put("quiet", V::Bool(true)), _ => {} } }
    if g().library.borrow().as_ref().is_some_and(|r| r.is(o)) { over("a library traceback") }
    if let Some((x, names)) = &*g().near.borrow() { if x.is(o) { put("near", names.clone()); } }
    V::Dict(d)
}
/// Where an instruction is: lines, places in them, and the function's name.
fn frames(p: *const Op, f: &mut Vec<V>) {
    if (p as usize) < 64 { return f.push(V::Int(p as i64)); }
    let Some(c) = g().codes.borrow().iter().find(|c| c.ops.as_ptr_range().contains(&p)).copied() else { return }; let pc = (p.addr() - c.ops.as_ptr().addr()) / size_of::<Op>(); let src = g().src;
    let mut one = |at: (u32, u32), n: V| { let (a, b) = (at.0 as usize, (at.1 as usize).min(src.len())); let line = |i: usize| src[..i].iter().filter(|c| **c == b'\n').count() as i64 + 1; let col = |i: usize| (i - src[..i].iter().rposition(|c| *c == b'\n').map_or(0, |k| k + 1)) as i64; f.push(list(vec![V::Int(line(a)), V::Int(line(b)), V::Int(col(a)), V::Int(col(b)), n])); };
    let name = if c.def == 0 { s("<module>") } else if c.name >= u32::MAX - 1 { s(c.full.rsplit('.').next().unwrap()) } else { s(g().name(c.name as usize)) };
    let mut at = c.pos[pc]; let o = &c.ops[pc]; if g().dot.get() == p as usize { if let Some(d) = c.dots.iter().find(|d| d.0 as usize == pc) { at = d.1; } } if o.o == O::Format { if let Some(x) = c.formats[o.c as usize].get(g().piece.get()) { at = x.3; } }
    match c.gens.iter().filter(|g| g.0 <= pc && pc < g.1 && !matches!(o.o, O::Sum | O::Best)).min_by_key(|g| g.1 - g.0) { Some(x) => { one(x.2, name); one(at, s("<genexpr>")); } None => one(at, name) }
}
/// The name of a value's kind, as errors have it.
pub fn kind(v: &V) -> String {
    match v { V::None => "NoneType", V::Bool(_) => "bool", V::Int(_) | V::Big(_) => "int", V::Float(_) => "float", V::Short(..) | V::Str(_) => "str", V::List(_) => "list", V::Tuple(_) => "tuple", V::Dict(d) => match d.r().kind { 1 => "Counter", 2 => "collections.defaultdict", _ => "dict" }, V::Set(_) => "set", V::Range(_) => "range", V::Fun(_) => "function", V::Bytes(_) => "bytes", V::Path(_) => "PosixPath", V::Mod(_) => "module", V::Class(_) => "type", V::Fn(Mo::Builtin, n) if is_type(*n) => "type", V::Fn(Mo::Builtin, N::Path | N::Counter | N::defaultdict | N::OrderedDict) | V::Fn(Mo::Environ, _) => over("a kind of value"), V::Fn(..) => "builtin_function_or_method", V::Obj(o) => return String::from_utf8_lossy(g().name(o.class.name as usize)).into_owned(), V::File(_) => "_io.TextIOWrapper", V::Match(_) => "re.Match", V::Re(_) => "re.Pattern", V::View(w) => match w.1 { N::keys => "dict_keys", N::values => "dict_values", _ => "dict_items" }, _ => over("a kind of value") }.to_string()
}
pub fn unset(c: &Code, slot: u16) -> ! {
    let Some(n) = c.names.iter().find(|n| n.1 == slot as u32) else { over("an unset name") }; let t = String::from_utf8_lossy(g().name(n.0 as usize)).into_owned();
    let has = |c: &Code| -> Vec<V> { c.names.iter().map(|n| s(g().name(n.0 as usize))).collect() }; let m = g().codes.borrow().last().copied().unwrap();
    // Names that are close to it are only known here.
    let mut v = vec![s(&t), s("")]; if let Some(c) = g().codes.borrow().iter().find(|c| c.ops.as_ptr_range().contains(&(g().at.get() as *const Op))) { if c.def != 0 { v.extend(has(c)); } } v.extend(m.names.iter().filter(|n| !matches!(unsafe { &*g().base.add(n.1 as usize) }, V::Undef)).map(|n| s(g().name(n.0 as usize)))); g().hint.set(Some(list(v)));
    if c.def != 0 && !c.class { fail!(UnboundLocalError, "cannot access local variable '{t}' where it is not associated with a value") } fail!(NameError, "name '{t}' is not defined")
}
