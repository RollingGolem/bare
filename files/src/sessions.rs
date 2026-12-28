use crate::*;
use bare::{cli::{Long, Options}, ids::{self, Names}, locale, path, time};

const WHO: &[Long] = &[
    Long("all", 97, 0), Long("boot", 98, 0), Long("count", 113, 0), Long("dead", 100, 0),
    Long("heading", 72, 0), Long("login", 108, 0), Long("message", 84, 0), Long("mesg", 84, 0),
    Long("process", 112, 0), Long("runlevel", 114, 0), Long("short", 115, 0), Long("time", 116, 0),
    Long("users", 117, 0), Long("writable", 84, 0), Long("lookup", 258, 0), Long("help", 256, 0), Long("version", 257, 0),
];
use crate::login::{self, Login, Session, SESSIONS, UTMP};
impl Login {
    fn when(&self) -> Vec<u8> {
        let mut result = vec![];
        time::strftime(if locale::cur(2).utf8 { b"%Y-%m-%d %H:%M" } else { b"%b %e %H:%M" }, &time::local(self.at), false, &mut result);
        result
    }
    fn terminal(&self, pink: bool, tty: Option<u32>, boot: i64) -> (u8, Vec<u8>) {
        let p = if self.line.starts_with(b"/") { self.line.clone() } else { [b"/dev/", &self.line[..]].concat() };
        let st = if self.line.is_empty() { None } else { sys::do_stat(&p, true) };
        let Some(st) = st else { return (b'?', if pink { b"?????".to_vec() } else { b"  ?".to_vec() }); };
        let enable = st.mode & 0o020 != 0 && (pink || tty.is_none_or(|t| t == st.gid));
        let mark = match (pink, enable) { (true, true) => b' ', (true, false) => b'*', (_, true) => b'+', _ => b'-' };
        let d = sys::now(0).sec - st.atime;
        let idle = if !pink && st.atime < boot { b" old".to_vec() }
            else if d < 60 { if pink { vec![] } else { b"  .".to_vec() } }
            else if d < 86_400 { format!("{:02}:{:02}", d / 3600, d / 60 % 60).into_bytes() }
            else if pink { format!("{}d", d / 86_400).into_bytes() } else { b" old".to_vec() };
        (mark, idle)
    }
}
fn read_entries(file: &[u8], check: bool) -> Option<Vec<Login>> {
    if file == b"/dev/null" { return Some(vec![]); }
    if file != UTMP || !sys::is_dir(SESSIONS) { return login::utmp(file); }
    let boot = login::utmp(file)?.into_iter().find(|l| l.kind == 2)?;
    let mut entries = vec![boot];
    let list = directory(SESSIONS)?;
    let mut names: Vec<_> = login::sessions(&list).collect();
    names.sort_unstable_by(|a, b| crate::ls::version(a, b));
    for id in names {
        let data = Session::read(id)?;
        let seat = data.get(b"SEAT=");
        if seat.is_empty() && data.get(b"TTY=").is_empty() { continue; }
        let mut row = data.login(id)?;
        if check && row.kind == 7 && row.pid > 0 && unsafe { sys::kill(row.pid, 0) } < 0 && sys::errno() == 3 { continue; }
        if row.host.is_empty() && data.get(b"TYPE=") == b"x11" { row.host.extend(data.get(b"DISPLAY=")); }
        if !seat.is_empty() { entries.push(Login { line: seat.to_vec(), ..row.clone() }); }
        if !row.line.is_empty() { entries.push(row); }
    }
    Some(entries)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let tool = cli::base(args[0]);
    let pink = tool == b"pinky";
    let users = tool == b"users";
    let mut opt = Options::new(args, b"", b"", &WHO[if pink { 14 } else if users { 15 } else { 0 }..], usage1);
    let mut flags = [false; 128];
    let mut lookup = false;
    let allowed: &[u8] = if pink { b"lbhpsfwiq" } else if users { b"" } else { b"abdHlmprqstTwu" };
    while let Some((c, _)) = opt.next() {
        match c {
            256 => cli::original(args),
            257 => return about(),
            258 => lookup = true,
            _ if !allowed.contains(&(c as u8)) => opt.invalid(c),
            _ => {
                if pink && c == 115 { flags[b'l' as usize] = false; }
                if c == 97 { for &b in b"bdlprtTu" { flags[b as usize] = true; } }
                flags[c as usize] = true;
            }
        }
    }
    let f = |c: u8| flags[c as usize];
    let operands = &opt.free;
    if pink && f(b'l') {
        if operands.is_empty() { say(&[b"no username specified; at least one must be specified when using -l"]); usage1() }
        return long(args, operands, f);
    }
    if !pink {
        if let Some(extra) = operands.get(if users { 1 } else { 2 }) { say(&[b"extra operand ", &cli::quote(extra)]); usage1() }
    }
    let file = if !pink && operands.len() == 1 { Some(operands[0]) } else { None };
    let entries = read_entries(file.unwrap_or(UTMP), file.is_none() && !pink).unwrap_or_else(|| cli::original(args));
    let mut out = Vec::new();
    if users || !pink && f(b'q') {
        let mut names: Vec<_> = entries.iter().filter(|e| e.user()).map(|e| &e.name[..e.name.iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1)]).collect();
        if users { names.sort_unstable(); }
        for (i,n) in names.iter().enumerate() { if i > 0 { out.push(b' '); } out.extend_from_slice(n); }
        if !users || !names.is_empty() { out.push(b'\n'); }
        if !users { out.extend(format!("# users={}\n", names.len()).as_bytes()); }
    } else {
        if lookup && entries.iter().any(|e| e.user() && !e.host.is_empty()) { cli::original(args); }
        if pink { short(args, &entries, operands, f, &mut out); }
        else { who(&entries, f, f(b'm') || operands.len() == 2, &mut out); }
    }
    cli::write(&out);
    0
}
fn left(out: &mut Vec<u8>, s: &[u8], min: usize) {
    out.extend_from_slice(s);
    out.resize(out.len() + min.saturating_sub(s.len()), b' ');
}
fn right(out: &mut Vec<u8>, s: &[u8], min: usize) {
    out.resize(out.len() + min.saturating_sub(s.len()), b' ');
    out.extend_from_slice(s);
}
fn time_len() -> usize { if locale::cur(2).utf8 { 16 } else { 12 } }
fn who(entries: &[Login], f: impl Fn(u8) -> bool, mine: bool, out: &mut Vec<u8>) {
    let mut show = [false; 9];
    for (i, c) in [(1,b'r'),(2,b'b'),(3,b't'),(5,b'p'),(6,b'l'),(7,b'u'),(8,b'd')] { show[i] = f(c); }
    let implicit = !show.contains(&true);
    show[7] |= implicit;
    let msg = f(b'T') || f(b'w');
    let pid = !implicit && (!f(b's') || f(b'd'));
    let idle = pid && (show[1] || show[6] || show[7] || show[8]);
    let exit = show[8];
    let mut row = |name: &[u8], mark: u8, line: &[u8], when: &[u8], wait: &[u8], id: &[u8], comment: &[u8], status: &[u8]| {
        left(out, name, 8); out.push(b' ');
        if msg { out.extend([mark, b' ']); }
        left(out, line, 12); out.push(b' ');
        left(out, when, time_len()); out.push(b' ');
        if idle { left(out, wait, 6); out.push(b' '); }
        if pid { right(out, id, 10); out.push(b' '); }
        left(out, comment, if exit { 8 } else { 0 });
        if exit { out.push(b' '); out.extend_from_slice(status); }
        while out.last() == Some(&b' ') { out.pop(); }
        out.push(b'\n');
    };
    if f(b'H') { row(b"NAME", b' ', b"LINE", b"TIME", b"IDLE", b"PID", b"COMMENT", b"EXIT"); }
    let term = if mine {
        if unsafe { sys::isatty(0) } == 0 { return; }
        let Ok(path) = path::readlink(b"/proc/self/fd/0") else { return; };
        path
    } else { vec![] };
    let tty = if msg { ids::group(b"tty") } else { None };
    let mut boot = 0;
    for e in entries {
        if e.kind == 2 { boot = e.at; }
        if !show[e.kind as usize] || mine && Some(&e.line[..]) != term.strip_prefix(b"/dev/") { continue; }
        let t = e.when();
        let p = e.pid.to_string();
        match e.kind {
            1 => {
                let level = [b"run-level ", &[e.pid as u8][..]].concat();
                let level = level.strip_suffix(&[0]).unwrap_or(&level);
                let last = match (e.pid >> 8) as u8 { b'N' => b'S', x @ 32..=126 => x, _ => 0 };
                let note = if last == 0 { vec![] } else { [b"last=", &[last][..]].concat() };
                row(b"", b' ', level, &t, b"", b"", &note, b"");
            }
            2 => row(b"", b' ', b"system boot", &t, b"", b"", b"", b""),
            3 => row(b"", b' ', b"clock change", &t, b"", b"", b"", b""),
            5 | 6 | 8 => {
                let id = [b"id=", &e.id[..]].concat();
                let status = if e.kind == 8 { format!("term={} exit={}",e.term,e.exit) } else { String::new() };
                row(if e.kind == 6 { b"LOGIN" } else { b"" }, b' ', &e.line, &t, b"", p.as_bytes(), &id, status.as_bytes());
            }
            7 if e.user() => {
                let (mark, wait) = if msg || idle { e.terminal(false, tty, boot) } else { (b' ',vec![]) };
                let comment = if e.host.is_empty() { vec![] } else { [b"(", &e.host[..], b")"].concat() };
                row(&e.name, mark, &e.line, &t, &wait, p.as_bytes(), &comment, b"");
            }
            _ => (),
        }
    }
}

