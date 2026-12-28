// xargs: runs a command with arguments from its input.
use crate::{about, named};
use bare::{cli::{self, Long, Options}, prelude::*, proc::{self, Batch}, quote::{quote, Style}, rt, sys};

const HELP: &[u8] = b"Usage: xargs [OPTION]... [COMMAND [ARGUMENT]...]
Runs COMMAND, by default echo, with its ARGUMENTs and as many more from standard input as fit.
In the input, blanks and line ends separate; quotation marks and backslashes keep them.

  -0, --null                 arguments end in 0 bytes, and nothing in them is special
  -d, --delimiter=CHAR       the same with another character
  -a, --arg-file=FILE        reads FILE; standard input stays as it is for COMMAND
  -n, --max-args=N           at most N arguments for each command
  -L, --max-lines=N          at most N lines; -l is -L 1
  -s, --max-chars=N          at most N bytes with COMMAND; -x, --exit ends if that isn't enough
  -I TEXT                    one command for each line, which takes the place of TEXT in ARGUMENTs
  -i, --replace[=TEXT]       the same; {} by default
  -P, --max-procs=N          N commands at the same time; as many as there are with 0
      --process-slot-var=VAR   which of them it is, for COMMAND in VAR
  -r, --no-run-if-empty      nothing without arguments
  -E END, -e[END], --eof[=END]   stops at the argument END
  -t, --verbose              shows commands;  -p, --interactive  asks about each
  -o, --open-tty             commands read from the terminal
      --show-limits          how long commands may be
      --help, --version
