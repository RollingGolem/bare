use super::*;
use core::cell::OnceCell;
use core::cmp::Ordering;
mod format;
mod print;
pub(super) mod systemd;
use format::{column, fields, Column, Key::{self, *}};
use print::Output;

const HELP: &[u8] = b"
Usage:
 ps [options]

 Try 'ps --help <simple|list|output|threads|misc|all>'
  or 'ps --help <s|l|o|t|m|a>'
 for additional help text.

For more details see ps(1).
";

fn invalid(msg: &[u8]) -> ! {
    let _ = sys::write_all(2, &[&b"error: "[..], msg, b"\n", HELP].concat());
    cli::exit(1)
}
fn quick_error(msg: &[u8]) -> ! {
    let _ = sys::write_all(2, msg);
    cli::exit(1)
}

// As with strtoul(3), the prefix selects the base.
fn integer(s: &[u8]) -> Option<u64> {
    let s = s.trim_ascii_start();
    let s = s.strip_prefix(b"+").unwrap_or(s);
    if s.len() < 2 || s[0] != b'0' { return number(s); }
    let (s, radix) = match s[1] {
        b'x' | b'X' => (&s[2..], 16),
        b'b' | b'B' => (&s[2..], 2),
        _ => (&s[1..], 8),
    };
    if s.starts_with(b"+") { return None; }
    match u64::from_str_radix(core::str::from_utf8(s).ok()?, radix) {
        Ok(v) => Some(v),
        Err(e) if *e.kind() == core::num::IntErrorKind::PosOverflow => Some(u64::MAX),
        _ => None,
    }
}

#[derive(Default)]
struct Ps {
    bsd: bool, every: bool, a: bool, d: bool, x: bool, any_tty: bool, inverse: bool, running: bool, hide: bool,
    lists: Vec<(Key, Vec<u32>)>, names: Vec<Arg>, quick: bool, trailing: bool, my_tty: bool, euid: u32, tty: u32,
    long: bool, full: bool, extra: bool, class: bool, jobs: bool, y: bool, psr: bool, label: bool, bsd_format: u8,
    threads: u8, loose: bool, both: bool, numeric: bool, short: bool, cumulative: bool, forest: u8, context: bool,
    cols: Vec<Column>, sort: Vec<(Key, bool)>, pid_width: usize, screen: usize, rows: usize, wide: usize, headers: u8,
    date: Arg, delim: u8, signames: bool, environment: bool,
}

fn terminal() -> (usize, usize) {
    let mut window = [0u16; 4];
    for fd in [1, 2, 0] {
        if unsafe { rt::call(16, fd, 0x5413, window.as_mut_ptr() as usize, 0, 0, 0) } == 0 && window[0] != 0 && window[1] != 0 { break; }
        window = [0; 4];
    }
    let dim = |key: &[u8], default| rt::getenv(key).and_then(integer).filter(|&n| n > 0 && n < ARG_MAX as u64).map_or(default, |n| n as usize);
    let w = if unsafe { sys::isatty(1) } == 0 { ARG_MAX } else if window[1] == 0 { 80 } else { window[1] as usize };
    (dim(b"COLUMNS", w), dim(b"LINES", if window[0] == 0 { 24 } else { window[0] as usize }))
}
fn tty_dev(word: &[u8]) -> Option<u32> {
    if matches!(word, b"-" | b"?") { return Some(0); }
    if word.split(|&c| c == b'/').any(|w| w == b"..") { return None; }
    if word.starts_with(b"/") {
        let st = sys::do_stat(word, true)?;
        return (st.mode & sys::S_IFMT == 0o020000).then_some(st.rdev as u32);
    }
    for prefix in [&b"/dev/pts/"[..], b"/dev/", b"/dev/tty", b"/dev/pty"] {
        if let Some(st) = sys::do_stat(&[prefix, word].concat(), true) {
            return (st.mode & sys::S_IFMT == 0o020000).then_some(st.rdev as u32);
        }
    }
    None
}
fn part(s: Arg, delim: u8) -> (Arg, Option<Arg>) {
    rt::memchr(s, delim).map_or((s, None), |i| (&s[..i], Some(&s[i + 1..])))
}
fn separator(c: &u8) -> bool { matches!(c, b',' | b' ' | b'\t' | b'\n') }
fn format_error(source: Arg, msg: Arg) -> Option<()> {
    // The environment setting produces warnings and falls back to the normal format.
    if rt::getenv(b"PS_FORMAT") == Some(source) { None } else { invalid(msg) }
}

impl Ps {
    fn list(&mut self, key: Key, arg: Arg) -> Option<()> {
        let mut values = Vec::new();
        for a in arg.split(|c| matches!(c, b',' | b' ' | b'\t')) {
            if a.is_empty() { invalid(b"improper list"); }
            let n = match key {
                Comm => { self.names.push(a); continue; }
                Id(i, _) => match integer(a) {
                    Some(n) if n < u32::MAX as u64 => n as u32,
                    Some(_) => return None,
                    None if !a.iter().all(u8::is_ascii_digit) => id(a, i >= 4)?,
                    _ => return None,
                },
                Tty => tty_dev(a)?,
                _ => {
                    if a.starts_with(b"-") { return None; }
                    let n = integer(a).unwrap_or_else(|| invalid(b"process ID list syntax error"));
                    if n == 0 && key != Ppid || n > i32::MAX as u64 { invalid(b"process ID out of range"); }
                    n as u32
                }
            };
            values.push(n);
        }
        if !values.is_empty() { self.lists.push((key, values)); }
        Some(())
    }

