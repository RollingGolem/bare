use super::*;

const LONG: &[Long] = &[opt("all-tasks", b'a', 0), opt("pid", b'p', 0), opt("cpu-list", b'c', 0), HELP, VERSION];
const USAGE: Arg = b"Usage: taskset [options] <mask> <command> [args...]
       taskset [options] -p [mask] <pid>
Show or change CPU affinity. Masks are hexadecimal, with optional 0x prefix.
  -a, --all-tasks  operate on every thread of the process
  -p, --pid        use an existing process (0 for this task)
  -c, --cpu-list   use CPU numbers and ranges, e.g. 0,2,4-10:2
  -h, --help       show help
  -V, --version    show version
";

fn mask(s: &[u8], set: &mut [u64]) -> Option<()> {
    let mut digits = s.strip_prefix(b"0x").unwrap_or(s).iter().rev();
    let mut pos = 0;
    while let Some(&c) = digits.next() {
        let c = if c == b',' { *digits.next()? } else { c };
        let val = (c as char).to_digit(16)?;
        if let Some(word) = set.get_mut(pos / 16) { *word |= (val as u64) << (pos % 16 * 4); }
        pos += 1;
    }
    Some(())
}

fn list(s: &[u8], set: &mut [u64]) -> Option<()> {
    let mut parts = s.split(|&c| c == b',').peekable();
    while let Some(mut part) = parts.next() {
        let mut start = digits(&mut part, 10).ok()? as u32;
        let (mut end, mut step) = (start, 1);
        if let Some(i) = rt::memchr(part, b'-') {
            part = &part[i + 1..];
            end = digits(&mut part, 10).ok()? as u32;
            if let Some(i) = rt::memchr(part, b':') {
                part = &part[i + 1..];
                step = digits(&mut part, 10).ok()? as u32;
            }
        }
        // util-linux checks for trailing text only on the final range.
        if start > end || step == 0 || !part.is_empty() && parts.peek().is_none() { return None; }
        while start <= end && (start as usize) < set.len() * 64 {
            set[start as usize / 64] |= 1 << (start % 64);
            start = start.wrapping_add(step);
        }
    }
    Some(())
}

fn show_list(text: &mut String, set: &[u64]) {
    let mut cpus = set.iter().copied().enumerate().flat_map(|(i, mut word)| {
        core::iter::from_fn(move || {
            if word == 0 { return None; }
            let n = i * 64 + word.trailing_zeros() as usize;
            word &= word - 1;
            Some(n)
        })
    }).peekable();
    let mut next = cpus.next();
    let first = text.len();
    while let Some(a) = next {
        if first != text.len() { text.push(','); }
        let _ = write!(text, "{a}");
        next = cpus.next();
        let Some(b) = next else { break };
        let step = b - a;
        let mut end = b;
        while cpus.next_if_eq(&(end + step)).is_some() { end += step; }
        if end != b {
            let _ = write!(text, "-{end}");
            if step > 1 { let _ = write!(text, ":{step}"); }
            next = cpus.next();
        }
    }
}

fn get(pid: i32, set: &mut Vec<u64>) -> Result<(), i32> {
    loop {
        let n = unsafe { rt::call(204, pid as usize, set.len() * 8, set.as_mut_ptr() as usize, 0, 0, 0) }; // sched_getaffinity
        if n == -22 && set.len() < 16384 { set.resize(set.len() * 2, 0); continue; }
        if n <= 0 { return Err(-n as i32); }
        set.truncate(n as usize / 8);
        return Ok(());
    }
}

fn proc_file(pid: i32, name: &core::ffi::CStr) -> (i32, i32) {
    let dir = unsafe { sys::open(format!("/proc/{pid}\0").as_ptr(), sys::O_CLOEXEC, 0) };
    let fd = if dir < 0 { -1 } else { unsafe { rt::call(257, dir as usize, name.as_ptr() as usize, sys::O_CLOEXEC as usize, 0, 0, 0) as i32 } };
    (dir, fd)
}