fn full_name(p: &ids::Account) -> Vec<u8> {
    let mut full = vec![];
    for &c in p.gecos {
        if c == b',' { break; }
        if c == b'&' && !p.name.is_empty() { full.push(p.name[0].to_ascii_uppercase()); full.extend_from_slice(&p.name[1..]); }
        else { full.push(c); }
    }
    full
}
fn short(args: &[&[u8]], entries: &[Login], names: &[&[u8]], f: impl Fn(u8) -> bool, out: &mut Vec<u8>) {
    let idle = !f(b'q');
    let host = idle && !f(b'i');
    let full = host && !f(b'w');
    let mut db = Names::default();
    if full && !ids::local(false) { cli::original(args); }
    if !f(b'f') {
        left(out, b"Login", 9);
        if full { left(out, b"Name", 20); }
        left(out, b" TTY", 10);
        if idle { left(out, b"Idle", 7); }
        left(out, b"When", time_len());
        if host { out.extend(b" Where"); }
        out.push(b'\n');
    }
    for e in entries {
        if !e.user() || !names.is_empty() && !names.contains(&e.name.as_slice()) { continue; }
        left(out, &e.name, 8); out.push(b' ');
        if full {
            let p = db.account(&e.name, false).unwrap_or_else(|| cli::original(args));
            let n = full_name(&p);
            left(out, &n[..n.len().min(19)], 19); out.push(b' ');
        }
        let (mark, wait) = e.terminal(true, None, 0);
        out.push(mark); left(out, &e.line, 8); out.push(b' ');
        if idle { left(out, &wait, 6); out.push(b' '); }
        out.extend(e.when());
        if host && !e.host.is_empty() { out.push(b' '); out.extend_from_slice(&e.host); }
        out.push(b'\n');
    }
}
fn long(args: &[&[u8]], names: &[&[u8]], f: impl Fn(u8) -> bool) -> i32 {
    if !ids::local(false) { cli::original(args); }
    let mut db = Names::default();
    let mut out = Vec::new();
    for name in names {
        let p = db.account(name, false).unwrap_or_else(|| cli::original(args));
        for (flag, path) in [(b'h', &b"/.project"[..]), (b'p', b"/.plan")] {
            if !f(flag) && sys::do_stat(&[p.home, path].concat(), true).is_some() { cli::original(args); }
        }
        out.extend(b"Login name: "); left(&mut out, name, 28);
        out.extend(b"In real life:  "); out.extend(full_name(&p)); out.push(b'\n');
        if !f(b'b') {
            out.extend(b"Directory: "); left(&mut out, p.home, 29);
            out.extend(b"Shell:  "); out.extend(p.shell); out.push(b'\n');
        }
        out.push(b'\n');
    }
    cli::write(&out);
    0
}