    fn header(&mut self, v: u8) {
        if self.headers != 0 { invalid(b"only one heading option may be specified"); }
        self.headers = v;
    }

    fn sort(&mut self, s: Arg) -> Option<()> {
        if !self.sort.is_empty() { invalid(b"multiple sort options"); }
        let s = if s.last().is_some_and(separator) { &s[..s.len()-1] } else { s };
        for name in s.split(separator) {
            if name.is_empty() { invalid(b"improper sort list"); }
            let (rev, name) = match name { [b'-', r @ ..] => (true,r), [b'+', r @ ..] => (false,r), s => (false,s) };
            let k = column(name, self.pid_width)?.key;
            if self.sort.len() >= 1024 { return None; }
            self.sort.push((k, rev));
        }
        Some(())
    }

    // BSD O prefers a sequence of distinct single-letter sort keys over a format.
    fn short_sort(&mut self, s: Arg) -> bool {
        let mut sign = None;
        let mut seen = 0u128;
        for &c in s {
            if matches!(c, b'+' | b'-') {
                if sign.replace(c).is_some() { return false; }
                continue;
            }
            let k = match c {
                b'C' => Percent, b'G' => Tpgid, b'M' => Major, b'P' => Ppid, b'T' => ShortStart, b'U' => Id(1,false),
                b'c' => Cmd, b'f' => Flags, b'g' => Pgid, b'm' => Minor, b'o' => Sid, b'p' => Pid, b'r' => Rss,
                b's' => Size, b't' => Tty, b'u' => Id(1,true), b'v' => Vsize, b'y' => Pri(0,false),
                b'N' | b'R' | b'S' | b'j' | b'k' | b'n' => Noop,
                _ => return false,
            };
            if seen & (1 << c) != 0 { return false; }
            seen |= 1 << c;
            self.sort.push((k, sign.take() == Some(b'-')));
        }
        sign.is_none()
    }

    fn add(&mut self, keys: Arg) -> Option<()> {
        let keys = fields(keys).unwrap_or(keys);
        for k in keys.split(|&c| c == b',') { self.cols.push(column(k, self.pid_width)?); }
        Some(())
    }
    fn format(&mut self, original: Arg) -> Option<()> {
        let first = self.cols.len();
        let s = if original.last().is_some_and(separator) { &original[..original.len() - 1] } else { original };
        for token in s.split(separator) {
            if token.is_empty() && !s.contains(&b'%') { return format_error(original, b"improper format list"); }
            let (spec, title) = part(token, b'=');
            let (key, width) = part(spec, b':');
            let Some(mut c) = column(key, self.pid_width) else {
                if let Some(keys) = fields(key) {
                    if width.is_some() { return None; }
                    let begin = self.cols.len();
                    self.add(keys)?;
                    if let Some(t) = title {
                        for col in &mut self.cols[begin..] { col.title = t; col.width = col.width.max(t.len()); }
                    }
                    continue;
                }
                if !s.contains(&b'%') || s.starts_with(b"%cpu ") || s.starts_with(b"%cpu,") || s.starts_with(b"%m") { return None; }
                self.cols.truncate(first);
                return self.aix(original);
            };
            if let Some(t) = title { c.title = t; c.width = c.width.max(t.len()); }
            if let Some(w) = width {
                let Some(n) = number(w).filter(|_| w[0] != b'0') else {
                    return format_error(original, b"column widths must be unsigned decimal numbers");
                };
                if n > ARG_MAX as u64 { return None; }
                c.width = n as usize;
            }
            self.cols.push(c);
        }
        Some(())
    }
    fn aix(&mut self, original: Arg) -> Option<()> {
        let mut s = original;
        if !matches!(s.first(), Some(b'%' | b' ')) { return format_error(original, b"improper AIX field descriptor"); }
        while !s.is_empty() {
            let n = rt::memchr(s, b'%').unwrap_or(s.len());
            if n > 0 {
                self.cols.push(Column { key: Literal, title: &s[..n], width: n });
                s = &s[n..];
                continue;
            }
            let key: Arg = match s.get(1).copied().unwrap_or(b' ') {
                b'C' => b"pcpu", b'G' => b"group", b'P' => b"ppid", b'U' => b"user", b'a' => b"args", b'c' => b"comm", b'g' => b"rgroup",
                b'n' => b"nice", b'p' => b"pid", b'r' => b"pgid", b't' => b"etime", b'u' => b"ruser", b'x' => b"time", b'y' => b"tname", b'z' => b"vsz",
                b' ' | b'%' => return format_error(original, b"missing AIX field descriptor"),
                _ => return format_error(original, b"unknown AIX field descriptor"),
            };
            self.add(key)?;
            s = &s[2..];
        }
        Some(())
    }

