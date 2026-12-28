use super::*;
use bare::regex::{Mode, Regex, Syn, Whole};

mod action;
use action::{Action, Target};

fn tool() -> Arg { cli::base(cli::name()) }
fn help(fd: i32) {
    let extra: &[u8] = match tool() {
        b"pkill" => b" -<sig>                    signal to send (either number or name)
 -H, --require-handler     match only if signal handler is present
 -q, --queue <value>       integer value to be sent with the signal
 -e, --echo                display what is killed
 -m, --mrelease            release process memory immediately after kill
",
        b"pidwait" => b" -e, --echo                display PIDs before waiting
",
        _ => b" -d, --delimiter <string>  specify output delimiter
 -l, --list-name           list PID and process name
 -a, --list-full           list PID and full command line
     --quiet               suppress all normal output
 -v, --inverse             negates the matching
 -w, --lightweight         list all TID
",
    };
    let common = b" -c, --count               count of matching processes
 -f, --full                use full command line to match
 -g, --pgroup <PGID,...>   match listed process group IDs
 -G, --group <GID,...>     match real group IDs
 -i, --ignore-case         match case insensitively
 -n, --newest              select most recently started
 -o, --oldest              select least recently started
 -O, --older <seconds>     select where older than seconds
 -p, --pid <PID,...>       match process PIDs
 -P, --parent <PPID,...>   match only child processes of the given parent
 -s, --session <SID,...>   match session IDs
     --signal <sig>        signal to send (either number or name)
 -t, --terminal <tty,...>  match by controlling terminal
 -u, --euid <ID,...>       match by effective IDs
 -U, --uid <ID,...>        match by real IDs
 -x, --exact               match exactly with the command name
 -F, --pidfile <file>      read PIDs from file
 -L, --logpidfile          fail if PID file is not locked
 -r, --runstates <state>   match runstates [D,S,Z,...]
 -A, --ignore-ancestors    exclude our ancestors from results
 -Q, --shell-quote         output the command line in shell-quoted form
 --cgroup <grp,...>        match by cgroup v2 names
 --ns <PID>                match the processes that belong to the same
                           namespace as <pid>
 --nslist <ns,...>         list which namespaces will be considered for
                           the --ns option.
                           Available namespaces: ipc, mnt, net, pid, user, uts
  --env <name=val,...>     match on environment variable

 -h, --help     display this help and exit
 -V, --version  output version information and exit

For more details see pgrep(1).
";

    let _ = sys::write_all(fd, &[&b"\nUsage:\n "[..], tool(), b" [options] <pattern>\n\nOptions:\n", extra, common].concat());
}
fn usage() -> ! { help(2); cli::exit(2) }
fn error(code: i32, s: &[u8]) -> ! { die(code, &[s, b"\nTry `", tool(), b" --help' for more information."]); }

const LONG: &[Long] = &[
    Long("signal", 256, 1), flag("ignore-ancestors", b'A'), flag("require-handler", b'H'), flag("count", b'c'),
    Long("cgroup", 257, 1), arg("delimiter", b'd'), flag("list-name", b'l'), flag("list-full", b'a'), flag("full", b'f'),
    arg("pgroup", b'g'), arg("group", b'G'), flag("ignore-case", b'i'), flag("newest", b'n'), flag("oldest", b'o'),
    arg("older", b'O'), arg("pid", b'p'), arg("parent", b'P'), arg("session", b's'), arg("terminal", b't'),
    arg("euid", b'u'), arg("uid", b'U'), flag("inverse", b'v'), flag("lightweight", b'w'), flag("exact", b'x'),
    arg("pidfile", b'F'), flag("logpidfile", b'L'), Long("echo", 258, 0), Long("ns", 259, 1), Long("nslist", 260, 1),
    Long("queue", 261, 1), Long("quiet", 262, 0), arg("runstates", b'r'), Long("env", 263, 1), flag("shell-quote", b'Q'),
    Long("mrelease", 264, 0), flag("help", b'h'), flag("version", b'V'),
];

