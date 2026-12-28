use super::*;

const NAMES: &[&str] = &[
    "EXIT", "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2", "PIPE",
    "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ", "VTALRM",
    "PROF", "WINCH", "POLL", "PWR", "SYS", "SIG32", "SIG33", "RTMIN",
];

pub(super) fn name(n: i32) -> String {
    match n {
        0 => "0".into(),
        35..=49 => format!("RTMIN+{}", n - 34),
        50..=63 => format!("RTMAX-{}", 64 - n),
        64 => "RTMAX".into(),
        _ => NAMES[n as usize].into(),
    }
}

fn number(s: &[u8]) -> Option<i32> {
    let s = core::str::from_utf8(s).ok()?;
    if s.as_bytes().first()?.is_ascii_digit() {
        let n = s.parse::<i32>().ok()?;
        return Some(n & if n < 256 { 127 } else { 255 });
    }
    let upper = s.to_ascii_uppercase();
    let s = upper.strip_prefix("SIG").unwrap_or(&upper);
    for (prefix, base) in [("RTMIN", 34i32), ("RTMAX", 64)] {
        if let Some(v) = s.strip_prefix(prefix) {
            let n = if v.is_empty() { base } else { base.checked_add(v.trim_ascii_start().parse::<i32>().ok()?)? };
            return (34..=64).contains(&n).then_some(n);
        }
    }
    match s {
        "IOT" => Some(6), "CLD" => Some(17), "IO" => Some(29),
        _ if s.as_bytes().first()?.is_ascii_digit() => s.parse().ok(),
        _ => NAMES[..32].iter().position(|&t| s == t).map(|i| i as i32),
    }
}

pub(super) fn parse(s: &[u8], allow_zero: bool) -> i32 {
    match number(s) {
        Some(n @ 1..=64) => n,
        Some(0) if allow_zero => 0,
        _ => mistake(&[&quoted(s), b": invalid signal"]),
    }
}

pub(super) const fn bit(n: i32) -> u64 { 1 << (n - 1) }
// These two real-time signals are reserved by glibc.
pub(super) const RESERVED: u64 = bit(32) | bit(33);

pub(super) fn mask(how: usize, set: Option<&u64>) -> u64 {
    let mut old = 0u64;
    let r = unsafe { rt::call(14, how, set.map_or(0, |s| s as *const _ as usize), &mut old as *mut _ as usize, 8, 0, 0) };
    if r < 0 { die(125, &[b"failed to change signal mask: ", &sys::strerr(-r as i32)]); }
    old
}

#[derive(Default)]
pub(super) struct Changes {
    action: u64, ignore: u64, required: u64, block: u64, unblock: u64,
    pub(super) list: bool,
}

impl Changes {
    pub(super) fn add(&mut self, op: u32, arg: Option<Arg>) {
        let mut set = 0;
        if let Some(s) = arg {
            for word in s.split(|&c| c == b',').filter(|a| !a.is_empty()) {
                let n = parse(word, false);
                if op == 260 && bit(n) & RESERVED != 0 { die(125, &[format!("failed to block signal {n}: Invalid argument").as_bytes()]); }
                set |= bit(n);
            }
        } else { set = !0; }
        if op != 260 {
            self.action |= set;
            if op == 259 { self.ignore |= set; } else { self.ignore &= !set; }
            if arg.is_some() { self.required |= set; } else { self.required = 0; }
        }
        set &= !RESERVED;
        match op {
            258 => { self.unblock |= set; self.block &= !set; }
            260 => { self.block |= set; self.unblock &= !set; }
            _ => (),
        }
    }

    pub(super) fn apply(&self, verbose: bool) {
        if self.action == 0 && self.block == 0 && self.unblock == 0 && !self.list { return; }
        let log = |s: String| { let _ = sys::write_all(2, s.as_bytes()); };
        for n in 1..=64 {
            let b = bit(n);
            if self.action & b == 0 { continue; }
            let ignore = self.ignore & b != 0;
            let a = sys::Sigaction { handler: ignore as usize, flags: 0, restorer: 0, mask: 0 };
            let reserved = b & RESERVED != 0;
            let failed = reserved || unsafe { sys::sigaction(n, &a, core::ptr::null_mut()) } < 0;
            if failed && self.required & b != 0 {
                let op = if reserved { "get" } else { "set" };
                die(125, &[format!("failed to {op} signal action for signal {n}: ").as_bytes(), &sys::strerr(if reserved { 22 } else { sys::errno() })]);
            }
            if verbose { log(format!("Reset signal {} ({n}) to {}{}\n", name(n), if ignore { "IGNORE" } else { "DEFAULT" }, if failed { " (failure ignored)" } else { "" })); }
        }
        if self.block | self.unblock != 0 {
            if verbose {
                for n in 1..=64 {
                    if (self.block | self.unblock) & bit(n) != 0 {
                        log(format!("signal {} ({n}) mask set to {}BLOCK\n", name(n), if self.block & bit(n) != 0 { "" } else { "UN" }));
                    }
                }
            }
            let old = mask(0, None);
            mask(2, Some(&((old | self.block) & !self.unblock)));
        }
        if self.list {
            let blocked = mask(0, None);
            for n in 1..=64 {
                if bit(n) & RESERVED != 0 { continue; }
                let what = match (blocked & bit(n) != 0, sys::get_signal(n) == 1) {
                    (true, true) => "BLOCK,IGNORE", (true, false) => "BLOCK", (false, true) => "IGNORE", _ => continue,
                };
                log(format!("{:<10} ({n:2}): {what}\n", name(n)));
            }
        }
    }
}