    fn after(&mut self, keys: &[Key], name: Arg) -> Option<()> {
        let i = keys.iter().find_map(|&key| self.cols.iter().position(|c| c.key == key))?;
        self.cols.insert(i+1, column(name, self.pid_width)?);
        Some(())
    }
    fn defaults(&mut self) -> Option<()> {
        if !self.cols.is_empty() {
            if self.bsd_format != 0 || self.long || self.extra || self.context { invalid(b"conflicting format options"); }
            if self.jobs || self.y || self.psr || self.label || self.class { invalid(b"can not use output modifiers with user-defined output"); }
            if self.full { return None; }
            return Some(());
        }
        if self.y && !self.long { invalid(b"modifier -y without format -l makes no sense"); }
        if self.label { self.add(b"label")?; }
        if self.bsd_format != 0 || self.context {
            if self.context && self.bsd_format != 0 || self.long || self.full && !self.context { invalid(b"conflicting format options"); }
            if self.context && self.full || self.class && self.bsd_format != b'l' { return None; }
            self.add(match self.bsd_format {
                0 => b"FLASK_context",
                b'u' => b"OL_u",
                b'j' => b"OL_j",
                b'l' if self.class => b"f,uid,pid,ppid,class,pri,vsz,rss,wchan,stat,tname,bsdtime,args",
                b'l' => b"OL_l",
                b'v' => b"OL_v",
                b's' => b"OL_s",
                b'X' => b"OL_X",
                _ => return None,
            })?;
            if self.jobs {
                self.after(&[Ppid, Pid], b"pgid")?;
                self.after(&[Pgid], b"sid")?;
            }
            if self.threads == b'T' { self.after(&[Pid], b"spid")?; }
            if self.threads == b'L' {
                self.after(&[Sid, Pgid, Ppid, Pid], b"lwp")?;
                if self.bsd_format == b'u' { self.after(&[Percent], b"nlwp")?; }
            }
            return Some(());
        }
        if !(self.full || self.long || self.jobs || self.psr || self.class || self.label) {
            if let Some(fmt) = rt::getenv(b"PS_FORMAT").filter(|s| !s.is_empty()) {
                if (self.both || self.loose) && self.threads != 0 { return None; }
                return self.format(fmt);
            }
        }
        if self.long {
            if !self.y { self.add(b"f")?; }
            self.add(b"s")?;
        }
        if self.full { self.add(b"uid_hack")?; } else if self.long { self.add(b"uid")?; }
        self.add(b"pid")?;
        if self.threads == b'T' { self.add(b"spid")?; }
        if self.long || self.full { self.add(b"ppid")?; }
        if self.jobs { self.add(b"pgid,sid")?; }
        if self.threads == b'L' { self.add(b"lwp")?; }
        if self.psr { self.add(b"psr")?; }
        if !self.class && (self.long || self.full) { self.add(b"c")?; }
        if self.threads == b'L' && self.full { self.add(b"nlwp")?; }
        if self.class { self.add(b"class,pri")?; }
        if self.long {
            if !self.class { self.add(b"opri,ni")?; }
            self.add(if self.y { b"rss,sz,wchan" } else { b"addr_1,sz,wchan" })?;
        }
        if self.extra {
            if !self.long { self.add(b"sz")?; }
            if !self.y { self.add(b"rss")?; }
            if !self.psr { self.add(b"psr")?; }
        }
        if self.full { self.add(b"stime")?; }
        if self.bsd {
            self.add(if self.long { b"tname,bsdtime,cmd" } else if self.full { b"tname,stat,bsdtime,cmd" } else { b"tname,stat,bsdtime,args" })
        } else { self.add(if self.full { b"tname,time,cmd" } else { b"tname,time,ucmd" }) }
    }

    fn quick_pid(&mut self, arg: Arg) -> Option<()> {
        if self.quick { quick_error(b"q/-q/--quick-pid can only be used once.\n"); }
        self.quick = true;
        self.list(Pid, arg)
    }