Exit status: 0; 123 if a command failed, 124 if one ended with 255, 125 if one was killed,
126 if it can't be run, 127 if there is none, 1 for other errors.
";
const fn l(c: u8) -> u32 { c as u32 }
const LONG: &[Long] = &[Long("null", l(b'0'), 0), Long("arg-file", l(b'a'), 1), Long("delimiter", l(b'd'), 1), Long("eof", l(b'e'), 2), Long("replace", l(b'i'), 2), Long("max-lines", l(b'l'), 2), Long("max-args", l(b'n'), 1), Long("open-tty", l(b'o'), 0), Long("interactive", l(b'p'), 0), Long("no-run-if-empty", l(b'r'), 0), Long("max-chars", l(b's'), 1), Long("verbose", l(b't'), 0), Long("show-limits", 256, 0), Long("exit", l(b'x'), 0), Long("max-procs", l(b'P'), 1), Long("process-slot-var", 257, 1), Long("help", 258, 0), Long("version", 259, 0)];
fn usage() -> ! { let _ = sys::write_all(2, &[b"Try '", cli::name(), b" --help' for more information.\n"].concat()); cli::exit(1) }
fn number(a: &[u8], of: u32, min: i64, max: i64) -> i64 {
    let t = a.trim_ascii_start();
    let d = t.strip_prefix(b"+").or(t.strip_prefix(b"-")).unwrap_or(t);
    let of = [of as u8];
    if d.is_empty() || !d.iter().all(|c| c.is_ascii_digit()) { cli::say(&[b"invalid number \"", a, b"\" for -", &of, b" option"]); usage() }
    let n = d.iter().fold(0i64, |n, c| n.saturating_mul(10).saturating_add((c - b'0') as i64)) * if t[0] == b'-' { -1 } else { 1 };
    if n < min { cli::say(&[b"value ", a, b" for -", &of, b" option should be >= ", min.to_string().as_bytes()]); if of[0] != b's' { usage() } return min; }
    if n > max { cli::say(&[b"value ", a, b" for -", &of, b" option should be <= ", max.to_string().as_bytes()]); return max; }
    n
}
fn delimiter(s: &[u8]) -> u8 {
    match s {
        [c] => *c,
        [b'\\', b'x' | b'0'..=b'7', ..] => {
            let (base, r) = if s[1] == b'x' { (16, &s[2..]) } else { (8, &s[1..]) };
            let digits = r.iter().take_while(|c| (**c as char).is_digit(base)).count();
            let n = r[..digits].iter().fold(0u32, |n, c| n.saturating_mul(base) + (*c as char).to_digit(base).unwrap());
            match digits == r.len() {
                true if n < 256 => n as u8,
                true => cli::die(1, &[b"Invalid escape sequence ", s, b" in input delimiter specification; character values must not exceed ", if base == 16 { b"ff" } else { b"377" }, b"."]),
                _ => cli::die(1, &[b"Invalid escape sequence ", s, b" in input delimiter specification; trailing characters ", &r[digits..], b" not recognised."]),
            }
        }
        [b'\\', c] => match c { b'a' => 7, b'b' => 8, b'f' => 12, b'n' => b'\n', b'r' => 13, b't' => 9, b'v' => 11, b'\\' => *c, _ => cli::die(1, &[b"Invalid escape sequence ", s, b" in input delimiter specification."]) },
        [b'\\', ..] => cli::die(1, &[b"Invalid escape sequence ", s, b" in input delimiter specification."]),
        _ => cli::die(1, &[b"Invalid input delimiter specification ", s, b": the delimiter must be either a single character or an escape sequence starting with \\."]),
    }
}
/// How arguments are shared out: as many as fit, by number, by lines, or one line for each command in place of a text.
#[derive(Clone, Copy, PartialEq)]
enum By { Room, Count(usize), Lines(usize), Text }
struct Input { fd: i32, buf: Vec<u8>, at: usize, end: Option<u8>, stop: Option<&'static [u8]>, warned: bool, /** Whole lines are arguments. */ lines: bool, max: usize, /** Nothing else is on this line yet. */ first: bool }
enum Got { /** An argument, and whether it ends a line. */ Item(bool), End, Wrong(Vec<u8>) }
impl Input {
    fn fill(&mut self) -> bool {
        self.buf.clear();
        self.at = 0;
        if self.buf.capacity() == 0 { self.buf.reserve(64 << 10); }
        loop {
            let n = unsafe { sys::read(self.fd, self.buf.as_mut_ptr(), self.buf.capacity()) };
            if n < 0 && sys::errno() == sys::EINTR { continue; }
            if n > 0 { unsafe { self.buf.set_len(n as usize) }; }
            return n > 0;
        }
    }
    /// The next argument.
    fn next(&mut self, o: &mut Vec<u8>) -> Got {
        o.clear();
        if let Some(end) = self.end {
            let mut any = false;
            loop {
                if self.at == self.buf.len() && !self.fill() { if any && end != 0 { cut(o); } return if any { Got::Item(true) } else { Got::End }; }
                any = true;
                let r = &self.buf[self.at..];
                let k = sys::find_byte(r, end);
                o.extend_from_slice(&r[..k.unwrap_or(r.len())]);
                self.at += k.map_or(r.len(), |k| k + 1);
                if o.len() > self.max { return Got::Wrong(b"argument line too long".to_vec()); }
                if k.is_some() { if end != 0 { cut(o); } return Got::Item(true); }
            }
        }
        let (mut quote, mut any, mut escaped, mut blank) = (0u8, false, false, false);
        loop {
            if self.at == self.buf.len() && !self.fill() {
                if o.is_empty() { return Got::End; }
                if quote != 0 { return Got::Wrong(format!("unmatched {} quote; by default quotes are special to xargs unless you use the -0 option", if quote == b'"' { "double" } else { "single" }).into_bytes()); }
                break;
            }
            let r = &self.buf[self.at..];
            // Ordinary characters all at once.
            if quote == 0 && !escaped && any {
                let n = r.iter().take_while(|c| !matches!(**c, b' ' | b'\t' | b'\n' | b'"' | b'\'' | b'\\' | 0)).count();
                if n > 0 { o.extend_from_slice(&r[..n]); self.at += n; blank = false; if o.len() > self.max { return Got::Wrong(b"argument line too long".to_vec()); } continue; }
            }
            let c = r[0];
            self.at += 1;
            if c == 0 && !self.warned { self.warned = true; cli::say(&[b"WARNING: a NUL character occurred in the input.  It cannot be passed through in the argument list.  Did you mean to use the --null option?"]); }
            if escaped { o.push(c); escaped = false; }
            else if quote != 0 {
                if c == quote { quote = 0; } else if c == b'\n' { return Got::Wrong(format!("unmatched {} quote; by default quotes are special to xargs unless you use the -0 option", if quote == b'"' { "double" } else { "single" }).into_bytes()); } else { o.push(c); }
            } else {
                match c {
                    b'\n' => { if any { return self.done(o, !blank); } self.first = true; }
                    b' ' | b'\t' if !self.lines => { if any { return self.done(o, false); } }
                    b' ' | b'\t' if !any => {}
                    b'"' | b'\'' => { quote = c; any = true; }
                    b'\\' => { escaped = true; any = true; }
                    _ => { o.push(c); any = true; }
                }
            }
            blank = matches!(c, b' ' | b'\t');
            if o.len() > self.max { return Got::Wrong(b"argument line too long".to_vec()); }
        }
        cut(o);
        // Without a line end, only what stands alone on its line can be END.
        if self.first && self.stop == Some(&o[..]) { Got::End } else { Got::Item(true) }
    }
    fn done(&mut self, o: &mut Vec<u8>, line: bool) -> Got { cut(o); self.first = line; if self.stop.map_or(false, |s| s == &o[..]) { return Got::End; } Got::Item(line) }
}
/// C strings end at a 0 byte.
fn cut(o: &mut Vec<u8>) { if let Some(k) = sys::find_byte(o, 0) { o.truncate(k); } }
struct Runner { batch: Batch, max: usize, running: Vec<Option<i32>>, slot: Option<Vec<u8>>, env: Vec<Vec<u8>>, show: bool, ask: bool, tty: bool, input: i32, failed: bool, any: bool }
impl Runner {
    /// Waits for a command to end. False if none runs.
    fn wait(&mut self) -> bool {
        if self.running.iter().all(|r| r.is_none()) { return false; }
        let (pid, st) = proc::wait(-1);
        if pid < 0 { self.running.clear(); return false; }
        let Some(r) = self.running.iter_mut().find(|r| **r == Some(pid)) else { return true };
        *r = None;
        let name = |s: &Runner| { let a = &s.batch.fixed; a.first().map_or(vec![], |a| a[..a.len() - 1].to_vec()) };
        if st & 127 != 0 { let n = name(self); self.quit(125, &[&n, b": terminated by signal ", (st & 127).to_string().as_bytes()]); }
        match st >> 8 & 255 { 0 => {} 255 => { let n = name(self); self.quit(124, &[&n, b": exited with status 255; aborting"]) } _ => self.failed = true }
        true
    }
    fn quit(&mut self, st: i32, m: &[&[u8]]) -> ! { cli::say(m); self.finish(st) }
    fn finish(&mut self, st: i32) -> ! { while self.running.iter().any(|r| r.is_some()) { let (pid, _) = proc::wait(-1); if pid < 0 { break; } for r in &mut self.running { if *r == Some(pid) { *r = None; } } } cli::exit(st) }
    fn run(&mut self) {
        self.any = true;
        let argv = self.batch.argv();
        if self.show || self.ask {
            let mut t = vec![];
            for (i, a) in argv[..argv.len() - 1].iter().enumerate() { if i > 0 { t.push(b' '); } quote(&unsafe { sys::from_c(*a) }, Style::ShellEscape, &mut t); }
            t.extend_from_slice(if self.ask { b"?..." } else { b"\n" });
            if self.ask {
                let fd = unsafe { sys::open(b"/dev/tty\0".as_ptr(), sys::O_CLOEXEC, 0) };
                if fd < 0 { t.truncate(t.len() - 4); let _ = sys::write_all(2, &t); let e = sys::strerr(sys::errno()); self.quit(1, &[b"failed to open /dev/tty for reading: ", &e]); }
                let _ = sys::write_all(2, &t);
                let (mut c, mut yes, mut n) = ([0u8], false, 0);
                while unsafe { sys::read(fd, c.as_mut_ptr(), 1) } == 1 && c[0] != b'\n' { if n == 0 { yes = c[0] | 32 == b'y'; } n += 1; }
                unsafe { sys::close(fd) };
                if !yes { self.batch.clear(); return; }
            } else { let _ = sys::write_all(2, &t); }
        }
        while self.max > 0 && self.running.iter().filter(|r| r.is_some()).count() >= self.max { self.wait(); }
        let k = self.running.iter().position(|r| r.is_none()).unwrap_or_else(|| { self.running.push(None); self.running.len() - 1 });
        let mut env: Vec<*const u8> = vec![];
        let var;
        let envp = if let Some(s) = &self.slot {
            var = [s, &b"="[..], k.to_string().as_bytes(), b"\0"].concat();
            env.extend(self.env.iter().map(|e| e.as_ptr()));
            env.push(var.as_ptr());
            env.push(core::ptr::null());
            env.as_ptr()
        } else { unsafe { rt::ENVP } };
        let input = if self.tty {
            let fd = unsafe { sys::open(b"/dev/tty\0".as_ptr(), sys::O_CLOEXEC, 0) };
            // GNU's child aborts before exec. Preserve the exit status without crashing.
            if fd < 0 { let e = sys::strerr(sys::errno()); self.quit(125, &[&named(b"/dev/tty"), b": ", &e]); }
            fd
        } else { self.input };
        let r = proc::start(&argv, envp, -1, [input, -1]);
        if self.tty { unsafe { sys::close(input) }; }
        match r {
            Ok(pid) => self.running[k] = Some(pid),
            Err(e) => { let n = unsafe { sys::from_c(argv[0]) }; self.quit(if e == 2 { 127 } else { 126 }, &[b"failed to run command ", &named(&n), b": ", &sys::strerr(e)]) }
        }
        self.batch.clear();
        if self.max == 1 { self.wait(); }
    }
}
pub fn main(args: &[&'static [u8]]) -> i32 {
    // What the kernel takes for arguments and environment, less some room.
    let mut lim = [0u64; 2];
    unsafe { sys::getrlimit(3, &mut lim) };
    let total = (lim[0] / 4).clamp(4096, 6 << 20) as usize;
    let mut env = 0;
    unsafe { let mut e = rt::ENVP; while !(*e).is_null() { env += sys::strlen(*e) + 1; e = e.add(1); } }
    let most = total.saturating_sub(env + 2048).max(4096); // for -s; GNU's tells --show-limits less
    let (mut by, mut end, mut stop, mut file, mut limit) = (By::Room, None, None, None, Batch::LIMIT.min(most));
    let (mut text, mut exit, mut empty, mut limits) = (&b"{}"[..], false, true, false);
    let mut r = Runner { batch: Batch::new(vec![], 0), max: 1, running: vec![], slot: None, env: vec![], show: false, ask: false, tty: false, input: -1, failed: false, any: false };
    let mut p = Options::new(args, b"adEILnPs", b"eil", LONG, usage);
    p.strict = true;
    let set = |by: &mut By, new: By, name: &str| {
        let old = match (*by, new) { (By::Count(_), By::Lines(_) | By::Text) => "--max-args", (By::Lines(_), By::Count(_) | By::Text) => "--max-lines", (By::Text, By::Count(_) | By::Lines(_)) => "--replace", _ => { *by = new; return } };
        // -n 1 goes with -I.
        if (*by, new) == (By::Text, By::Count(1)) { return; }
        cli::say(&[format!("warning: options {} and {} are mutually exclusive, ignoring previous {} value", old, name, old).as_bytes()]);
        *by = new;
    };
    while let Some((c, a)) = p.next() {
        let arg = a.unwrap_or(b"");
        match c {
            256 => limits = true,
            257 => { if arg.contains(&b'=') { cli::die(1, &[b"option --process-slot-var may not be set to a value which includes `='"]); } r.slot = Some(arg.to_vec()); }
            258 => { cli::write(HELP); return 0; }
            259 => return about(),
            _ => match c as u8 {
                b'0' => end = Some(0), b'd' => end = Some(delimiter(arg)), b'a' => file = Some(arg),
                b'E' => stop = Some(arg).filter(|a| !a.is_empty()), b'e' => stop = a,
                b'I' => { set(&mut by, By::Text, "--replace/-I/-i"); text = arg; }
                b'i' => { set(&mut by, By::Text, "--replace/-I/-i"); text = a.unwrap_or(b"{}"); }
                b'L' => { let n = number(arg, c, 1, i64::MAX); set(&mut by, By::Lines(n as usize), "-L"); }
                b'l' => { let n = a.map_or(1, |a| number(a, c, 1, i64::MAX)); set(&mut by, By::Lines(n as usize), "--max-lines/-l"); }
                b'n' => { let n = number(arg, c, 1, i64::MAX); set(&mut by, By::Count(n as usize), "--max-args/-n"); }
                b's' => limit = number(arg, c, 1, most as i64) as usize,
                b'P' => r.max = number(arg, c, 0, i32::MAX as i64) as usize,
                b'o' => r.tty = true, b'p' => { r.ask = true; r.show = true; } b't' => r.show = true, b'r' => empty = false, b'x' => exit = true,
                _ => p.invalid(c),
            },
        }
    }
    let cmd: Vec<&[u8]> = if p.free.is_empty() { vec![b"echo"] } else { p.free.clone() };
    if end.is_some() && stop.is_some() { cli::say(&[b"warning: the -E option has no effect if -0 or -d is used.\n"]); }
    let mut input = Input { fd: 0, buf: vec![], at: 0, end, stop, warned: false, lines: by == By::Text, max: 0, first: true };
    if let Some(f) = file.filter(|f| *f != b"-") {
        input.fd = unsafe { sys::open(sys::cstr(f).as_ptr(), sys::O_CLOEXEC, 0) };
        if input.fd < 0 { cli::die(1, &[b"Cannot open input file ", &named(f), b": ", &sys::strerr(sys::errno())]); }
    } else {
        // Commands get nothing to read, and don't take our input.
        input.fd = sys::dup_high(0);
        if input.fd < 0 { input.fd = 0; }
        r.input = unsafe { sys::open(b"/dev/null\0".as_ptr(), sys::O_CLOEXEC, 0) };
    }
    if r.slot.is_some() { unsafe { let mut e = rt::ENVP; let k = [r.slot.as_ref().unwrap(), &b"="[..]].concat(); while !(*e).is_null() { let s = sys::from_c(*e); if !s.starts_with(&k) { r.env.push(sys::cstr(&s)); } e = e.add(1); } } }
    if limits {
        let t = format!("Your environment variables take up {} bytes\nPOSIX upper limit on argument length (this system): {}\nPOSIX smallest allowable upper limit on argument length (all systems): 4096\nMaximum length of command we could actually use: {}\nSize of command buffer we are actually using: {}\nMaximum parallelism (--max-procs must be no greater): 2147483647\n", env, most, most.saturating_sub(env), limit);
        let _ = sys::write_all(2, t.as_bytes());
        if unsafe { sys::isatty(0) } == 1 { let _ = sys::write_all(2, b"\nExecution of xargs will continue now, and it will try to read its input and run commands; if this is not what you wanted to happen, please type the end-of-file keystroke.\n"); }
    }
    if by == By::Text && text.is_empty() { cli::die(1, &[b"command too long"]); }
    let fixed: Vec<Vec<u8>> = cmd.iter().map(|a| sys::cstr(a)).collect();
    r.batch = Batch::new(if by == By::Text { vec![] } else { fixed.clone() }, limit);
    let size: usize = fixed.iter().map(|a| a.len()).sum();
    if by == By::Text && size > limit { cli::die(1, &[b"command too long"]); }
    if size > limit { cli::die(1, &[b"cannot fit single argument within argument list size limit"]); }
    input.max = limit;
    let (mut item, mut lines) = (vec![], 0);
    loop {
        let line = match input.next(&mut item) {
            Got::Item(l) => l,
            Got::End => break,
            Got::Wrong(m) => { if r.batch.count > 0 && !exit && !matches!(by, By::Lines(_)) { r.run(); } cli::say(&[&m]); while r.wait() {} cli::exit(if r.failed { 123 } else { 1 }) }
        };
        if by == By::Text {
            let a: Vec<Vec<u8>> = fixed.iter().enumerate().map(|(i, f)| { let (mut o, mut s) = (vec![], &f[..]); while let Some(k) = sys::find(s, text).filter(|_| i > 0) { o.extend_from_slice(&s[..k]); o.extend_from_slice(&item); s = &s[k + text.len()..]; } o.extend_from_slice(s); o }).collect();
            if a.iter().map(|a| a.len()).sum::<usize>() > limit { r.quit(1, &[if a.iter().any(|a| a.len() > limit) { b"command too long" } else { b"argument list too long" }]); }
            r.batch.fixed = a;
            r.run();
            continue;
        }
        if !r.batch.fits(item.len()) {
            let strict = exit || matches!(by, By::Lines(_));
            let never = size + item.len() + 1 > limit;
            if r.batch.count > 0 && !strict { r.run(); }
            if never { r.quit(1, &[b"argument line too long"]); }
            if strict { r.quit(1, &[b"argument list too long"]); }
        }
        r.batch.add(&[&item]);
        lines += line as usize;
        if match by { By::Count(n) => r.batch.count >= n, By::Lines(n) => lines >= n, _ => false } { r.run(); lines = 0; }
    }
    if by != By::Text && (r.batch.count > 0 || !r.any && empty) { r.run(); }
    while r.wait() {}
    if r.failed { 123 } else { 0 }
}
