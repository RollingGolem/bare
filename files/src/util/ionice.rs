use super::*;

const CLASSES: [&str; 4] = ["none", "realtime", "best-effort", "idle"];
const LONG: &[Long] = &[
    opt("classdata", b'n', 1), opt("class", b'c', 1), HELP, opt("ignore", b't', 0),
    opt("pid", b'p', 1), opt("pgid", b'P', 1), opt("uid", b'u', 1), VERSION,
];
const USAGE: Arg = b"Usage: ionice [options] [-p PID... | -P PGID... | -u UID... | command [args...]]
Show or set I/O scheduling class and priority.
  -c, --class CLASS   0 none, 1 realtime, 2 best-effort, 3 idle
  -n, --classdata N   realtime or best-effort priority (0 to 7)
  -p, --pid PID...    processes
  -P, --pgid PGID...  process groups
  -u, --uid UID...    users
  -t, --ignore        continue on failure to change priority
  -h, --help          show help
  -V, --version       show version
";

pub(super) fn run(args: Args) -> i32 {
    let mut o = options(args, b"ncpPu", LONG);
    let (mut class, mut data, mut ignore) = (None, None, false);
    let mut numeric_class = false;
    let (mut who, mut id, mut name) = (0, 0, &b""[..]);
    while let Some((c, arg)) = o.next() {
        let s = arg.unwrap_or_default();
        match c as u8 {
            b'n' => data = Some(number(s, b"invalid class data argument")),
            b'c' => class = Some(if s.first().is_some_and(u8::is_ascii_digit) {
                numeric_class = true;
                number(s, b"invalid class argument")
            } else {
                CLASSES.iter().position(|n| s.eq_ignore_ascii_case(n.as_bytes()))
                    .unwrap_or_else(|| die(1, &[b"unknown scheduling class: '", s, b"'"])) as i32
            }),
            c @ (b'p' | b'P' | b'u') => {
                if who != 0 { die(1, &[b"can handle only one of pid, pgid or uid at once"]); }
                (who, name) = match c {
                    b'p' => (1, &b"invalid PID argument"[..]),
                    b'P' => (2, &b"invalid PGID argument"[..]),
                    _ => (3, &b"invalid UID argument"[..]),
                };
                id = number(s, name);
            }
            b't' => ignore = true,
            b'h' | b'V' => return info(c as u8, USAGE),
            _ => o.invalid(c),
        }
    }

    let set = class.is_some() || data.is_some();
    let class = class.unwrap_or(2);
    let mut status = 0;
    let priority = match class {
        0 | 3 => {
            if !ignore && data.is_some() {
                status = warn(0, &[b"ignoring given class data for ", CLASSES[class as usize].as_bytes(), b" class"]);
            }
            if class == 0 { 0 } else { 7 }
        }
        _ => {
            if class > 3 && !ignore { status = warn(0, &[format!("unknown prio class {class}").as_bytes()]); }
            data.unwrap_or(4)
        }
    } | (class << 13);
    let command = who == 0 && !o.free.is_empty();
    if who == 0 && set && !command { mistake(b"bad usage"); }
    if who == 0 || !set && id == 0 && o.free.is_empty() { who = 1; }
    let mut out = Lines::default();
    let mut more = o.free.iter();
    loop {
        if set || command {
            let r = unsafe { rt::ret(rt::call(251, who, id as usize, priority as usize, 0, 0, 0)) }; // ioprio_set
            if r < 0 && !ignore { die(1, &[b"ioprio_set failed: ", &sys::strerr(sys::errno())]); }
            if command { execute(&o.free, !numeric_class && data.is_none()); }
        } else {
            let r = unsafe { rt::call(252, who, id as usize, 0, 0, 0, 0) }; // ioprio_get
            if r < 0 {
                say(&[b"ioprio_get failed: ", &sys::strerr(-r as i32)]);
                return out.finish(1);
            }
            let class = (r >> 13) as usize;
            out.text.push_str(CLASSES.get(class).unwrap_or(&"unknown"));
            if class != 3 { let _ = write!(out.text, ": prio {}", r & 8191); }
            out.line();
        }
        let Some(s) = more.next() else { return out.finish(status) };
        let Ok(next) = parse(s, name) else { return out.finish(1) };
        id = next;
    }
}