    fn long(&mut self, option: Arg, rest: &mut Args) -> Option<()> {
        let i = option.iter().position(|&c| matches!(c, b'=' | b':')).unwrap_or(option.len());
        let (name, val) = (&option[..i], option.get(i+1..));
        let mut get = || val.or_else(|| next(rest)).filter(|s| !s.is_empty());
        match name {
            b"pid" => self.list(Pid, get().unwrap_or_else(|| invalid(b"list of process IDs must follow --pid")))?,
            b"quick-pid" => self.quick_pid(get().unwrap_or_else(|| invalid(b"List of process IDs must follow --quick-pid.")))?,
            b"ppid" => self.list(Ppid, get()?)?, b"sid" => self.list(Sid, get()?)?, b"tty" => self.list(Tty, get()?)?,
            b"user" => self.list(Id(1,false), get()?)?, b"User" => self.list(Id(0,false), get()?)?,
            b"group" => self.list(Id(5,false), get()?)?, b"Group" => self.list(Id(4,false), get()?)?,
            b"format" => self.format(get().unwrap_or_else(|| invalid(b"format specification must follow --format")))?,
            b"sort" => self.sort(get().unwrap_or_else(|| invalid(b"long sort specification must follow --sort")))?,
            b"cols" | b"columns" | b"width" => self.screen = dimension(get(), b"number of columns must follow --cols, --width, or --columns")?,
            b"lines" | b"rows" => self.rows = dimension(get(), b"number of rows must follow --rows or --lines")?,
            b"delimiter" => { let [c] = get()? else { invalid(b"delimiter must be a single character"); }; self.delim = *c; }
            b"date-format" => self.date = get()?,
            _ if val.is_some() => return None,
            b"forest" => self.forest = 4,
            b"signames" => self.signames = true,
            b"cumulative" => self.cumulative = true,
            b"context" => self.context = true,
            b"header" | b"headers" | b"heading" | b"headings" => self.header(2),
            b"no-header" | b"no-headers" | b"no-heading" | b"no-headings" | b"noheader" | b"noheaders" | b"noheading" | b"noheadings" => self.header(1),
            b"deselect" => self.inverse = true,
            _ => return None,
        }
        Some(())
    }
    fn options(&mut self, mut rest: Args, force_bsd: bool) -> Option<()> {
        while let Some(item) = next(&mut rest) {
            if !self.trailing {
                if let Some(opt) = item.strip_prefix(b"--") { self.long(opt, &mut rest)?; continue; }
            }
            let (key, digits) = match item {
                [b'+', r @ ..] => (Sid, r), [b'-', r @ ..] => (Pgid, r), _ => (Pid, item),
            };
            if self.trailing || digits.first()?.is_ascii_digit() {
                if integer(digits).is_none() { invalid(b"process ID list syntax error"); }
                self.trailing = true;
                self.bsd = true;
                self.list(key, digits)?;
                continue;
            }
            let bsd = force_bsd || !item.starts_with(b"-");
            self.bsd |= bsd;
            let mut flags = item.strip_prefix(b"-").unwrap_or(item);
            while let Some((&c, tail)) = flags.split_first() {
                flags = tail;
                let mut get = || if flags.is_empty() { next(&mut rest).filter(|v| !v.is_empty()) } else { Some(core::mem::take(&mut flags)) };
                match (bsd, c) {
                    (_, b'p') => self.list(Pid, get().unwrap_or_else(|| invalid(b"list of process IDs must follow -p")))?,
                    (_, b'q') => self.quick_pid(get().unwrap_or_else(|| invalid(b"List of process IDs must follow -q.")))?,
                    (_, b'o') => self.format(get().unwrap_or_else(|| invalid(b"format specification must follow -o")))?,
                    (_, b'w') => self.wide += 1,
                    (_, b'm') => self.both = true,
                    (false, b'e' | b'A') => self.every = true,
                    (false, b'a') => self.a = true,
                    (false, b'd') => self.d = true,
                    (false, b'N') => self.inverse = true,
                    (false, b'C') => self.list(Comm, get().unwrap_or_else(|| invalid(b"list of command names must follow -C")))?,
                    (false, b'G') => self.list(Id(4,false), get()?)?,
                    (false, b'g') => {
                        let a = get()?;
                        self.list(if a.split(separator).all(|w| number(w).is_some()) { Sid } else { Id(5,false) }, a)?;
                    }
                    (false, b's') => self.list(Sid, get()?)?,
                    (false, b't') => self.list(Tty, get()?)?,
                    (false, b'u') | (true, b'U') => self.list(Id(1,false), get()?)?,
                    (false, b'U') => self.list(Id(0,false), get()?)?,
                    (false, b'D') => self.date = get()?,
                    (false, b'j') => self.jobs = true,
                    (false, b'l') => self.long = true,
                    (false, b'f' | b'F') => { self.full = true; self.extra |= c == b'F'; }
                    (false, b'c') => self.class = true,
                    (false, b'y') => self.y = true,
                    (false, b'P') => self.psr = true,
                    (false, b'M' | b'Z') | (true, b'Z') => self.label = true,
                    (true, b'M') => self.both = true,
                    (_, b'O') => {
                        let s = get()?;
                        if bsd && self.sort.is_empty() && !rest.iter().any(|v| v.starts_with(b"--sort")) {
                            if self.short_sort(s) {
                                if s.contains(&b'P') && (self.forest != 0 || rest.iter().any(|&s| matches!(s, b"f" | b"-H" | b"--forest"))) { return None; }
                                continue;
                            }
                            self.sort.clear();
                        }
                        if !self.cols.is_empty() { return None; }
                        self.add(b"pid")?;
                        self.format(s)?;
                        self.add(if bsd { b"END_BSD" } else { b"END_SYS5" })?;
                    }
                    (true, b'H') => self.loose = true,
                    (false, b'L' | b'T') => {
                        if self.threads != 0 && self.threads != c {
                            invalid(b"thread flags conflict; can't use both -L and -T");
                        }
                        self.threads = c;
                    }
                    (false, b'H') => self.forest = 2,
                    (true, b'a') => self.any_tty = true,
                    (true, b'x') => self.x = true,
                    (true, b'g') if self.any_tty || self.x => (),
                    (true, b'T') => self.my_tty = true,
                    (true, b't') => if let Some(a) = get() { self.list(Tty, a)?; } else { self.my_tty = true; },
                    (true, b'r') => self.running = true,
                    (true, b'h') => self.header(1),
                    (true, b'c') => self.short = true,
                    (true, b'e') if !item.starts_with(b"-") => self.environment = true,
                    (true, b'n') => self.numeric = true,
                    (true, b'f') => self.forest = 4,
                    (true, b'S') => self.cumulative = true,
                    (true, b'k') => self.sort(get()?)?,
                    (true, b'j' | b'l' | b'u' | b'v' | b's' | b'X') if self.bsd_format == 0 => self.bsd_format = c,
                    _ => return None,
                }
            }
        }
        Some(())
    }
    fn parse(args: Args) -> Option<Self> {
        for var in [&b"CMD_ENV"[..], b"I_WANT_A_BROKEN_PS", b"POSIXLY_CORRECT", b"POSIX2", b"UNIX95", b"_XPG"] {
            if rt::getenv(var).is_some() { return None; }
        }
        if rt::getenv(b"PS_PERSONALITY").is_some_and(|s| s != b"linux") { return None; }
        let (screen, rows) = terminal();
        if screen < 9 || rows < 2 { return None; }
        let pid_width = sys::read_file(b"/proc/sys/kernel/pid_max").map_or(5, |v| v.trim_ascii().len().max(5));
        let new = || Self { screen, rows, pid_width, euid: unsafe { sys::geteuid() }, hide: rt::getenv(b"LIBPROC_HIDE_KERNEL").is_some(),
            date: b"%a %b %e %H:%M:%S %Y", ..Self::default() };
        let mut ps = new();
        let opts = &args[1..];
        // A failed SysV parse retries the whole line as BSD, including dashed options.
        let retry = opts.iter().any(|&s| matches!(s, b"-aux" | b"-ax" | b"-ux" | b"-x" | b"-h" | b"-v" | b"-n" | b"-S" | b"-r"))
            || opts.last().is_some_and(|&s| matches!(s, b"-u" | b"-t" | b"-s"));
        if retry { ps.options(opts, true)?; }
        else {
            ps.options(opts, false)?;
            if !ps.cols.is_empty() && (ps.full && !ps.extra || ps.class || ps.label && opts.contains(&&b"-M"[..])) {
                ps = new();
                ps.options(opts, true)?;
            }
        }
        if (ps.a || ps.d) && (ps.x || ps.any_tty) || ps.date.len() > 256 || ps.date.windows(4).any(|s| s.iter().all(u8::is_ascii_digit)) { return None; }
        if (ps.both || ps.loose) && ps.threads != 0 && !ps.cols.is_empty() { invalid(b"-L/-T with H/m/-m and -o/-O/o/O is nonsense"); }
        if ps.both && ps.loose || ps.forest != 0 && (ps.both || ps.loose || ps.threads != 0) { return None; }
        if ps.quick {
            if ps.lists.len() != 1 || !ps.names.is_empty() || ps.my_tty { quick_error(b"q/-q/--quick-pid cannot be combined with other selection options.\n"); }
            if ps.forest != 0 { quick_error(b"q/-q/--quick-pid cannot be used together with forest type listings.\n"); }
            if !ps.sort.is_empty() { quick_error(b"q/-q,--quick-pid cannot be used together with sort options.\n"); }
            if ps.inverse { quick_error(b"q/-q/--quick-pid cannot be used together with negation switches.\n"); }
        }
        ps.defaults()?;
        // vsize displays VM_SIZE but sorts on VSIZE_BYTES, populated only for these other fields.
        let bytes = |k| matches!(k, Bytes | Data | Text | Size);
        if !ps.sort.is_empty() && !ps.cols.iter().any(|c| bytes(c.key)) && !ps.sort.iter().any(|&(k,_)| bytes(k)) {
            for (k, _) in &mut ps.sort { if *k == Vsize { *k = Noop; } }
        }
        if ps.signames {
            for c in &mut ps.cols { if matches!(c.key, Signal(_)) { c.width = c.width.max(27); } }
        }
        if ps.cols.is_empty() || ps.cols.len() > 1024 { return None; }
        if ps.wide > 0 { ps.screen = if ps.wide > 1 { ARG_MAX } else { ps.screen.max(132) }; }
        if ps.rows < 2 && ps.headers == 2 { return None; }
        if ps.headers == 0 && ps.cols.iter().all(|c| c.title.is_empty() || c.key == Literal) { ps.headers = 1; }
        ps.every |= ps.any_tty && ps.x;
        if ps.my_tty || ps.default_selection() && !ps.bsd {
            let mut p = Proc::new();
            p.at(unsafe { sys::getpid() as u32 }, 0);
            ps.tty = p.stat(&mut Buf::new(1024))?.tty;
        }
        if ps.my_tty { ps.lists.push((Tty, vec![ps.tty])); }
        ps.quick = !ps.trailing && ps.lists.len() == 1 && ps.lists[0].0 == Pid && ps.names.is_empty() && !ps.inverse && ps.forest == 0 && ps.sort.is_empty();
        ps.names.sort_unstable();
        ps.names.dedup();
        if !ps.quick {
            for (_, v) in &mut ps.lists { v.sort_unstable(); v.dedup(); }
        }
        Some(ps)
    }
    fn default_selection(&self) -> bool {
        !self.every && !self.a && !self.d && !self.any_tty && !self.x && self.lists.is_empty() && self.names.is_empty()
    }
    fn named(&self, comm: &[u8]) -> bool {
        let i = self.names.partition_point(|&name| name < comm);
        self.names.get(i).is_some_and(|&name| name == comm || comm.len() == 15 && name.starts_with(comm))
    }
    fn accepts(&self, row: &Row) -> bool {
        let t = &row.task;
        if self.hide && t.kernel() { return false; }
        if self.running && !matches!(t.state, b'R' | b'D') { return self.inverse; }
        let same = row.ids[1] == self.euid;
        let yes = self.every || self.quick || self.d && t.sid != t.pid || self.a && t.sid != t.pid && t.tty != 0
            || self.x && same || self.any_tty && t.tty != 0
            || self.default_selection() && same && (if self.bsd { t.tty != 0 } else { t.tty == self.tty })
            || self.named(&t.comm)
            || self.lists.iter().any(|&(key, ref list)| {
                let n = match key {
                    Pid => t.pid, Ppid => t.ppid, Sid => t.sid, Pgid => t.pgid, Tty => t.tty,
                    Id(i, _) => row.ids[i], _ => return false,
                };
                list.binary_search(&n).is_ok()
            });
        yes != self.inverse
    }
}