fn restricted(pid: i32) -> Option<bool> {
    let (_, fd) = proc_file(pid, c"stat");
    if fd < 0 { return None; }
    let mut buf = [0; 1024];
    let n = unsafe { sys::read(fd, buf.as_mut_ptr(), buf.len()) };
    unsafe { sys::close(fd); }
    let buf = &buf[..n.max(0) as usize];
    let status = buf.get(rt::memrchr(buf, b')')? + 2..)?;
    let mut flags = status.split(|&c| c == b' ').nth(6)?;
    Some(digits(&mut flags, 10).ok()? & 0x04000000 != 0)
}

fn apply(pid: i32, old: &mut Vec<u64>, new: &[u64], as_list: bool, out: &mut Lines) -> bool {
    let error = |op: &str, e| {
        let id = if pid == 0 { unsafe { sys::getpid() } } else { pid };
        say(&[format!("failed to {op} pid {id}'s affinity: ").as_bytes(), &sys::strerr(e)]);
        false
    };
    for (change, when) in [(false, "current"), (true, "new")] {
        if change {
            if new.is_empty() { break; }
            let r = unsafe { rt::call(203, pid as usize, new.len() * 8, new.as_ptr() as usize, 0, 0, 0) }; // sched_setaffinity
            if r < 0 {
                if r != -1 && pid != 0 && restricted(pid) == Some(true) {
                    say(&[b"affinity cannot be set due to PF_NO_SETAFFINITY flag set"]);
                    return error("set", 22);
                }
                return error("set", -r as i32);
            }
        }
        if pid == 0 { continue; }
        if let Err(e) = get(pid, old) { return error("get", e); }
        let _ = write!(out.text, "pid {pid}'s {when} affinity ");
        if as_list {
            out.text.push_str("list: ");
            show_list(&mut out.text, old);
        } else {
            out.text.push_str("mask: ");
            let i = old.iter().rposition(|&w| w != 0).unwrap_or(0);
            let _ = write!(out.text, "{:x}", old[i]);
            for &w in old[..i].iter().rev() { let _ = write!(out.text, "{w:016x}"); }
        }
        out.line();
    }
    true
}

pub(super) fn run(args: Args) -> i32 {
    let (mut pid, mut all, mut as_list) = (0, false, false);
    let mut o = options(args, b"", LONG);
    while let Some((c, _)) = o.next() {
        match c as u8 {
            b'a' => all = true,
            b'c' => as_list = true,
            b'p' => {
                pid = number(args.last().unwrap(), b"invalid PID argument");
                if pid == 0 { pid = unsafe { sys::getpid() }; }
            }
            b'h' | b'V' => return info(c as u8, USAGE),
            _ => o.invalid(c),
        }
    }
    let n = o.free.len();
    if pid == 0 && n < 2 || pid != 0 && !(1..=2).contains(&n) { mistake(b"bad usage"); }
    let mut old = vec![0; 32];
    let mut new = vec![];
    if n > 1 {
        if get(0, &mut old).is_err() { die(1, &[b"cannot determine NR_CPUS; aborting"]); }
        new.resize(old.len(), 0);
        let s = o.free[0];
        if as_list {
            if list(s, &mut new).is_none() { die(1, &[b"failed to parse CPU list: ", s]); }
        } else if mask(s, &mut new).is_none() { die(1, &[b"failed to parse CPU mask: ", s]); }
    }
    let mut out = Lines::default();
    if all && pid != 0 {
        let (dir, fd) = proc_file(pid, c"task");
        if fd < 0 { crate::close(dir); return 0; }
        let mut buf = [0u8; 4096];
        loop {
            let n = unsafe { rt::call(217, fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) }; // getdents64
            if n <= 0 { break; }
            for (_, _, mut name) in sys::entries(&buf[..n as usize]) {
                let Ok(id) = digits(&mut name, 10) else { continue };
                if !apply(id as i32, &mut old, &new, as_list, &mut out) { return out.finish(1); }
            }
        }
        unsafe { sys::close(fd); sys::close(dir); }
    } else if !apply(pid, &mut old, &new, as_list, &mut out) { return out.finish(1); }
    if pid == 0 { execute(&o.free[1..], !as_list); }
    out.finish(0)
}
