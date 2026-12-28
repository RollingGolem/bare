// Commands whose operands are values.
use crate::{about, die, say, usage, usage1};
use bare::{cli::{self, Long, Options, Out, quote as q}, locale, prelude::*, quote::{quote, Style}, rt, sys};

mod test;
mod arithmetic;
mod expr;
mod format;
mod printf;
mod ext;
mod seq;
mod numfmt;
use core::cmp::Ordering;

type Word = &'static [u8];

pub fn main(args: &[&'static [u8]]) -> i32 {
    let name = cli::base(args[0]);
    let posix = rt::getenv(b"POSIXLY_CORRECT").is_some();
    if args.len() == 2 && name != b"test" && !(name == b"echo" && posix) {
        let opt = args[1];
        let matches = |s: &[u8]| opt == s || name == b"expr" && opt.len() > 2 && s.starts_with(opt);
        if matches(b"--help") { return help(); }
        if matches(b"--version") { about(); return (name == b"false") as i32; }
    }
    let rest = &args[1..];
    match name {
        b"true" => 0,
        b"false" => 1,
        b"echo" => echo(rest, posix),
        b"yes" => yes(args),
        b"expr" => expr::run(args),
        b"printf" => printf::run(args, posix),
        b"seq" => seq::run(args),
        b"numfmt" => numfmt::run(args),
        b"test" | b"[" => test::run(args, name == b"["),
        _ => cli::original(args),
    }
}

#[cold]
fn help() -> i32 {
    let name = cli::base(cli::name());
    let text = match name {
        b"true" => " [ARG]...\nExit successfully.",
        b"false" => " [ARG]...\nExit unsuccessfully.",
        b"echo" => " [-neE]... [STRING]...\nPrint the strings separated by spaces. -n omits the newline, -e enables and -E disables backslash escapes.",
        b"yes" => " [STRING]...\nPrint the strings separated by spaces, or y, repeatedly.",
        b"printf" => " FORMAT [ARGUMENT]...\nRepeat FORMAT with successive arguments. Use %diouxX for integers, %aAeEfFgG for floating point, %c or %s for text, %b for backslash escapes and %q for shell quoting.",
        b"expr" => " EXPRESSION\nUse a separate argument for each operator and operand. In increasing precedence:\n  |   &   < <= = != >= >   + -   * / %   :\n  match STRING REGEXP, substr STRING POS LENGTH, index STRING CHARS, length STRING, + TOKEN, ( EXPR )",
        b"[" => " EXPRESSION ]\nReturn 0 for true, 1 for false, 2 for invalid expressions. Also invoked as test EXPRESSION.\n  -n -z STRING, STRING = != < > STRING, INTEGER -eq -ne -lt -le -gt -ge INTEGER\n  -bcdefghkLNOGprSsuwx FILE, -t FD, FILE -ef -nt -ot FILE, ! EXPR, -a, -o, ( EXPR )",
        b"seq" => " [OPTION]... [FIRST [INCREMENT]] LAST\nPrint a sequence, starting and stepping by 1 by default.\n  -f, --format=FORMAT     floating-point format\n  -s, --separator=STRING  between numbers instead of newline\n  -w, --equal-width       pad with leading zeros",
        _ => " [OPTION]... [NUMBER]...\nReformat numbers from arguments or standard input.\n  --from=UNIT, --to=UNIT   none, si, iec, iec-i or auto (input only)\n  --from-unit=N, --to-unit=N, --suffix=STRING, --unit-separator=STRING\n  --format=FORMAT, --padding=N, --grouping\n  --round=up|down|from-zero|towards-zero|nearest\n  -d, --delimiter=X, --field=RANGES, --header[=N], -z, --zero-terminated\n  --invalid=abort|fail|warn|ignore, --debug",
    };
    cli::write(&[b"Usage: ", cli::name(), text.as_bytes(), b"\n  --help     display this help\n  --version  display version information\n"].concat());
    (name == b"false") as i32
}

fn bad(st: i32, msg: &[&[u8]]) -> ! { say(msg); usage(st) }

// GNU diagnostics flush stdout first, retaining any error until close.
struct Output { stream: Out, error: bool }
impl core::ops::Deref for Output {
    type Target = Out;
    fn deref(&self) -> &Out { &self.stream }
}
impl core::ops::DerefMut for Output { fn deref_mut(&mut self) -> &mut Out { &mut self.stream } }
impl Output {
    fn new() -> Self { Self { stream: Out::new(), error: false } }
    #[cold]
    fn report(&mut self, msg: &[&[u8]]) {
        self.error |= sys::write_all(1, &self.stream.buf).is_err();
        self.stream.buf.clear();
        say(msg);
    }
    fn finish(&mut self) {
        self.flush();
        if self.error { die(1, &[b"write error"]) }
    }
    #[cold]
    fn fail(&mut self, msg: &[&[u8]]) -> ! { self.report(msg); self.finish(); cli::exit(1) }
}

fn yes(args: &[Word]) -> i32 {
    let mut p = Options::new(args, b"", b"", &[Long("help", 256, 0), Long("version", 257, 0)], usage1);
    if let Some((k, _)) = p.next() { return match k { 256 => help(), 257 => about(), _ => p.invalid(k) }; }
    if p.free.is_empty() { p.free.push(b"y"); }
    let line = p.free.iter().map(|a| a.len() + 1).sum::<usize>();
    let len = ((128 << 10) / line).max(1) * line;
    let mut b = Vec::with_capacity(len);
    for s in p.free { b.extend_from_slice(s); b.push(b' '); }
    b[line - 1] = b'\n';
    let write = |s: &[u8]| if let Err(e) = sys::write_all(1, s) { die(1, &[b"standard output: ", &sys::strerr(e)]) };
    write(&b);
    while b.len() < len { b.extend_from_within(..b.len().min(len - b.len())); }
    // Keep one immutable block in a private pipe. tee can copy its page references indefinitely.
    if sys::do_fstat(1).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFIFO) && len <= 128 << 10 {
        if let Some((r, w)) = sys::pipe() {
            const F_SETPIPE_SZ: i32 = 1031;
            unsafe { sys::fcntl(1, F_SETPIPE_SZ, 512 << 10); }
            if unsafe { sys::fcntl(w, F_SETPIPE_SZ, len as i32) } >= len as i32 && sys::write_all(w, &b).is_ok() {
                loop {
                    let n = unsafe { sys::tee(r, 1, len, 0) };
                    if n <= 0 { break; }
                    let rem = n as usize % line;
                    if rem != 0 { write(&b[rem..line]); }
                }
            }
            unsafe { sys::close(r); sys::close(w); }
        }
    }
    loop { write(&b); }
}

