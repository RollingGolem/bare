// The public local bus. No address parser, activation, interactive authorization or FD passing.
use bare::{fs::{self, Fd}, prelude::*, rt, sys};
use super::Arg;

const BUS: &[u8] = b"org.freedesktop.DBus";
const DRIVER: &[u8] = b"/org/freedesktop/DBus";
const SYSTEMD: &[u8] = b"org.freedesktop.systemd1";
const ROOT: &[u8] = b"/org/freedesktop/systemd1";
const MANAGER: &[u8] = b"org.freedesktop.systemd1.Manager";
const UNITS: &[u8] = b"a(ssssssouso)";

fn socket_at(dir: &Fd, name: &[u8], owner: u32) -> Option<Fd> {
    let node = dir.beneath(name, fs::PATH, 0).ok()?;
    let st = node.stat().ok()?;
    (fs::kind(&st) == 0o140000 && st.uid == owner).then_some(node)
}

fn connect(user: bool, uid: u32) -> Option<Fd> {
    let (dir, name, owner) = if user {
        let dir = format!("/run/user/{uid}");
        let address = format!("unix:path={dir}/bus");
        let session = rt::getenv(b"DBUS_SESSION_BUS_ADDRESS");
        let runtime = rt::getenv(b"XDG_RUNTIME_DIR");
        if session.is_none() && runtime.is_none() || session.is_some_and(|s| s != address.as_bytes())
            || runtime.is_some_and(|s| s != dir.as_bytes()) { return None; }
        (dir, b"bus".as_slice(), uid)
    } else {
        if rt::getenv(b"DBUS_SYSTEM_BUS_ADDRESS").is_some_and(|s| s != b"unix:path=/run/dbus/system_bus_socket")
            || !sys::is_dir(b"/run/systemd/system") { return None; }
        (String::from("/run/dbus"), b"system_bus_socket".as_slice(), 0)
    };
    let dir = fs::root(&[b"/"]).ok()?.source_dir(&dir.as_bytes()[1..], fs::PATH).ok()?;
    let st = dir.stat().ok()?;
    if st.uid != owner || st.mode & 0o022 != 0 { return None; }
    // Stock normally needs this socket. Check its presence, but only speak to the public bus.
    if user && rt::getenv(b"XDG_RUNTIME_DIR").is_some()
        && !super::boolean(rt::getenv(b"SYSTEMCTL_FORCE_BUS").unwrap_or(b"0"))? {
        socket_at(&dir, b"systemd/private", uid)?;
    }
    let node = socket_at(&dir, name, owner)?;

    // Connect to the inode checked above, then verify SO_PEERCRED before sending anything.
    let addr = format!("\x01\0/proc/self/fd/{}\0", node.0);
    unsafe {
        let n = fs::check(rt::call(41, 1, (1 | 0o4000 | sys::O_CLOEXEC) as usize, 0, 0, 0, 0)).ok()?;
        let fd = Fd(n as i32);
        if n < 3 || rt::call(42, n, addr.as_ptr() as usize, addr.len(), 0, 0, 0) != 0 { return None; }
        let (mut cred, mut size) = ([0u32; 3], 12u32);
        if rt::call(55, n, 1, 17, cred.as_mut_ptr() as usize, &mut size as *mut _ as usize, 0) != 0
            || size != 12 || cred[1] != owner { return None; }
        Some(fd)
    }
}

fn now() -> Option<i64> {
    let mut ts = sys::Timespec::default();
    if unsafe { sys::clock_gettime(1, &mut ts) } != 0 { return None; }
    Some(ts.sec * 1000 + ts.nsec / 1_000_000)
}

