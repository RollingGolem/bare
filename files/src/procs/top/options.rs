use super::*;

fn configured() -> bool {
    let present = |p: &[u8]| sys::do_stat(p, true).is_some() || sys::errno() != sys::ENOENT;
    if present(b"/etc/toprc") || present(b"/etc/topdefaultrc") { return true; }
    let Some(home) = rt::getenv(b"HOME").filter(|s| s.starts_with(b"/")) else { return true };
    if present(&[home, b"/.toprc"].concat()) { return true; }
    match rt::getenv(b"XDG_CONFIG_HOME").filter(|s| s.starts_with(b"/")) {
        Some(xdg) => present(&[xdg, b"/procps/toprc"].concat()),
        None => present(&[home, b"/.config/procps/toprc"].concat()),
    }
}

fn whole(s: &[u8]) -> Option<usize> {
    let s = s.trim_ascii_start();
    let s = s.strip_prefix(b"+").unwrap_or(s);
    let (base, s) = match s {
        [b'0', b'x' | b'X', r @ ..] => (16, r), [b'0', ..] => (8, s), _ => (10, s),
    };
    usize::from_str_radix(core::str::from_utf8(s).ok()?, base).ok().filter(|&n| n > 0 && n < i32::MAX as usize)
}

fn delay(s: &[u8]) -> Option<sys::Timespec> {
    let mut n = 0u64;
    let mut scale = 0u64;
    let mut digit = false;
    for &b in s {
        if matches!(b, b',' | b'.') && scale == 0 { scale = 1; }
        else if b.is_ascii_digit() && scale < 1_000_000_000 {
            n = n.checked_mul(10)?.checked_add((b - b'0') as u64)?;
            scale *= 10;
            digit = true;
        } else { return None; }
    }
    let f = (n as f64 / scale.max(1) as f64) as f32;
    if !digit || f >= i32::MAX as f32 { return None; }
    let sec = f as i64;
    Some(sys::Timespec { sec, nsec: ((f - sec as f32) * 1e9) as i64 })
}

fn long(s: Arg) -> Option<Arg> {
    Some(match s {
        b"batch" | b"batch-mode" => b"b", b"cmdline-toggle" => b"c", b"delay" => b"d",
        b"scale-summary-mem" => b"E", b"scale-task-mem" => b"e", b"threads-show" => b"H",
        b"idle-toggle" => b"i", b"iterations" => b"n", b"sort-override" => b"o", b"pid" => b"p",
        b"accum-time-toggle" => b"S", b"filter-any-user" => b"U", b"filter-only-euser" => b"u",
        b"width" => b"w", b"single-cpu-toggle" => b"1", _ => return None,
    })
}