fn dimension(a: Option<Arg>, error: Arg) -> Option<usize> {
    let n = a.and_then(integer).filter(|&n| n > 0 && n < 2_000_000_000).unwrap_or_else(|| invalid(error));
    (n <= ARG_MAX as u64).then_some(n as usize)
}
fn next(args: &mut Args) -> Option<Arg> {
    let (&a, rest) = args.split_first()?;
    *args = rest;
    Some(a)
}

struct Row {
    task: Task, ids: [u32; 8], locked: bool, size: u64, masks: [u64; 6], groups: Vec<u32>, keys: Vec<Sort>,
    io: OnceCell<Vec<u8>>, maps: OnceCell<Vec<u8>>, cgroup: OnceCell<Vec<u8>>,
}

#[derive(Default)]
struct Need { status: bool, effective: bool, stat: bool, memory: bool, groups: bool, args: bool }
impl Need {
    fn for_ps(ps: &Ps) -> Self {
        let mut n = Self { effective: ps.x && !ps.every || ps.default_selection(), args: ps.environment, ..Self::default() };
        for key in ps.cols.iter().map(|c| c.key).chain(ps.sort.iter().map(|s| s.0)).chain(ps.lists.iter().map(|s| s.0)) {
            match key {
                Id(1 | 5, _) => n.effective = true,
                Id(..) | Signal(_) | Mask | Caps | Size => n.status = true,
                Groups(_) => { n.status = true; n.groups = true; }
                Stat => n.stat = true,
                Rss | SgiRss | Pmem => n.memory = true,
                Cmd | Environ | Cgroup | Cgname => n.args = true,
                _ => (),
            }
        }
        n
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Sort { Number(u64), Text(Vec<u8>) }
impl Row {
    fn read(p: &mut Proc, buf: &mut Buf, need: &Need, direct: bool) -> Option<Self> {
        let task = p.stat(buf)?;
        let memory = need.memory && task.vsz != 0;
        let locked = need.stat && task.vsz != 0;
        let status = need.status || locked || need.effective && (memory || direct) || direct && memory;
        let mut row = Row { task, ids: [0; 8], locked: false, size: 0, masks: [0; 6], groups: vec![], keys: vec![],
            io: OnceCell::new(), maps: OnceCell::new(), cgroup: OnceCell::new() };
        if status || direct {
            let b = p.read(b"status", buf)?;
            for l in b.split(|&c| c == b'\n') {
                let Some(i) = rt::memchr(l, b':') else { continue; };
                let v = l[i + 1..].trim_ascii();
                match &l[..i] {
                    b"Tgid" if direct => {
                        if value(v) != p.pid as u64 { return None; }
                        if !status { break; }
                    }
                    b"Uid" | b"Gid" => {
                        let start = if l[0] == b'U' { 0 } else { 4 };
                        for (i, n) in words(v).take(4).enumerate() { row.ids[start + i] = number(n)? as u32; }
                        if start == 4 && !need.status && !locked && !memory { break; }
                    }
                    b"Groups" if need.groups => row.groups.extend(words(v).filter_map(number).map(|n| n as u32)),
                    b"VmLck" => { row.locked = value(v) != 0; if !need.status && !memory { break; } }
                    b"VmRSS" => { row.task.rss = value(v); if !need.status { break; } }
                    b"VmSize" => row.task.vsz = value(v),
                    b"VmData" | b"VmStk" => row.size += value(v),
                    b"ShdPnd" => row.masks[0] = hex(v), b"SigBlk" => row.masks[1] = hex(v),
                    b"SigIgn" => row.masks[2] = hex(v), b"SigCgt" => row.masks[3] = hex(v),
                    b"SigPnd" => row.masks[4] = hex(v), b"CapPrm" => { row.masks[5] = hex(v); break; }
                    _ => (),
                }
            }
        } else if need.effective {
            let st = p.owner()?;
            row.ids[1] = st.uid;
            row.ids[5] = st.gid;
        }
        if memory && !status {
            // stat RSS is a different kernel counter. statm reports the same pages as VmRSS.
            let mut m = words(p.read(b"statm", buf)?).filter_map(number);
            row.task.vsz = m.next()? * 4;
            row.task.rss = m.next()? * 4;
        }
        Some(row)
    }

    // Sorting and printing a row share the same snapshot. Reading smaps_rollup walks the process's page tables.
    fn counter(&self, k: Key, p: &mut Proc, buf: &mut Buf) -> u64 {
        let (slot, file, name) = match k {
            Io(n) => (&self.io, &b"io"[..], n),
            Smap(n) => (&self.maps, &b"smaps_rollup"[..], n),
            _ => unreachable!(),
        };
        let s = snapshot(slot, file, p, buf);
        let mut n = field(s, name).map_or(0, value);
        if name == b"Private_Clean:" { n += field(s, b"Private_Dirty:").map_or(0, value); }
        n
    }
    fn utilization(&self, now: u64, children: bool) -> f64 {
        let t = &self.task;
        if now <= t.start { return 0.; }
        let used = t.cpu + if children { t.children } else { 0 };
        (used as f32 * 100.) as f64 / (now - t.start) as f64
    }

    fn sort_key(&self, k: Key, out: &mut Output, p: &mut Proc, buf: &mut Buf) -> Sort {
        let t = &self.task;
        let mut tmp = Vec::new();
        let text = |s: &[u8]| { let mut key = Vec::new(); locale::key(s, locale::cur(1), &mut key); Sort::Text(key) };
        let signed = |n: i32| (n as u32 ^ (1 << 31)) as u64;
        Sort::Number(match k {
            Pid => t.pid as u64, Tid => t.tid as u64, Ppid => t.ppid as u64, Sid => t.sid as u64, Pgid => t.pgid as u64,
            Tpgid => signed(t.tpgid), Threads => t.threads as u64, Flags => t.flags, State | Stat | Running => t.state as u64,
            Comm | Fname => return text(&t.comm),
            Cmd => {
                if !t.no_args() { if let Some(b) = p.cmdline(buf) { return text(b); } }
                t.brackets(&mut tmp);
                return text(&tmp);
            }
            Tty | ShortTty => {
                tty(t.tty, &mut tmp);
                let i = tmp.iter().position(u8::is_ascii_digit).unwrap_or(tmp.len());
                tmp.insert(i, (tmp.len()-i) as u8);
                return Sort::Text(tmp);
            }
            Id(i, false) => self.ids[i] as u64, Id(i, true) => return text(out.name(i, self.ids[i])),
            Elapsed | Seconds => out.now.saturating_sub(t.start),
            Start | ShortStart | LongStart | BsdStart => t.start,
            Time | Times | BsdTime => t.cpu,
            Percent | Cpu | Permille | Util(_) => self.utilization(out.now, k == Util(true)).to_bits(),
            Rss | SgiRss | Pmem => t.rss, Vsize | Sz | Vsz | Bytes | Size | Text | Data => t.vsz,
            Numa => signed(out.node(t.psr)),
            Nice => signed(t.nice), Pri(..) => signed(t.priority), Processor => t.psr as u64,
            Class(_) => return text(print::class(t.policy)), Policy => t.policy as u64, Rt => t.rtprio as u64,
            Limit => t.limit, Minor => t.minor, Major => t.major, Signal(i) => self.masks[i], Mask | Caps => self.masks[5],
            Pointer(i) => [t.stack, t.ip, t.sp][i as usize],
            Label => t.pid as u64,
            Io(_) | Smap(_) => self.counter(k, p, buf),
            Fds => p.fds(),
            Ns(name) => p.inode(name),
            Auto(_) | File(_) => {
                out.extra(&mut tmp, k, self, p, buf);
                signed(core::str::from_utf8(&tmp).ok().and_then(|s| s.parse().ok()).unwrap_or(-1))
            }
            Groups(named) => { out.groups(&mut tmp, &self.groups, named); return text(&tmp); }
            Wchan | Cgroup | Cgname | Docker | Lxc | Systemd(_) | Exe => { out.extra(&mut tmp, k, self, p, buf); return text(&tmp); }
            Noop | Sample(_) | Placeholder | Environ => 0,
            Literal => unreachable!(),
        })
    }
}

fn snapshot<'a>(slot: &'a OnceCell<Vec<u8>>, file: &[u8], p: &mut Proc, buf: &mut Buf) -> &'a [u8] {
    slot.get_or_init(|| p.read(file, buf).map_or_else(Vec::new, |s| s.clone()))
}

