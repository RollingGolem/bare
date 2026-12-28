// File and directory changes. Only preflight may hand the invocation back.
use crate::*;
use bare::cli::{Long, Options};

type Args<'a> = &'a [&'static [u8]];
const CWD: i32 = -100;
const O_DIRECTORY: i32 = 0o200000;
const O_NOFOLLOW: i32 = 0o400000;
const O_PATH: i32 = 0o10000000;
const AT_EMPTY_PATH: usize = 0x1000;
const EBADF: i32 = 9;
const EACCES: i32 = 13;
const EEXIST: i32 = 17;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EROFS: i32 = 30;
const ESTALE: i32 = 116;
const S_IFLNK: u32 = 0o120000;

macro_rules! opts {
    ($args:expr, $needs:literal $(, $name:literal $code:literal $takes:literal)* $(,)?) => {
        Options::new($args, $needs, b"", &[$(Long($name, $code as u32, $takes),)* Long("help", 256, 0), Long("version", 257, 0)], usage1)
    };
}
fn option(o: &mut Options, help: &[u8]) -> Option<(u32, Option<&'static [u8]>)> {
    match o.next() {
        Some((256, _)) => { cli::write(&[b"Usage: ", cli::name(), b" ", help].concat()); cli::exit(0) }
        Some((257, _)) => cli::exit(about()),
        other => other,
    }
}
fn usage_error(m: &[&[u8]]) -> ! { say(m); usage1() }
fn operands(a: &[&[u8]]) { if a.is_empty() { usage_error(&[b"missing operand"]); } }
fn quoted(s: &[u8]) -> Vec<u8> { let mut o = vec![]; quote(s, Style::Locale, &mut o); o }
struct Verbose { out: cli::Out, terminal: bool }
impl Verbose {
    fn new() -> Self { Self { out: cli::Out::new(), terminal: unsafe { sys::isatty(1) } != 0 } }
    fn name(&mut self, path: &[u8]) { quote(path, Style::ShellEscapeAlways, &mut self.out.buf); }
    fn newline(&mut self) {
        self.out.put(b"\n");
        if self.terminal { self.out.flush(); }
    }
    fn notice(&mut self, action: &[u8], path: &[u8]) {
        self.out.put(cli::name());
        self.out.put(action);
        self.name(path);
        self.newline();
    }
}
impl Drop for Verbose { fn drop(&mut self) { self.out.flush(); } }
fn space(s: &[u8]) -> &[u8] { &s[s.iter().take_while(|c| matches!(c, b' ' | 9..=13)).count()..] }
fn trim(p: &[u8]) -> &[u8] { &p[..p.iter().rposition(|&c| c != b'/').map_or(p.len().min(1), |i| i + 1)] }
fn join(dir: &[u8], file: &[u8]) -> Vec<u8> {
    let sep: &[u8] = if dir.ends_with(b"/") || dir.is_empty() { b"" } else { b"/" };
    [dir, sep, file].concat()
}
type Id = (u64, u64);
fn id(st: &sys::Stat) -> Id { (st.dev, st.ino) }
fn same(a: &sys::Stat, b: &sys::Stat) -> bool { id(a) == id(b) }
fn result(r: isize) -> Result<i32, i32> { if r < 0 { Err(-r as i32) } else { Ok(r as i32) } }
// An invalid descriptor tests the flag support without touching a file.
fn access_supported() -> bool {
    unsafe { sys::faccessat(-1, c"".as_ptr().cast(), 0, AT_EMPTY_PATH as i32 | 0x200) < 0 && sys::errno() == EBADF }
}

struct Fd(i32);
impl Drop for Fd { fn drop(&mut self) { if self.0 >= 0 { unsafe { sys::close(self.0) }; } } }
impl Fd {
    fn close(mut self) -> Result<(), i32> {
        let fd = core::mem::replace(&mut self.0, -1);
        if unsafe { sys::close(fd) } == 0 { Ok(()) } else { Err(sys::errno()) }
    }
}
fn openat(d: i32, p0: &[u8], flags: i32, mode: u32) -> Result<Fd, i32> {
    let fd = Fd(result(unsafe { rt::call(257, d as usize, p0.as_ptr() as usize, (flags | sys::O_CLOEXEC) as usize, mode as usize, 0, 0) })?);
    if fd.0 >= 3 { return Ok(fd); }
    // With stderr closed, an error message must never land in the file being changed.
    result(unsafe { rt::call(72, fd.0 as usize, sys::F_DUPFD_CLOEXEC as usize, 3, 0, 0, 0) }).map(Fd)
}
fn pin(d: i32, p0: &[u8], expected: Id) -> Result<Fd, i32> {
    let fd = openat(d, p0, O_PATH | O_NOFOLLOW, 0)?;
    if id(&sys::do_fstat(fd.0).ok_or_else(sys::errno)?) != expected { return Err(ESTALE); }
    Ok(fd)
}
fn parent(p: &[u8]) -> Result<(Fd, &[u8]), i32> {
    match rt::memrchr(p, b'/') {
        Some(i) if i + 1 < p.len() => Ok((openat(CWD, &sys::cstr(&p[..=i]), O_PATH | O_DIRECTORY, 0)?, &p[i+1..])),
        _ => Ok((Fd(CWD), p)),
    }
}
fn mkdirat(d: i32, p0: &[u8], mode: u32) -> Result<i32, i32> {
    result(unsafe { rt::call(258, d as usize, p0.as_ptr() as usize, mode as usize, 0, 0, 0) })
}
fn unlinkat(d: i32, p0: &[u8], dir: bool) -> Result<i32, i32> {
    result(unsafe { rt::call(263, d as usize, p0.as_ptr() as usize, if dir { 0x200 } else { 0 }, 0, 0, 0) })
}
fn linkat(src0: &[u8], d: i32, dest0: &[u8], symbolic: bool, follow: bool) -> Result<i32, i32> {
    let (src, dst) = (src0.as_ptr() as usize, dest0.as_ptr() as usize);
    result(unsafe { if symbolic { rt::call(266, src, d as usize, dst, 0, 0, 0) }
                    else { rt::call(265, CWD as usize, src, d as usize, dst, if follow { 0x400 } else { 0 }, 0) } })
}

fn any_name(fd: i32, mut visit: impl FnMut(&[u8]) -> bool) -> Result<bool, i32> {
    let mut buf = [0u8; 16 << 10];
    loop {
        let n = result(unsafe { rt::call(217, fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) })?;
        if n == 0 { return Ok(false); }
        if sys::entries(&buf[..n as usize]).any(|(_, _, p)| visit(p)) { return Ok(true); }
    }
}

fn simple(args: Args, link: bool) -> i32 {
    let mut o = opts!(args, b"");
    if let Some((c, _)) = option(&mut o, if link { b"FILE1 FILE2\nMake FILE2 a hard link to FILE1.\n" } else { b"FILE\nRemove one file name.\n" }) { o.invalid(c); }
    let a = o.free;
    operands(&a);
    let n = 1 + link as usize;
    if a.len() < n { usage_error(&[b"missing operand after ", &quoted(a[0])]); }
    if a.len() > n { usage_error(&[b"extra operand ", &quoted(a[n])]); }
    let p = sys::cstr(a[0]);
    if link {
        if let Err(e) = linkat(&p, CWD, &sys::cstr(a[1]), false, false) { die(1, &[b"cannot create link ", &named(a[1]), b" to ", &named(a[0]), b": ", &sys::strerr(e)]); }
    } else if let Err(e) = unlinkat(CWD, &p, false) { die(1, &[b"cannot unlink ", &named(a[0]), b": ", &sys::strerr(e)]); }
    0
}

mod create;
mod temp;
mod truncate;
mod remove;
mod ln;

pub fn main(args: &[&'static [u8]]) -> i32 {
    match cli::base(args[0]) {
        b"mkdir" | b"mkfifo" | b"mknod" => create::main(args),
        b"rmdir" => remove::rmdir(args),
        b"rm" => remove::rm(args),
        b"ln" => ln::main(args),
        b"link" => simple(args, true),
        b"unlink" => simple(args, false),
        b"mktemp" => temp::main(args),
        b"truncate" => truncate::main(args),
        _ => 127,
    }
}

fn english() -> bool {
    let lang = [b"LC_ALL".as_slice(), b"LC_MESSAGES", b"LANG"].iter().find_map(|k| rt::getenv(k).filter(|s| !s.is_empty())).unwrap_or(b"C");
    matches!(lang.split(|c| matches!(c, b'_' | b'.' | b'@')).next(), Some(b"C" | b"POSIX" | b"en"))
}
struct Questions(i32);
impl Questions {
    fn ask(&mut self, parts: &[&[u8]]) -> bool {
        if sys::write_all(2, &[cli::name(), b": ", &parts.concat(), b"? "].concat()).is_err() { self.0 = 1; return false; }
        let mut first = None;
        let mut c = 0;
        // Leave following lines for later prompts or the caller.
        loop {
            match read(0, &mut c, 1) {
                1 if c != b'\n' => { first.get_or_insert(c); }
                n if n < 0 => { self.0 = n as i32; return false; }
                _ => return matches!(first, Some(b'y' | b'Y')),
            }
        }
    }
    fn failed(&self) -> bool {
        if self.0 == -EBADF { say(&[b"error closing file: ", &sys::strerr(EBADF)]); }
        else if self.0 < 0 { say(&[b"error closing file"]); }
        self.0 != 0
    }
}
fn choice(arg: &[u8], option: &[u8], groups: &[&[&[u8]]]) -> usize {
    let mut matches = groups.iter().enumerate().filter(|(_, g)| g.iter().any(|s| s.starts_with(arg)));
    let first = matches.next();
    if let Some((k, _)) = first { if matches.next().is_none() { return k; } }
    say(&[if first.is_some() { b"ambiguous" } else { b"invalid" }, b" argument ", &quoted(arg), b" for ", &quoted(option)]);
    let mut help = b"Valid arguments are:\n".to_vec();
    for group in groups {
        help.extend(b"  - ");
        for (i, s) in group.iter().enumerate() { if i != 0 { help.extend(b", "); } help.extend(quoted(s)); }
        help.push(b'\n');
    }
    let _ = sys::write_all(2, &help);
    usage1()
}
