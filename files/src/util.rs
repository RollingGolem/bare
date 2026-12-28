// util-linux process, lock and dictionary commands.
use bare::{cli::{self, Long, Options}, prelude::*, proc, rt, sys};
use crate::say;
use core::fmt::Write;

mod flock;
mod ionice;
mod kill;
mod look;
mod taskset;

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];

pub fn main(args: &[&'static [u8]]) -> i32 {
    finish(match tool() {
        b"flock" => flock::run(args),
        b"ionice" => ionice::run(args),
        b"kill" => kill::run(args),
        b"look" => look::run(args),
        b"setsid" => setsid(args),
        b"taskset" => taskset::run(args),
        _ => 127,
    })
}
fn tool() -> Arg { cli::base(cli::name()) }
fn bad() -> i32 { if tool() == b"flock" { 64 } else { 1 } }
fn warn(code: i32, msg: &[&[u8]]) -> i32 {
    if sys::write_all(2, &[tool(), b": ", &msg.concat(), b"\n"].concat()).is_err() { 1 } else { code }
}
fn die(code: i32, msg: &[&[u8]]) -> ! { cli::exit(finish(warn(code, msg))) }
fn usage() -> ! {
    let r = sys::write_all(2, &[b"Try '", tool(), b" --help' for more information.\n"].concat());
    cli::exit(finish(if r.is_ok() { bad() } else { 1 }))
}
fn mistake(msg: Arg) -> ! { say(&[msg]); usage() }
const fn opt(s: &'static str, c: u8, n: u8) -> Long { Long(s, c as u32, n) }
const HELP: Long = opt("help", b'h', 0);
const VERSION: Long = opt("version", b'V', 0);
fn options<'a>(args: Args<'a>, needs: Arg, long: &'static [Long]) -> Options<'a> {
    let mut o = Options::new(args, needs, b"", long, usage);
    if tool() != b"look" { o.strict = true; }
    o
}

// Check deferred close failures without closing either standard descriptor.
fn finish(status: i32) -> i32 {
    for fd in [1, 2] {
        let copy = unsafe { sys::fcntl(fd, sys::F_DUPFD, 0) };
        if copy < 0 || unsafe { sys::close(copy) } < 0 {
            let e = sys::errno();
            if e == 9 { continue; }
            if fd == 2 { return 1; }
            if e != 32 { cli::write_error(e); }
        }
    }
    status
}
fn buffer_size() -> usize {
    let Some(st) = sys::do_fstat(1) else { return 8192 };
    if st.mode & sys::S_IFMT == 0o020000 && unsafe { sys::isatty(1) != 0 } { return 0; }
    (st.blksize as usize).clamp(1, 8192)
}
fn buffered(n: usize, size: usize) -> usize { if n == 0 || size == 0 { 0 } else { (n - 1) % size + 1 } }
fn output(s: &[u8]) {
    if let Err(e) = sys::write_all(1, s) {
        if tool() == b"look" && s.len() > buffer_size() {
            say(&[b"stdout: ", &sys::strerr(e)]);
            cli::write_error(0);
        }
        // util-linux ignores EBADF and a broken pipe at the final flush.
        if !matches!(e, 9 | 32) { cli::write_error(e); }
    }
}
fn info(c: u8, help: Arg) -> i32 {
    if c == b'h' { output(help); }
    else { output(&[tool(), concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with util-linux 2.42.4\n").as_bytes()].concat()); }
    0
}

// A diagnostic may precede earlier lines still buffered on redirected stdout.
#[derive(Default)]
struct Lines { text: String, size: Option<usize>, failed: bool }
impl Lines {
    fn line(&mut self) {
        self.text.push('\n');
        let n = self.text.len() - buffered(self.text.len(), *self.size.get_or_insert_with(buffer_size));
        if n > 0 {
            self.failed |= sys::write_all(1, &self.text.as_bytes()[..n]).is_err();
            self.text.drain(..n);
        }
    }
    fn finish(self, status: i32) -> i32 {
        if self.failed { cli::write_error(0); }
        output(self.text.as_bytes());
        status
    }
}

fn trim(s: &[u8]) -> &[u8] { &s[s.iter().take_while(|&&c| c == b' ' || (9..=13).contains(&c)).count()..] }
fn digits(s: &mut &[u8], base: u32) -> Result<u64, i32> {
    let mut n = 0u64;
    let len = s.len();
    while let Some(d) = s.first().and_then(|&c| (c as char).to_digit(base)) {
        n = n.checked_mul(base as u64).and_then(|n| n.checked_add(d as u64)).ok_or(34)?;
        *s = &s[1..];
    }
    if len == s.len() { Err(22) } else { Ok(n) }
}

fn parse(s: &[u8], what: &[u8]) -> Result<i32, i32> {
    let (sign, mut part) = match trim(s) {
        [b'-', d @ ..] => (-1, d), [b'+', d @ ..] => (1, d), d => (1, d),
    };
    let range = match digits(&mut part, 10) {
        Ok(n) => {
            let value = sign * n as i128;
            if part.is_empty() {
                if let Ok(x) = i32::try_from(value) { return Ok(x); }
            }
            part.is_empty() || i64::try_from(value).is_err()
        }
        Err(e) => e == 34,
    };
    Err(warn(bad(), &[what, b": '", s, if range { b"': Numerical result out of range" } else { b"'" }]))
}
fn number(s: &[u8], what: &[u8]) -> i32 { parse(s, what).unwrap_or_else(|code| cli::exit(finish(code))) }

fn execute(cmd: Args, keep_locale_errno: bool) -> ! {
    let mut e = crate::exec::exec(cmd, None, None);
    // A single oversized PATH entry can leave errno unchanged.
    if e == 0 && keep_locale_errno { e = crate::exec::locale_errno(); }
    let why = sys::strerr(e);
    let msg: &[&[u8]] = &[b"failed to execute ", cmd[0], b": ", &why];
    if tool() == b"flock" { crate::die(if e == 12 { 71 } else { 69 }, msg); }
    die(if e == sys::ENOENT { 127 } else { 126 }, msg)
}

fn setsid(args: Args) -> i32 {
    const LONG: &[Long] = &[opt("ctty", b'c', 0), opt("fork", b'f', 0), opt("wait", b'w', 0), VERSION, HELP];
    let (mut ctty, mut fork, mut wait) = (false, false, false);
    let mut o = options(args, b"", LONG);
    while let Some((c, _)) = o.next() {
        match c as u8 {
            b'c' => ctty = true,
            b'f' => fork = true,
            b'w' => wait = true,
            b'h' | b'V' => return info(c as u8, b"Usage: setsid [options] <program> [<argument>...]\nRun a program in a new session.\n  -c, --ctty  make standard input the controlling terminal\n  -f, --fork  always fork\n  -w, --wait  wait for a forked child and return its status\n  -h, --help  show help\n  -V, --version  show version\n"),
            _ => o.invalid(c),
        }
    }
    if o.free.is_empty() { mistake(b"no command specified"); }
    if fork || unsafe { rt::call(111, 0, 0, 0, 0, 0, 0) == sys::getpid() as isize } {
        let pid = unsafe { sys::fork() };
        if pid < 0 { die(1, &[b"fork: ", &sys::strerr(sys::errno())]); }
        if pid > 0 {
            if !wait { return 0; }
            let mut status = 0;
            if unsafe { sys::waitpid(-1, &mut status, 0) } != pid { die(1, &[b"wait: ", &sys::strerr(sys::errno())]); }
            if status & 127 == 0 { return status >> 8; }
            // setsid reports the raw wait status and glibc's last locale lookup error.
            die(status, &[format!("child {pid} did not exit normally: ").as_bytes(), &sys::strerr(crate::exec::locale_errno())]);
        }
    }
    let r = unsafe { rt::call(112, 0, 0, 0, 0, 0, 0) }; // setsid
    if r < 0 { die(1, &[b"setsid failed: ", &sys::strerr(-r as i32)]); }
    if ctty {
        let r = unsafe { rt::call(16, 0, 0x540e, 1, 0, 0, 0) }; // TIOCSCTTY
        if r < 0 { die(1, &[b"failed to set the controlling terminal: ", &sys::strerr(-r as i32)]); }
    }
    execute(&o.free, true)
}