struct Socket { fd: Fd, until: i64 }
impl Socket {
    fn transfer(&self, len: usize, events: i16, mut op: impl FnMut(usize) -> isize) -> Option<()> {
        let mut pos = 0;
        while pos < len {
            let left = self.until - now()?;
            if left <= 0 { return None; }
            match op(pos) {
                n if n > 0 => pos += n as usize,
                -11 => {
                    let mut p = sys::Pollfd { fd: self.fd.0, events, revents: 0 };
                    if unsafe { sys::poll(&mut p, 1, left as i32) } <= 0 { return None; }
                }
                -4 => (),
                _ => return None,
            }
        }
        Some(())
    }
    fn send(&self, data: &[u8]) -> Option<()> {
        self.transfer(data.len(), 4, |i| unsafe {
            rt::call(44, self.fd.0 as usize, data[i..].as_ptr() as usize, data.len() - i, 0x4000, 0, 0) // MSG_NOSIGNAL
        })
    }
    fn read(&self, data: &mut [u8]) -> Option<()> {
        let len = data.len();
        self.transfer(len, 1, |i| unsafe {
            rt::call(0, self.fd.0 as usize, data[i..].as_mut_ptr() as usize, len - i, 0, 0, 0)
        })
    }
    fn auth(&self, uid: u32) -> Option<()> {
        let mut auth = b"\0AUTH EXTERNAL ".to_vec();
        for &digit in bare::num::digits(uid as u64, &mut [0; 20]) { auth.extend([b'3', digit]); }
        auth.extend(b"\r\n");
        self.send(&auth)?;
        let mut ok = [0; 37];
        self.read(&mut ok)?;
        (ok.starts_with(b"OK ") && ok[3..35].iter().all(u8::is_ascii_hexdigit) && ok.ends_with(b"\r\n")).then_some(())
    }
}

fn pad(v: &mut Vec<u8>, n: usize) { v.resize(v.len().next_multiple_of(n), 0); }
fn string(v: &mut Vec<u8>, s: &[u8]) {
    pad(v, 4);
    v.extend((s.len() as u32).to_le_bytes());
    v.extend(s);
    v.push(0);
}
fn strings<'a>(v: &mut Vec<u8>, items: impl Iterator<Item=&'a [u8]>) {
    pad(v, 4);
    let at = v.len();
    v.extend([0; 4]);
    for item in items { string(v, item); }
    let len = v.len() - at - 4;
    v[at..at+4].copy_from_slice(&(len as u32).to_le_bytes());
}
enum Method { Hello, Owner, Units, Property }
fn call(packet: &mut Vec<u8>, method: Method, body: &[u8]) {
    let (serial, dest, path, interface, member, sig): (u32, Arg, Arg, Arg, Arg, Arg) = match method {
        Method::Hello => (1, BUS, DRIVER, BUS, b"Hello", b""),
        Method::Owner => (2, BUS, DRIVER, BUS, b"GetNameOwner", b"s"),
        Method::Units => (3, SYSTEMD, ROOT, MANAGER, b"ListUnitsByPatterns", b"asas"),
        Method::Property => (3, SYSTEMD, ROOT, b"org.freedesktop.DBus.Properties", b"Get", b"ss"),
    };
    let mut h = Vec::with_capacity(224);
    h.extend([b'l', 1, 2, 1]); // METHOD_CALL | NO_AUTO_START
    h.extend((body.len() as u32).to_le_bytes());
    h.extend(serial.to_le_bytes());
    h.extend([0; 4]);
    for (id, ty, value) in [(1, b'o', path), (2, b's', interface), (3, b's', member), (6, b's', dest)] {
        pad(&mut h, 8);
        h.extend([id, 1, ty, 0]);
        string(&mut h, value);
    }
    if !sig.is_empty() {
        pad(&mut h, 8);
        h.extend([8, 1, b'g', 0, sig.len() as u8]);
        h.extend(sig);
        h.push(0);
    }
    let len = h.len() - 16;
    h[12..16].copy_from_slice(&(len as u32).to_le_bytes());
    pad(&mut h, 8);
    packet.extend(h);
    packet.extend(body);
}

pub struct Reader<'a> { data: &'a [u8], pos: usize }
impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self { Self { data, pos: 0 } }
    pub fn left(&self) -> usize { self.data.len() - self.pos }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let out = self.data.get(self.pos..self.pos+n)?;
        self.pos += n;
        Some(out)
    }
    pub fn align(&mut self, n: usize) -> Option<()> {
        self.take(self.pos.next_multiple_of(n) - self.pos)?.iter().all(|&b| b == 0).then_some(())
    }
    pub fn word(&mut self) -> Option<u32> {
        self.align(4)?;
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn terminated(&mut self, len: usize) -> Option<&'a [u8]> {
        let s = self.take(len)?;
        if self.take(1)? != [0] || s.contains(&0) { return None; }
        Some(s)
    }
    pub fn sig(&mut self) -> Option<&'a [u8]> {
        let len = self.take(1)?[0] as usize;
        self.terminated(len)
    }
    pub fn string(&mut self) -> Option<&'a [u8]> {
        let len = self.word()? as usize;
        let s = self.terminated(len)?;
        core::str::from_utf8(s).ok()?;
        Some(s)
    }
}