impl Top {
    pub(super) fn parse(args: Args) -> Option<Self> {
        let mut batch = false;
        let mut t = Self { count: usize::MAX, delay: sys::Timespec { sec: 3, nsec: 0 },
            summary: 1, height: usize::MAX, ..Self::default() };
        let mut rest = args[1..].iter().copied().peekable();
        while let Some(a) = rest.next() {
            if a == b"--" && rest.peek().is_none() { break; }
            let mut value = None;
            let mut letters = if let Some(a) = a.strip_prefix(b"--") {
                let mut parts = a.splitn(2, |&b| b == b'=');
                let flag = long(parts.next()?)?;
                value = parts.next();
                flag
            } else { a.strip_prefix(b"-").filter(|s| !s.is_empty())? };
            while let Some((&c, more)) = letters.split_first() {
                letters = more;
                if !b"dEenopUuw".contains(&c) {
                    if value.is_some() { return None; }
                    match c {
                        b'b' => batch = true, b'c' => t.cmdline ^= true, b'H' => t.threads = true,
                        b'i' => t.active ^= true, b'S' => t.cumulative ^= true, b'1' => t.split ^= true,
                        _ => return None,
                    }
                    continue;
                }
                let val = if !letters.is_empty() { core::mem::take(&mut letters) }
                          else if let Some(v) = value { v }
                          else if c == b'w' && rest.peek().is_none_or(|a| a.starts_with(b"-")) {
                              t.width = usize::MAX;
                              continue;
                          } else { rest.next()? };
                let val = val.strip_prefix(b"=").unwrap_or(val);
                let val = if val.is_empty() { rest.next()? } else { val };
                match c {
                    b'n' => t.count = whole(val)?,
                    b'd' => t.delay = delay(val)?,
                    b'w' => { t.width = whole(val)?; if !(3..=512).contains(&t.width) { return None; } }
                    b'e' | b'E' => {
                        let [unit] = val else { return None };
                        let unit = b"kmgtpe".iter().position(|&b| b == unit.to_ascii_lowercase())?;
                        if c == b'E' { t.summary = unit; }
                        else if unit < 5 { t.scale = unit; } else { return None; }
                    }
                    b'p' if t.user.is_none() => {
                        for id in val.split(|&b| b == b',') {
                            if t.pids.len() == 20 { return None; }
                            let pid = i32::try_from(number(id.trim_ascii())?).ok()?;
                            let pid = if pid == 0 { unsafe { sys::getpid() } } else { pid } as u32;
                            if !t.pids.contains(&pid) { t.pids.push(pid); }
                        }
                    }
                    b'u' | b'U' if t.user.is_none() && t.pids.is_empty() => {
                        let name = val.strip_prefix(b"!").unwrap_or(val);
                        let uid = if name == b"0" { 0 } else if let Some(n) = whole(name) { n as u32 }
                                  else { ids::user(name)? };
                        t.user = Some((uid, c == b'U', val.starts_with(b"!")));
                    }
                    b'o' => {
                        let name = match val {
                            [b, field @ ..] if matches!(b, b'+' | b'-') => { t.ascending = *b == b'-'; field }
                            _ => val,
                        };
                        t.order = match name {
                            b"%CPU" => Cpu, b"PID" => Pid, b"PPID" => Ppid, b"UID" => Uid, b"USER" => User,
                            b"PR" => Priority, b"NI" => Nice, b"nTH" => Threads, b"P" => Processor,
                            b"TIME" | b"TIME+" => Time, b"S" => State, b"STARTED" => Started, b"ELAPSED" => Elapsed,
                            b"VIRT" => Mem(0), b"%MEM" | b"RES" => Mem(1), b"SHR" => Mem(2),
                            b"nMaj" => Major, b"nMin" => Minor, b"PGRP" => Pgrp, b"SID" => Sid,
                            b"COMMAND" => Command, _ => return None,
                        };
                    }
                    _ => return None,
                }
            }
        }
        if !batch || vmstat::closed() || configured() { return None; }
        t.hide = rt::getenv(b"LIBPROC_HIDE_KERNEL").is_some();
        let env = |name: &[u8]| rt::getenv(name).and_then(whole);
        if t.width == usize::MAX {
            t.height = env(b"LINES").unwrap_or(usize::MAX).max(3);
            t.width = env(b"COLUMNS").unwrap_or(512);
        } else if t.width == 0 {
            let (h, w) = vmstat::window();
            t.width = if h != 0 && w != 0 { w } else { env(b"COLUMNS").unwrap_or(80) };
        }
        t.width = t.width.clamp(3, 512);
        let pid = sys::read_file(b"/proc/sys/kernel/pid_max").map_or(5, |s| s.trim_ascii().len().clamp(5, 10));
        t.widths = [pid, 8, 3, 3, 7, 6, 6, 1, 5, 5, 9, 7];
        let mut room = t.width;
        for (i, w) in t.widths.iter_mut().enumerate() {
            if room <= *w { break; }
            if i == 11 { *w = room - 1; }
            room -= *w + 1;
            t.columns += 1;
        }
        // procps cannot sort on hidden cumulative time.
        if t.columns <= 10 && t.cumulative && t.order == Time { return None; }
        Some(t)
    }
}