fn echo(mut args: &[Word], posix: bool) -> i32 {
    let (mut nl, mut esc) = (true, false);
    if !posix || args.first().copied() == Some(b"-n") {
        while let Some(opt) = args.first().and_then(|a| a.strip_prefix(b"-")) {
            if opt.is_empty() || !opt.iter().all(|c| b"neE".contains(c)) { break; }
            for &c in opt { if c == b'n' { nl = false; } else { esc = c == b'e'; } }
            args = &args[1..];
        }
    }
    let mut out = Output::new();
    for (i, a) in args.iter().enumerate() {
        if i != 0 { out.buf.push(b' '); }
        if esc || posix { if !escaped(a, true, &mut out) { nl = false; break; } } else { out.put(a); }
    }
    if nl { out.buf.push(b'\n'); }
    out.finish();
    0
}

// echo -e and printf %b. A \c stops all output, including subsequent arguments.
fn escaped(mut s: &[u8], echo: bool, out: &mut Output) -> bool {
    while let Some(i) = rt::memchr(s, b'\\') {
        out.put(&s[..i]);
        let n = escape(&s[i..], true, echo, out);
        if n == 0 { return false; }
        s = &s[i + n..];
    }
    out.put(s);
    true
}

fn escape(s: &[u8], octal_zero: bool, echo: bool, out: &mut Output) -> usize {
    let Some(&c) = s.get(1) else { out.buf.push(b'\\'); return 1 };
    let mut i = 2;
    let b = match c {
        b'c' => return 0,
        b'a' => 7, b'b' => 8, b'e' => 27, b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9, b'v' => 11,
        b'\\' => c, b'"' if !echo => c,
        b'0'..=b'7' => {
            let mut n = c - b'0';
            let end = 4 + (octal_zero && c == b'0') as usize;
            while i < end && matches!(s.get(i), Some(b'0'..=b'7')) { n = n << 3 | (s[i] - b'0'); i += 1; }
            n
        }
        b'x' | b'u' | b'U' if !echo || c == b'x' => {
            let digits = match c { b'x' => 2, b'u' => 4, _ => 8 };
            let mut v = 0;
            while i < digits + 2 && i < s.len() {
                let Some(d) = (s[i] as char).to_digit(16) else { break };
                v = v << 4 | d;
                i += 1;
            }
            if echo && i == 2 { out.buf.push(b'\\'); c }
            else if i == 2 || c != b'x' && i < digits + 2 {
                out.fail(&[b"missing hexadecimal number in escape"])
            } else if c == b'x' { v as u8 } else {
                if (0xd800..=0xdfff).contains(&v) {
                    out.fail(&[b"invalid universal character name ", format!("\\{}{:0digits$x}", c as char, v).as_bytes()])
                }
                if v < 128 || locale::cur(0).utf8 && v <= 0x10ffff { locale::push_utf8(&mut out.buf, v); }
                else if v <= 0xffff { out.buf.extend(format!("\\u{v:04X}").bytes()); }
                else { out.buf.extend(format!("\\U{v:08X}").bytes()); }
                return i;
            }
        }
        _ => { out.buf.push(b'\\'); c }
    };
    out.buf.push(b);
    i
}

fn collate(a: &[u8], b: &[u8]) -> Ordering {
    let loc = locale::cur(1);
    if loc.iso && a != b { locale::compare(a, b, loc) } else { a.cmp(b) }
}

fn space(c: u8) -> bool { c.is_ascii_whitespace() || c == 11 }

// Decimal comparisons need neither a machine word limit nor a big integer allocation.
#[derive(Clone, Copy)]
struct Integer<'a> { neg: bool, digits: &'a [u8] }
impl<'a> Integer<'a> {
    fn parse(s: &'a [u8]) -> Option<Self> {
        let digits = s.strip_prefix(b"-").unwrap_or(s);
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) { return None; }
        let digits = &digits[digits.iter().position(|&c| c != b'0').unwrap_or(digits.len())..];
        Some(Self { neg: !digits.is_empty() && s[0] == b'-', digits })
    }
    fn cmp(self, b: Self) -> Ordering {
        let n = self.digits.len().cmp(&b.digits.len()).then_with(|| self.digits.cmp(b.digits));
        b.neg.cmp(&self.neg).then(if self.neg { n.reverse() } else { n })
    }
}
