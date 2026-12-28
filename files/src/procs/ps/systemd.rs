use super::*;

fn path(data: &[u8]) -> Option<&[u8]> {
    let s = data.split(|&c| c == b'\n').find_map(|l| l.strip_prefix(b"0::"))?;
    if s.starts_with(b"/../") { return None; }
    Some(s.strip_suffix(b" (deleted)").unwrap_or(s))
}

pub(in crate::procs) fn root() -> Option<Vec<u8>> {
    let file = sys::read_file(b"/proc/1/cgroup").ok()?;
    let s = path(&file)?;
    Some(s.strip_suffix(b"/init.scope").unwrap_or(s).to_vec())
}

fn uid(s: &[u8]) -> Option<i32> {
    if s.len() > 1 && s[0] == b'0' { return None; }
    let n = number(s)?;
    (n < u32::MAX as u64 && n != 65535).then_some(n as i32)
}

// A manager's last leading slice and first non-slice unit. Subgroups belong to that unit.
fn manager<'a>(parts: &mut impl Iterator<Item = &'a [u8]>) -> (&'a [u8], &'a [u8]) {
    let mut slice = &b"-.slice"[..];
    for name in parts {
        let name = name.strip_prefix(b"_").unwrap_or(name);
        let Some(dot) = rt::memrchr(name, b'.') else { break; };
        let base = &name[..dot];
        if name.len() >= 256 || base.is_empty() || base[0] == b'@' || base.ends_with(b"@")
            || !base.iter().all(|c| c.is_ascii_alphanumeric() || b":-_.\\@".contains(c)) { break; }
        match &name[dot+1..] {
            b"slice" if !base.contains(&b'@') => slice = name,
            b"service" | b"socket" | b"target" | b"device" | b"mount" | b"automount" | b"swap" | b"timer" | b"path" | b"scope" => return (slice, name),
            _ => break,
        }
    }
    (slice, b"")
}

pub(in crate::procs) fn show(out: &mut Vec<u8>, name: &[u8], data: &[u8], root: &[u8]) {
    let Some(raw) = path(data) else { return; };
    let path = raw.strip_prefix(root).filter(|s| s.starts_with(b"/")).unwrap_or(raw);
    let mut parts = path.split(|&c| c == b'/').filter(|s| !s.is_empty());
    let (slice, unit) = manager(&mut parts);
    let session = || unit.strip_prefix(b"session-")?.strip_suffix(b".scope")
        .filter(|s| !s.is_empty() && s.iter().all(u8::is_ascii_alphanumeric));
    match name {
        b"slice" => out.extend(slice),
        b"unit" => out.extend(unit),
        b"ouid" => if let Some(n) = slice.strip_prefix(b"user-").and_then(|s| s.strip_suffix(b".slice")).and_then(uid) {
            print::signed(out, n);
        },
        b"uunit" => {
            if session().is_some() || unit.strip_prefix(b"user@").and_then(|s| s.strip_suffix(b".service")).and_then(uid).is_some()
                || unit.starts_with(b"capsule@") && unit.ends_with(b".service") {
                out.extend(manager(&mut parts).1);
            }
        }
        b"lsession" => if let Some(id) = session() { out.extend(id); },
        b"seat" => if let Some(id) = session() {
            if let Ok(s) = sys::read_file(&[b"/run/systemd/sessions/", id].concat()) {
                if let Some(seat) = field(&s, b"SEAT=") { out.extend(seat); }
            }
        },
        b"machine" if !unit.is_empty() => print::readlink(out, &[&b"/run/systemd/machines/unit:"[..], unit, b"\0"].concat()),
        _ => (),
    }
}
