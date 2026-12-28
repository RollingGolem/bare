use crate::*;
use bare::{cli::{Long, Options}, ids::{self, Names}, net};

const UNAME: &[Long] = &[
    Long("all", 97, 0), Long("kernel-name", 115, 0), Long("sysname", 115, 0), Long("nodename", 110, 0),
    Long("kernel-release", 114, 0), Long("release", 114, 0), Long("kernel-version", 118, 0), Long("machine", 109, 0),
    Long("processor", 112, 0), Long("hardware-platform", 105, 0), Long("operating-system", 111, 0),
    Long("help", 256, 0), Long("version", 257, 0),
];
const ID: &[Long] = &[
    Long("context", 90, 0), Long("group", 103, 0), Long("groups", 71, 0), Long("name", 110, 0),
    Long("real", 114, 0), Long("user", 117, 0), Long("zero", 122, 0), Long("help", 256, 0), Long("version", 257, 0),
];

pub fn main(args: &[&'static [u8]]) -> i32 {
    let tool = cli::base(args[0]);
    let (long, flags): (_, &[u8]) = match tool {
        b"uname" => (UNAME, b"snrvmpioa"),
        b"id" => (ID, b"ugGZnrza"),
        _ => (&ID[7..], b""),
    };
    let mut opt = Options::new(args, b"", b"", long, usage1);
    let mut mask = 0u16;
    while let Some((c, _)) = opt.next() {
        if c == 256 { cli::original(args); }
        if c == 257 { return about(); }
        if c == b'Z' as u32 && !stat::fs::selinux() {
            die(1, &[b"--context (-Z) works only on an SELinux-enabled kernel"]);
        }
        let Some(i) = rt::memchr(flags, c as u8) else { opt.invalid(c) };
        mask |= 1 << i;
    }
    if matches!(tool, b"id" | b"groups") { return identify(args, &opt.free, mask, tool == b"groups"); }
    if let Some(extra) = opt.free.first() { say(&[b"extra operand ", &cli::quote(extra)]); usage1() }
    if matches!(tool, b"whoami" | b"logname") {
        let uid = if tool == b"logname" {
            let id = sys::read_file(b"/proc/self/loginuid").ok();
            id.as_deref().and_then(|s| core::str::from_utf8(s).ok()?.parse::<u32>().ok())
                .filter(|&id| id != u32::MAX).unwrap_or_else(|| cli::original(args))
        } else { unsafe { sys::geteuid() } };
        if !ids::local(false) { cli::original(args); }
        let mut names = Names::default();
        let n = names.name(false, uid).unwrap_or_else(|| cli::original(args));
        cli::write(&[n, b"\n"].concat());
        return 0;
    }
    let mut u = [[0u8; 65]; 6];
    if unsafe { sys::uname(&mut u) } < 0 { cli::original(args); }
    let field = |k: usize| &u[k][..rt::memchr(&u[k], 0).unwrap_or(65)];
    if tool == b"hostid" {
        let id = sys::read_file(b"/etc/hostid").ok().and_then(|b| Some(u32::from_ne_bytes(b.get(..4)?.try_into().ok()?)))
            .or_else(|| net::host_ipv4(field(1)).map(|ip| u32::from_ne_bytes(ip).rotate_left(16)))
            .unwrap_or_else(|| cli::original(args));
        cli::write(format!("{id:08x}\n").as_bytes());
        return 0;
    }
    if tool == b"arch" { mask = 16; } else if mask == 0 { mask = 1; } else if mask & 256 != 0 { mask = 0x9f; }
    let mut out = Vec::new();
    for i in 0..8 {
        if mask & (1 << i) == 0 { continue; }
        if !out.is_empty() { out.push(b' '); }
        out.extend_from_slice(match i { 5 | 6 => b"unknown", 7 => b"GNU/Linux", _ => field(i) });
    }
    out.push(b'\n');
    cli::write(&out);
    0
}

fn context() -> Option<Vec<u8>> {
    let mut b = sys::read_file(b"/proc/self/attr/current").ok()?;
    if b.last() == Some(&0) { b.pop(); }
    (!b.is_empty() && b.contains(&b':')).then_some(b)
}
fn current_groups(out: &mut Vec<u32>) -> Option<()> {
    let mut small = [0u32; 32];
    let mut large;
    let mut n = unsafe { sys::getgroups(small.len() as i32, small.as_mut_ptr()) };
    let all = if n < 0 {
        let cap = unsafe { sys::getgroups(0, core::ptr::null_mut()) };
        if cap < 0 { return None; }
        large = vec![0; cap as usize];
        n = unsafe { sys::getgroups(cap, large.as_mut_ptr()) };
        if n < 0 { return None; }
        &large[..n as usize]
    } else { &small[..n as usize] };
    let k = out.len();
    for &g in all { if !out[..k].contains(&g) && out.last() != Some(&g) { out.push(g); } }
    Some(())
}

fn identify(args: &[&[u8]], users: &[&[u8]], flags: u16, groups: bool) -> i32 {
    let mode = if groups { 4 } else { flags & 15 };
    let names = groups || flags & 16 != 0;
    let real = flags & 32 != 0;
    let zero = flags & 64 != 0;
    if mode & 8 != 0 && !users.is_empty() { die(1, &[b"cannot print security context when user specified"]); }
    if mode.count_ones() > 1 { die(1, &[b"cannot print \"only\" of more than one choice"]); }
    if mode == 0 {
        if names || real { die(1, &[b"printing only names or real IDs requires -u, -g, or -G"]); }
        if zero { die(1, &[b"option --zero not permitted in default format"]); }
    }
    let delim = if zero { 0 } else { b'\n' };
    let mut out = Vec::new();
    if mode == 8 {
        out = context().unwrap_or_else(|| cli::original(args));
        out.push(delim);
        cli::write(&out);
        return 0;
    }
    if (!users.is_empty() || names || mode == 0) && !ids::local(mode == 0 || mode == 4) { cli::original(args); }
    let mut db = Names::default();
    for i in 0..users.len().max(1) {
        let mut gids = Vec::new();
        let (uid, gid, euid, egid) = if let Some(user) = users.get(i) {
            let p = db.account(user, !groups).unwrap_or_else(|| cli::original(args));
            let (uid, gid) = (p.uid, p.gid);
            if mode == 0 || mode == 4 {
                let name = p.name.to_vec();
                gids.push(gid);
                db.memberships(&name, &mut gids);
            }
            if groups { out.extend_from_slice(user); out.extend(b" : "); }
            (uid, gid, uid, gid)
        } else {
            let (u, g, eu, eg) = unsafe { (sys::getuid(), sys::getgid(), sys::geteuid(), sys::getegid()) };
            if mode == 0 || mode == 4 {
                if mode == 4 && g != eg { gids.push(g); }
                gids.push(eg);
                current_groups(&mut gids).unwrap_or_else(|| cli::original(args));
            }
            (u, g, eu, eg)
        };
        let mut emit = |out: &mut Vec<u8>, group, id: u32| {
            if !names { out.extend(id.to_string().as_bytes()); }
            if names || mode == 0 {
                let text = db.name(group, id).unwrap_or_else(|| cli::original(args));
                if !names { out.push(b'('); }
                out.extend_from_slice(text);
                if !names { out.push(b')'); }
            }
        };
        match mode {
            1 => emit(&mut out, false, if real { uid } else { euid }),
            2 => emit(&mut out, true, if real { gid } else { egid }),
            _ => {
                if mode == 0 {
                    out.extend(b"uid="); emit(&mut out, false, uid);
                    out.extend(b" gid="); emit(&mut out, true, gid);
                    if uid != euid { out.extend(b" euid="); emit(&mut out, false, euid); }
                    if gid != egid { out.extend(b" egid="); emit(&mut out, true, egid); }
                    out.extend(b" groups=");
                }
                for (k, g) in gids.into_iter().enumerate() {
                    if k > 0 { out.push(if mode == 0 { b',' } else if zero { 0 } else { b' ' }); }
                    emit(&mut out, true, g);
                }
                if mode == 0 && users.is_empty() && rt::getenv(b"POSIXLY_CORRECT").is_none() && stat::fs::selinux() {
                    if let Some(c) = context() { out.extend(b" context="); out.extend(c); }
                }
                if zero && users.len() > 1 { out.push(0); }
            }
        }
        out.push(delim);
    }
    cli::write(&out);
    0
}
