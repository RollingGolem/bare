// Login records shared by who, pinky, users, uptime and w.
use crate::*;

pub const UTMP: &[u8] = b"/var/run/utmp";
pub const SESSIONS: &[u8] = b"/run/systemd/sessions/";
#[derive(Clone, Default)]
pub struct Login {
    pub kind: u8, pub pid: i32, pub at: i64, pub name: Vec<u8>, pub line: Vec<u8>, pub host: Vec<u8>, pub id: Vec<u8>,
    pub term: i16, pub exit: i16, pub addr: [u8; 16], pub uid: Option<u32>,
}
impl Login {
    pub fn user(&self) -> bool { self.kind == 7 && !self.name.is_empty() }
}
pub fn sessions(list: &[u8]) -> impl Iterator<Item=&[u8]> {
    sys::entries(list).filter(|(_, kind, name)| *kind == 8 && name[0] != b'.').map(|(_, _, name)| &name[..name.len() - 1])
}
pub struct Session(Vec<u8>);
impl Session {
    pub fn read(id: &[u8]) -> Option<Self> { sys::read_file(&[SESSIONS, id].concat()).ok().map(Self) }
    pub fn get(&self, k: &[u8]) -> &[u8] { self.0.split(|&c| c == b'\n').find_map(|l| l.strip_prefix(k)).unwrap_or_default() }
    pub fn user(&self) -> bool { self.get(b"CLASS=").starts_with(b"user") }
    pub fn login(&self, id: &[u8]) -> Option<Login> {
        let num = |key: &[u8]| core::str::from_utf8(self.get(key)).ok()?.parse::<i64>().ok();
        Some(Login {
            kind: if self.user() { 7 } else { 6 }, id: id.to_vec(),
            pid: num(b"LEADER=").unwrap_or(0) as i32, at: num(b"REALTIME=")? / 1_000_000,
            name: self.get(b"USER=").to_vec(), line: self.get(b"TTY=").to_vec(), host: self.get(b"REMOTE_HOST=").to_vec(),
            uid: num(b"UID=").and_then(|n| n.try_into().ok()), ..Login::default()
        })
    }
}

fn field(s: &[u8]) -> Vec<u8> { s[..rt::memchr(s, 0).unwrap_or(s.len())].to_vec() }
pub fn utmp(file: &[u8]) -> Option<Vec<Login>> {
    let Some(st) = sys::do_stat(file, true) else { return Some(vec![]) };
    if st.mode & sys::S_IFMT != sys::S_IFREG || st.size > 16 << 20 { return None; }
    let bytes = sys::read_file(file).ok()?;
    let mut entries = vec![];
    for b in bytes.chunks_exact(384) {
        if b[1] != 0 || b[0] > 8 { continue; }
        let i = |k| i32::from_ne_bytes(b[k..k+4].try_into().unwrap());
        entries.push(Login { kind: b[0], pid: i(4), at: i(340) as u32 as i64, name: field(&b[44..76]),
            line: field(&b[8..40]), host: field(&b[76..332]), id: field(&b[40..44]), term: i(332) as i16, exit: (i(332) >> 16) as i16,
            addr: b[348..364].try_into().unwrap(), uid: None });
    }
    Some(entries)
}