// Siblings occupy consecutive ranges after a stable sort by parent.
fn forest(rows: &[Row], order: &[usize], out: &mut Output, p: &mut Proc, buf: &mut Buf) {
    let mut ids: Vec<u32> = rows.iter().map(|r| r.task.pid).collect();
    ids.sort_unstable();
    let mut todo = Vec::new();
    for &i in order {
        if ids.binary_search(&rows[i].task.ppid).is_err() { todo.push((i, 0usize, false)); }
    }
    let mut prefix = Vec::new();
    let step = out.ps.forest as usize;
    while let Some((i, depth, more)) = todo.pop() {
        prefix.truncate(depth.saturating_sub(1) * step);
        if depth != 0 { prefix.extend(if step == 4 { &b" \\_ "[..] } else { b"  " }); }
        let row = &rows[i];
        p.at(row.task.pid, 0);
        out.show(row, p, buf, &prefix, 0);
        if depth != 0 && step == 4 {
            prefix.truncate(depth.saturating_sub(1) * step);
            prefix.extend(if more { b" |  " } else { b"    " });
        }
        let pid = row.task.pid;
        let start = order.partition_point(|&j| rows[j].task.ppid < pid);
        let end = order.partition_point(|&j| rows[j].task.ppid <= pid);
        for j in (start..end).rev() { todo.push((order[j], depth + 1, j + 1 < end)); }
    }
}