fn signal(s: &[u8]) -> Option<i32> {
    if let Ok(n) = core::str::from_utf8(s.trim_ascii_start()).unwrap_or("").parse::<i32>() {
        return (n >= 0).then_some(n);
    }
    let s = if s.get(..3).is_some_and(|a| a.eq_ignore_ascii_case(b"SIG")) { &s[3..] } else { s };
    if let Some(n) = bare::proc::signal_number(s) { return Some(n); }
    let min = s.get(..5)?.eq_ignore_ascii_case(b"RTMIN");
    if !min && !s[..5].eq_ignore_ascii_case(b"RTMAX") { return None; }
    let k = if s.len() == 5 { 0 } else {
        if s[5] != if min { b'+' } else { b'-' } { return None; }
        number(&s[6..]).filter(|&i| i <= 30)? as i32
    };
    Some(if min { 34 + k } else { 64 - k })
}

fn split(s: Arg) -> impl Iterator<Item = Arg> {
    if s.is_empty() { usage(); }
    s.split(|&c| c == b',')
}
fn atoi(s: &[u8]) -> i32 {
    let (neg, s) = match s.trim_ascii_start() { [b'-', r @ ..] => (true, r), [b'+', r @ ..] => (false, r), s => (false, s) };
    let n = number(&s[..s.iter().take_while(|c| c.is_ascii_digit()).count()]).unwrap_or(0);
    if neg { n.min(1 << 63).wrapping_neg() as i32 } else { n.min(i64::MAX as u64) as i32 }
}
fn numbers(a: Arg, kind: u8, args: Args) -> Vec<u32> {
    let mut v = Vec::new();
    for word in split(a) {
        let digits = match word { [b'+' | b'-', rest @ ..] => rest, _ => word };
        // procps checks LONG_MAX / 10 before appending each digit.
        let parsed = if digits.is_empty() { Some(0) } else { number(digits).filter(|&n| n / 10 < i64::MAX as u64 / 10) };
        let n = match parsed {
            Some(0) => 0,
            Some(_) if word.starts_with(b"-") => u32::MAX,
            Some(n) => n.min(u32::MAX as u64) as u32,
            None if matches!(kind, b'u' | b'U' | b'G') => {
                if !ids::local(false) { cli::original(args); }
                id(word, kind == b'G').unwrap_or_else(|| cli::original(args))
            }
            None => {
                let what: &[u8] = match kind { b'g' => b"invalid process group: ", b's' => b"invalid session id: ", _ => b"not a number: " };
                die(2, &[what, word])
            }
        };
        let n = match (kind, n) {
            (b'g', 0) => unsafe { rt::call(111, 0, 0, 0, 0, 0, 0) as u32 }, // getpgrp
            (b's', 0) => unsafe { rt::call(124, 0, 0, 0, 0, 0, 0) as u32 }, // getsid
            _ => n,
        };
        v.push(n);
    }
    v.sort_unstable();
    v.dedup();
    v
}
fn accepts(list: &[u32], n: u32) -> bool { list.is_empty() || list.binary_search(&n).is_ok() }

fn pidfile(file: Arg) -> u32 {
    let fd = if file == b"-" { 0 } else { unsafe { sys::open(sys::cstr(file).as_ptr(), sys::O_CLOEXEC, 0) } };
    if fd < 0 { die(1, &[b"Unable to open pidfile: ", &sys::strerr(sys::errno())]); }
    let mut b = [0; 255];
    let mut end = 0;
    while end < b.len() {
        let n = crate::read(fd, b[end..].as_mut_ptr(), b.len() - end);
        if n <= 0 { break; }
        end += n as usize;
        if b[..end].contains(&b'\n') { break; }
    }
    if file != b"-" { unsafe { sys::close(fd); } }
    let line = b[..end].split(|&c| matches!(c, b'\n' | 0)).next().unwrap();
    let word = words(line).next();
    word.and_then(|w| core::str::from_utf8(w).ok()?.parse::<i64>().ok())
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX)).unwrap_or_else(|| error(1, b"pidfile not valid"))
}