#[derive(Default)]
struct Header<'a> {
    path: &'a [u8], interface: &'a [u8], member: &'a [u8], reply: u32,
    destination: &'a [u8], sender: &'a [u8], sig: &'a [u8],
}
fn header(fields: &[u8]) -> Option<Header<'_>> {
    let mut r = Reader::new(fields);
    let mut h = Header::default();
    let mut seen = 0u16;
    while r.left() > 0 {
        r.align(8)?;
        let id = r.take(1)?[0];
        if id > 9 || seen & (1 << id) != 0 { return None; }
        seen |= 1 << id;
        match (id, r.sig()?) {
            (1, b"o") => h.path = r.string()?,
            (2, b"s") => h.interface = r.string()?,
            (3, b"s") => h.member = r.string()?,
            (5, b"u") => h.reply = r.word()?,
            (6, b"s") => h.destination = r.string()?,
            (7, b"s") => h.sender = r.string()?,
            (8, b"g") => h.sig = r.sig()?,
            (9, b"u") if r.word()? == 0 => (),
            _ => return None,
        }
    }
    Some(h)
}

fn unique(body: &[u8]) -> Option<&[u8]> {
    let mut r = Reader::new(body);
    let name = r.string()?;
    let number = name.strip_prefix(b":1.")?;
    (r.left() == 0 && name.len() <= 255 && !number.is_empty() && number.iter().all(u8::is_ascii_digit)).then_some(name)
}

impl Socket {
    fn reply(&self, serial: u32, to: &[u8], from: &[u8], sig: &[u8]) -> Option<Vec<u8>> {
        for _ in 0..2 {
            let mut fixed = [0; 16];
            self.read(&mut fixed)?;
            if fixed[0] != b'l' || !matches!(fixed[1], 2 | 4) || fixed[2] > 1 || fixed[3] != 1 { return None; }
            let mut r = Reader::new(&fixed[4..]);
            let size = r.word()? as usize;
            let limit = if sig == UNITS && fixed[1] == 2 { 8 << 20 } else { 4096 };
            if r.word()? == 0 || size > limit { return None; }
            let n = r.word()? as usize;
            let mut buf = [0; 4096];
            self.read(buf.get_mut(..n.next_multiple_of(8))?)?;
            if buf[n..n.next_multiple_of(8)].iter().any(|&b| b != 0) { return None; }
            let h = header(&buf[..n])?;
            if serial != 1 && h.destination != to { return None; }
            let mut body = vec![0; size];
            self.read(&mut body)?;
            if fixed[1] == 4 {
                if h.reply != 0 || h.sender != BUS || h.interface != BUS || h.path != DRIVER || h.member != b"NameAcquired"
                    || h.sig != b"s" || unique(&body)? != to { return None; }
                continue;
            }
            if h.reply != serial || h.sender != from || h.sig != sig || !h.path.is_empty() || !h.interface.is_empty()
                || !h.member.is_empty() || (serial == 1 && h.destination != unique(&body)?) { return None; }
            return Some(body);
        }
        None
    }
}

pub enum Query<'a> { Units(&'a [&'a [u8]], &'a [Vec<u8>]), Property(&'static [u8]) }

pub fn request(user: bool, query: Query) -> Option<Vec<u8>> {
    let uid = unsafe { sys::getuid() };
    let socket = Socket { fd: connect(user, uid)?, until: now()? + 1500 };
    socket.auth(uid)?;
    // Batch the greeting, owner lookup and one read. The bus supplies authenticated sender names.
    let mut packet = Vec::with_capacity(1024);
    packet.extend(b"BEGIN\r\n");
    call(&mut packet, Method::Hello, b"");
    let mut body = Vec::new();
    string(&mut body, SYSTEMD);
    call(&mut packet, Method::Owner, &body);
    body.clear();
    let sig = match query {
        Query::Units(states, names) => {
            strings(&mut body, states.iter().copied());
            strings(&mut body, names.iter().map(Vec::as_slice));
            call(&mut packet, Method::Units, &body);
            UNITS
        }
        Query::Property(name) => {
            string(&mut body, MANAGER);
            string(&mut body, name);
            call(&mut packet, Method::Property, &body);
            b"v"
        }
    };
    socket.send(&packet)?;
    let hello = socket.reply(1, b"", BUS, b"s")?;
    let to = unique(&hello)?;
    let owner = socket.reply(2, to, BUS, b"s")?;
    socket.reply(3, to, unique(&owner)?, sig)
}