pub(super) fn run(args: Args) -> i32 {
    match &args[1..] {
        [b"--help"] => { cli::write(HELP); return 0; }
        [b"L"] => return format::list(),
        [b"--version" | b"-V" | b"V"] => return version(),
        _ => (),
    }
    let mut ps = Ps::parse(args).unwrap_or_else(|| cli::original(args));
    if ps.forest != 0 {
        if ps.sort.is_empty() { ps.sort.push((ShortStart, false)); }
        ps.sort.insert(0, (Ppid, false));
    }
    let sorted = !ps.sort.is_empty();
    let threads = !ps.both && (ps.loose || !sorted && ps.threads != 0);
    let only_lists = !ps.inverse && !ps.every && !ps.a && !ps.d && !ps.x && !ps.any_tty;
    let named = only_lists && !ps.names.is_empty() && ps.lists.is_empty();
    let direct = ps.quick || only_lists && ps.names.is_empty() && !ps.lists.is_empty() && ps.lists.iter().all(|(k,_)| *k == Pid);
    let need = Need::for_ps(&ps);
    let mut buf = Buf::new(if need.args { ARG_MAX } else { 8192 });
    let mut out = Output::new(&ps);
    let mut rows = Vec::new();
    let owned;
    let list = if ps.quick && !ps.both {
        &ps.lists[0].1
    } else if direct {
        let mut ids: Vec<_> = ps.lists.iter().flat_map(|(_, ids)| ids.iter().copied()).collect();
        ids.sort_unstable();
        ids.dedup();
        owned = ids;
        &owned
    } else { owned = processes(); &owned };
    visit(list, threads, |p| {
        if ps.both && !sorted { p.at(p.pid, p.pid); }
        if named && !p.comm(&mut buf).is_some_and(|s| ps.named(s)) { return true; }
        let Some(mut row) = Row::read(p, &mut buf, &need, direct) else { return true; };
        if !ps.accepts(&row) { return true; }
        if sorted {
            row.keys = ps.sort.iter().map(|&(k,_)| row.sort_key(k, &mut out, p, &mut buf)).collect();
            rows.push(row);
        } else if ps.both {
            out.show(&row, p, &mut buf, &[], 1);
            out.show(&row, p, &mut buf, &[], 2);
            let mut tasks = Vec::new();
            visit(&[p.pid], true, |p| {
                if p.tid != p.pid {
                    if let Some(task) = Row::read(p, &mut buf, &need, false) { tasks.push(task); }
                }
                true
            });
            tasks.sort_by_key(|r| r.task.start);
            for task in tasks {
                p.at(task.task.pid, task.task.tid);
                out.show(&task, p, &mut buf, &[], 2);
            }
        } else { out.show(&row, p, &mut buf, &[], 0); }
        true
    });
    if sorted {
        let mut order: Vec<_> = (0..rows.len()).collect();
        order.sort_by(|&a,&b| {
            for (i,&(_,rev)) in ps.sort.iter().enumerate() {
                let cmp = rows[a].keys[i].cmp(&rows[b].keys[i]);
                if cmp != Ordering::Equal { return if rev { cmp.reverse() } else { cmp }; }
            }
            Ordering::Equal
        });
        let mut p = Proc::new();
        if ps.forest != 0 { forest(&rows, &order, &mut out, &mut p, &mut buf); }
        else {
            for i in order {
                let row = &rows[i];
                p.at(row.task.pid, if threads { row.task.tid } else { 0 });
                out.show(row, &mut p, &mut buf, &[], ps.both as u8);
            }
        }
    }
    out.finish()
}