fn ancestors(buf: &mut Buf) -> Vec<u32> {
    let mut out = Vec::new();
    let mut p = Proc::new();
    let mut pid = unsafe { sys::getppid() as u32 };
    while pid != 0 && !out.contains(&pid) {
        out.push(pid);
        p.at(pid, 0);
        let Some(t) = p.stat(buf) else { break; };
        pid = t.ppid;
    }
    out.sort_unstable();
    out
}

#[derive(Default)]
struct Filter {
    pid: Vec<u32>, ppid: Vec<u32>, pgid: Vec<u32>, sid: Vec<u32>, euid: Vec<u32>, ruid: Vec<u32>, rgid: Vec<u32>,
    namespaces: Vec<(Arg, u64)>, terms: Vec<Arg>, env: Vec<Arg>, cgroups: Vec<Arg>, states: Option<Arg>, older: u64, caught: u64,
}
impl Filter {
    fn stat(&self, t: &Task, now: u64) -> bool {
        if !accepts(&self.ppid, t.ppid) || !accepts(&self.pgid, t.pgid) || !accepts(&self.sid, t.sid)
            || self.states.is_some_and(|s| !s.contains(&t.state)) || now.saturating_sub(t.start) / HZ < self.older { return false; }
        if !self.terms.is_empty() {
            let mut name = Vec::new();
            tty(t.tty, &mut name);
            if !self.terms.contains(&name.as_slice()) { return false; }
        }
        true
    }
    fn status(&self, b: &[u8]) -> bool {
        if !self.euid.is_empty() || !self.ruid.is_empty() {
            let mut u = words(field(b, b"Uid:").unwrap_or_default()).filter_map(number);
            if !accepts(&self.ruid, u.next().unwrap_or(0) as u32) || !accepts(&self.euid, u.next().unwrap_or(0) as u32) { return false; }
        }
        if !self.rgid.is_empty() && !accepts(&self.rgid, field(b, b"Gid:").map_or(0, value) as u32) { return false; }
        self.caught == 0 || field(b, b"SigCgt:").is_some_and(|s| hex(s) & self.caught != 0)
    }
    fn extra(&self, p: &mut Proc, b: &mut Buf) -> bool {
        if self.namespaces.iter().any(|&(file, ino)| p.inode(file) != ino) { return false; }
        if !self.cgroups.is_empty() && !p.read(b"cgroup", b).and_then(|t| field(t, b"0::")).is_some_and(|g| self.cgroups.contains(&g)) { return false; }
        if !self.env.is_empty() {
            let env = sys::read_file(p.path(b"environ"));
            let e = env.as_deref().ok().filter(|v| !v.is_empty()).unwrap_or(b"-");
            return e.split(|c| matches!(c, 0 | b'\n')).take_while(|v| !v.is_empty()).any(|v|
                self.env.iter().any(|&key| if key.contains(&b'=') { v == key } else { v.starts_with(key) }));
        }
        true
    }
}

fn quote(word: &[u8], out: &mut Vec<u8>) {
    if !word.is_empty() && word.iter().all(|c| c.is_ascii_alphanumeric() || b"_@%+:,./-".contains(c)) {
        out.extend(word);
    } else {
        out.push(b'\'');
        for &c in word { if c == b'\'' { out.extend(b"'\\''"); } else { out.push(c); } }
        out.push(b'\'');
    }
}
fn quoted_args(p: &mut Proc, buf: &mut Buf, out: &mut Vec<u8>) {
    let Some(v) = p.read(b"cmdline", buf).filter(|v| !v.is_empty()) else { out.push(b'-'); return; };
    let start = out.len();
    for (i, word) in v.strip_suffix(&[0]).unwrap_or(v).split(|c| matches!(c, 0 | b'\n')).enumerate() {
        if i != 0 { out.push(b' '); }
        quote(word, out);
        if out.len() >= start + ARG_MAX { out.truncate(start + ARG_MAX - 1); break; }
    }
}

pub(super) fn run(args: Args) -> i32 {
    let acting = tool() != b"pgrep";
    let kill = tool() == b"pkill";
    let mut action = Action { signal: 15, ..Action::default() };
    // procps removes the first signal option before getopt, even after a pattern.
    let mut adjusted;
    let words = if let Some((i, sig)) = kill.then(|| args.iter().enumerate().skip(1)
        .find_map(|(i, s)| Some((i, signal(s.strip_prefix(b"-")?)?)))).flatten() {
        action.signal = sig;
        adjusted = args.to_vec();
        adjusted.remove(i);
        &adjusted
    } else { args };
    if acting && args.iter().any(|v| v.strip_prefix(b"--").is_some_and(|s| {
        let key = s.split(|&b| b == b'=').next().unwrap();
        !key.is_empty() && ["inverse", "lightweight", "list-name", "list-full", "delimiter"].iter().any(|l| l.as_bytes().starts_with(key))
    })) { cli::original(args); }
    let needs: &[u8] = if kill { b"FgGOPpstuUrq" } else if acting { b"FgGOPpstuUr" } else { b"dFgGOPpstuUr" };
    let mut o = Options::new(words, needs, b"", LONG, usage);
    let mut f = Filter::default();
    let (mut full, mut exact, mut icase, mut ignore_ancestors, mut threads) = (false, false, false, false, false);
    let (mut list_name, mut list_args, mut count, mut quiet, mut shell) = (false, false, false, false, false);
    let (mut delim, mut choice, mut criterion, mut file, mut locked) = (&b"\n"[..], 0, false, None, false);
    let (mut ns_pid, mut ns_mask) = (0, 0x3f);
    let mut handler = false;
    while let Some((c, a)) = o.next() {
        let v = a.unwrap_or_default();
        match c {
            256 => action.signal = signal(v).unwrap_or_else(|| {
                if v.first().is_some_and(u8::is_ascii_digit) { return atoi(v); }
                let _ = sys::write_all(2, &[&b"Unknown signal \""[..], v, b"\"."].concat());
                usage()
            }),
            257 => { f.cgroups = split(v).collect(); criterion = true; }
            262 => quiet = true,
            263 => { f.env = split(v).collect(); criterion = true; }
            259 => {
                ns_pid = atoi(v);
                if ns_pid == 0 { f.states = Some(v); }
                criterion = true;
            }
            260 => for name in split(v) {
                // procps 4.0.6 resets this mask for each list item.
                ns_mask = 1 << NAMESPACES.iter().position(|path| &path[3..] == name).unwrap_or_else(|| cli::exit(2));
            }
            258 if acting => action.echo = true,
            261 if kill => action.queue = Some(atoi(v)),
            264 if kill => action.release = true,
            258 | 261 | 264 => cli::original(args),
            _ => match c as u8 {
                b'e' if acting => action.echo = true,
                b'q' if kill => action.queue = Some(atoi(v)),
                b'm' if kill => action.release = true,
                b'v' | b'w' | b'd' | b'l' | b'a' if acting => o.invalid(c),
                b'Q' if acting && !kill => o.invalid(c),
                b'h' => { help(1); return 0; }
                b'V' => return version(),
                b'?' => usage(),
                b'f' => full = true, b'x' => exact = true, b'A' => ignore_ancestors = true,
                b'i' if icase => { help(1); return 0; }
                b'i' => icase = true, b'w' => threads = true, b'l' => list_name = true, b'a' => list_args = true,
                b'c' => count = true, b'Q' => shell = true, b'd' => delim = v,
                b'F' => { file = Some(v); criterion = true; }
                b'L' => locked = true,
                b'H' => { handler = true; criterion = true; }
                k @ (b'v' | b'n' | b'o') => {
                    if choice != 0 { usage(); }
                    choice = k;
                    criterion |= k != b'v';
                }
                b'O' => { f.older = atoi(v).max(0) as u64; criterion = true; }
                b'r' => { f.states = Some(v); criterion = true; }
                b't' => { f.terms = split(v).collect(); criterion = true; }
                k @ (b'p' | b'P' | b'g' | b's' | b'u' | b'U' | b'G') => {
                    let list = match k {
                        b'p' => &mut f.pid, b'P' => &mut f.ppid, b'g' => &mut f.pgid, b's' => &mut f.sid,
                        b'u' => &mut f.euid, b'U' => &mut f.ruid, _ => &mut f.rgid,
                    };
                    *list = numbers(v, k, args);
                    criterion = true;
                }
                _ => o.invalid(c),
            }
        }
    }
    if handler { f.caught = 1u64.wrapping_shl(action.signal.wrapping_sub(1) as u32); }
    if locked && file.is_none() { error(2, b"-L without -F makes no sense"); }
    if file.is_some() && !f.pid.is_empty() { error(1, b"Cannot use pidfile and pid option together"); }
    if locked { cli::original(args); }
    let pattern = o.free.first().copied();
    // Backreferences can exhaust the regex engine's bounded search.
    if pattern.is_some_and(|s| s.windows(2).any(|w| w[0] == b'\\' && matches!(w[1], b'1'..=b'9'))) { cli::original(args); }
    if acting {
        // Never restart after reading a pidfile or sending a signal.
        if file.is_some() || (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) < 0 })
            || unsafe { sys::geteuid() == 0 || sys::geteuid() != sys::getuid() }
            || bare::path::readlink(b"/proc/self").ok().and_then(|v| number(&v)) != Some(unsafe { sys::getpid() } as u64)
        { cli::original(args); }
    }
    if let Some(path) = file { f.pid.push(pidfile(path)); }
    if quiet && list_args { error(2, b"Cannot use --quiet and -a,--list-full options together"); }
    if quiet && list_name { error(2, b"Cannot use --quiet and -l,--list-name options together"); }
    if o.free.len() > 1 { error(2, b"only one pattern can be provided"); }
    if !criterion && pattern.is_none() { error(2, b"no matching criteria specified"); }
    let mut re = pattern.map(|pat| {
        let mode = Mode { utf8: locale::cur(0).utf8, coll: if locale::cur(1).iso { locale::Coll::Iso } else { locale::Coll::Code }, icase };
        let wrapped;
        let pat = if exact { wrapped = [&b"^("[..], pat, b")$"].concat(); &wrapped[..] } else { pat };
        Regex::any(&[pat], mode, Syn::Posix, Whole::No).unwrap_or_else(|e| {
            let msg = match e[0].1 {
                s if s.starts_with("Unmatched [") && (pat.ends_with(b"[") || pat.ends_with(b"[^")) => "Invalid regular expression",
                "Invalid content of \\{\\}" if rt::memrchr(pat, b'{') > rt::memrchr(pat, b'}') => "Unmatched \\{",
                s => s,
            };
            die(2, &[b"regex error: ", msg.as_bytes()])
        })
    });
    if ns_pid < 0 { die(3, &[b"Error reading reference namespace information\n"]); }
    if ns_pid != 0 {
        let mut p = Proc::new();
        p.at(ns_pid as u32, 0);
        for (i, &name) in NAMESPACES.iter().enumerate() {
            if ns_mask & (1 << i) != 0 { f.namespaces.push((name, p.inode(name))); }
        }
    }
    let myself = unsafe { sys::getpid() as u32 };
    let mut buf = Buf::new(ARG_MAX);
    let skip = if ignore_ancestors { ancestors(&mut buf) } else { vec![] };
    let hide = rt::getenv(b"LIBPROC_HIDE_KERNEL").is_some();
    let inverse = choice == b'v';
    let single = matches!(choice, b'n' | b'o');
    let need_stat = hide || single || f.older != 0 || f.states.is_some() || !f.terms.is_empty()
        || !f.ppid.is_empty() || !f.pgid.is_empty() || !f.sid.is_empty();
    let direct = !inverse && !f.pid.is_empty();
    let need_status = direct || handler || !f.ruid.is_empty() || !f.rgid.is_empty();
    let show_args = list_args && !count;
    let show_name = list_name && !count && !list_args || action.echo && (pattern.is_some() || shell);
    let (mut found, mut best) = (0u64, None);
    let now = ticks();
    let mut out = cli::Out::new();
    let mut name = Vec::with_capacity(64);
    let all;
    let list = if direct { &f.pid } else { all = processes(); &all };
    visit(list, threads, |p| {
        if p.tid == myself || skip.binary_search(&p.tid).is_ok() { return true; }
        let target = if acting {
            let Some(t) = Target::open(p.pid, args) else { return true };
            Some(t)
        } else { None };
        let mut ok = accepts(&f.pid, p.pid);
        let mut start = 0;
        name.clear();
        let task = if need_stat {
            let Some(t) = p.stat(&mut buf) else { return true; };
            if hide && t.kernel() { return true; }
            start = t.start;
            ok &= f.stat(&t, now);
            Some(t)
        } else { None };
        if ok && need_status {
            let Some(b) = p.read(b"status", &mut buf) else { return true; };
            if direct && field(b, b"Tgid:").map_or(0, value) != p.pid as u64 { return true; }
            ok = f.status(b);
        } else if ok && !f.euid.is_empty() {
            ok = p.owner().is_some_and(|st| accepts(&f.euid, st.uid));
        }
        if ok { ok = f.extra(p, &mut buf); }
        if !ok && !inverse { return true; }
        if show_name || (ok && !full && re.is_some()) {
            if let Some(t) = &task { name.extend(&t.comm); }
            else if let Some(s) = p.comm(&mut buf) { name.extend(s); } else { return true; }
        }
        if ok && !full { if let Some(regex) = &mut re { ok = regex.find(&name, 0).is_some(); } }
        let read_args = ok && full && re.is_some() || show_args && !shell && (ok != inverse || full);
        if read_args && (task.as_ref().is_some_and(Task::no_args) || p.cmdline(&mut buf).is_none()) {
            let Some(t) = task.or_else(|| p.stat(&mut buf)) else { return true; };
            buf.0.clear();
            t.brackets(&mut buf.0);
        }
        if ok && full { if let Some(regex) = &mut re { ok = regex.find(&buf.0, 0).is_some(); } }
        if ok == inverse { return true; }
        if single {
            let key = (start, p.tid);
            if best.is_some_and(|b| if choice == b'n' { key <= b } else { key >= b }) { return true; }
            best = Some(key);
            found = 0;
            out.buf.clear();
            action.targets.clear();
        }
        found += 1;
        if let Some(mut t) = target {
            if action.echo {
                if shell { quote(&name, &mut t.name); } else { t.name.extend(&name); }
            }
            action.targets.push(t);
            return true;
        }
        if count { return true; }
        if quiet { return false; }
        if found > 1 { out.put(delim); }
        num(&mut out.buf, p.tid as u64);
        if show_args || show_name {
            out.buf.push(b' ');
            if show_args {
                if shell { quoted_args(p, &mut buf, &mut out.buf); }
                else { out.buf.extend(&buf.0); }
            } else if shell { quote(&name, &mut out.buf); }
            else { out.buf.extend(&name); }
        }
        if !single && out.buf.len() >= ARG_MAX { out.flush(); }
        true
    });
    if found == 0 && !full && pattern.is_some_and(|s| s.len() > 15 && !s.contains(&b'|') && !s.contains(&b'[')) {
        say(&[b"pattern that searches for process name longer than 15 characters will result in zero matches\nTry \x60", tool(), b" -f' option to match against the complete command line."]);
    }
    if acting { return action.finish(count); }
    if count { num(&mut out.buf, found); }
    if count || (!quiet && found != 0) { out.buf.push(b'\n'); }
    out.flush();
    i32::from(found == 0)
}
