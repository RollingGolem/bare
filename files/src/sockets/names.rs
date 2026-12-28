use super::*;

pub(super) const PROTOCOLS: &[Arg] = &[b"rtnl", b"unused", b"usersock", b"fw", b"tcpdiag", b"nflog",
    b"xfrm", b"selinux", b"iscsi", b"audit", b"fiblookup", b"connector", b"nft", b"ip6fw", b"dec-rt",
    b"uevent", b"genl", b"", b"scsi-trans", b"ecryptfs", b"rdma", b"crypto"];

pub(super) const ETHER: &[(u32, Arg)] = &[
    (1,b"802_3"), (2,b"ax25"), (3,b"all"), (4,b"802_2"), (5,b"snap"), (6,b"ddcmp"), (7,b"wan_ppp"),
    (8,b"ppp_mp"), (9,b"localtalk"), (12,b"can"), (16,b"ppptalk"), (17,b"tr_802_2"), (21,b"mobitex"),
    (22,b"control"), (23,b"irda"), (24,b"econet"), (0x60,b"loop"), (0x200,b"pup"), (0x201,b"pupat"),
    (0x800,b"ip"), (0x805,b"x25"), (0x806,b"arp"), (0x8ff,b"bpq"), (0xa00,b"ieeepup"), (0xa01,b"ieeepupat"),
    (0x6000,b"dec"), (0x6001,b"dna_dl"), (0x6002,b"dna_rc"), (0x6003,b"dna_rt"), (0x6004,b"lat"),
    (0x6005,b"diag"), (0x6006,b"cust"), (0x6007,b"sca"), (0x6558,b"teb"), (0x8035,b"rarp"),
    (0x809b,b"atalk"), (0x80f3,b"aarp"), (0x8100,b"802.1Q"), (0x8137,b"ipx"), (0x86dd,b"ipv6"),
    (0x8847,b"mpls_uc"), (0x8848,b"mpls_mc"), (0x884c,b"atmmpoa"), (0x8863,b"ppp_disc"),
    (0x8864,b"ppp_ses"), (0x8884,b"atmfate"), (0x8892,b"profinet"), (0x88a2,b"aoe"), (0x88a4,b"ethercat"),
    (0x88a8,b"802.1ad"), (0x88ca,b"tipc"), (0x88cc,b"LLDP"), (0x8902,b"cfm"),
];

pub(super) fn ephemeral() -> (u32, u32) {
    let file = rt::getenv(b"PROC_IP_LOCAL_PORT_RANGE").unwrap_or(b"/proc/sys/net/ipv4/ip_local_port_range");
    sys::read_file(file).ok().and_then(|s| {
        let mut it = words(&s).filter_map(decimal);
        Some((it.next()?, it.next()?))
    }).unwrap_or((1024, 4999))
}

fn service(line: &[u8]) -> Option<(&[u8], u16, u32)> {
    let mut fields = words(line);
    let name = fields.next()?;
    if name.starts_with(b"#") { return None; }
    let mut spec = fields.next()?.split(|&c| c == b'/');
    let port = u16::try_from(decimal(spec.next()?)?).ok()?;
    let db = match spec.next()? { b"tcp" => TCP, b"udp" => UDP, _ => 0 };
    Some((name, port, db))
}

#[derive(Default)]
struct File { ptr: usize, len: usize }
impl Drop for File {
    fn drop(&mut self) {
        if self.len != 0 { unsafe { rt::call(11, self.ptr, self.len, 0, 0, 0, 0); } }
    }
}

impl File {
    fn services() -> Self {
        unsafe {
            let fd = sys::open(c"/etc/services".as_ptr().cast(), sys::O_RDONLY | sys::O_CLOEXEC, 0);
            if fd < 0 { return Self::default(); }
            let len = sys::do_fstat(fd).and_then(|s| u32::try_from(s.size).ok()).unwrap_or(0) as usize;
            let p = rt::call(9, 0, len, 1, 2, fd as usize, 0); // mmap(PROT_READ, MAP_PRIVATE)
            sys::close(fd);
            if p <= 0 { Self::default() } else { Self { ptr: p as usize, len } }
        }
    }

    fn bytes(&self) -> &[u8] {
        if self.len == 0 { return &[]; }
        unsafe { core::slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }
}

// Only parse lines that contain the requested service or port.
fn candidates<'a>(mut data: &'a [u8], key: &'a [u8]) -> impl Iterator<Item=&'a [u8]> {
    core::iter::from_fn(move || {
        let at = rt::memmem(data, key)?;
        let start = rt::memrchr(&data[..at], b'\n').map_or(0, |i| i+1);
        let end = rt::memchr(&data[at..], b'\n').map_or(data.len(), |i| at+i);
        let line = &data[start..end];
        data = data.get(end+1..).unwrap_or_default();
        Some(line.split(|&c| c == b'#').next().unwrap())
    })
}

pub(super) fn port(name: &[u8], tables: u32) -> Option<i64> {
    let file = File::services();
    let mut found = None;
    for line in candidates(file.bytes(), name) {
        let Some((s, n, db)) = service(line) else { continue; };
        if tables & db == 0 || s != name && !words(line).skip(2).any(|w| w == name) { continue; }
        if db == TCP || tables & TCP == 0 { return Some(n as i64); }
        if found.is_none() { found = Some(n as i64); }
    }
    found
}

#[derive(Default)]
pub(super) struct Services {
    range: Option<(u32, u32)>, file: File, by_port: Vec<u32>, probes: usize, protocols: Vec<Vec<u8>>,
}

impl Services {
    pub(super) fn name(&mut self, port: u32, db: u32) -> Option<&[u8]> {
        if db == RAW {
            if self.protocols.is_empty() {
                self.protocols = vec![Vec::new(); 256];
                let data = sys::read_file(b"/etc/protocols").unwrap_or_default();
                for line in data.split(|&b| b == b'\n') {
                    let mut w = words(line);
                    let Some(name) = w.next() else { continue; };
                    if name.starts_with(b"#") { continue; }
                    let Some(n) = w.next().and_then(decimal).filter(|&n| n < 256) else { continue; };
                    let slot = &mut self.protocols[n as usize];
                    if slot.is_empty() { slot.extend(name); }
                }
            }
            let name = self.protocols.get(port as usize)?;
            return (!name.is_empty()).then_some(name);
        }
        let &(lo, hi) = &*self.range.get_or_insert_with(ephemeral);
        if (lo..=hi).contains(&port) { return None; }
        if self.by_port.is_empty() {
            self.file = File::services();
            self.by_port = vec![0; 3 * 65536];
        }
        let data = self.file.bytes();
        // The three slots for a port are any protocol, TCP and UDP.
        let slot = |n: u32, db: u32| n as usize * 3 + db as usize;
        let i = slot(port, db);
        let offset = |name: &[u8]| (name.as_ptr() as usize - data.as_ptr() as usize + 1) as u32;
        // A few vector searches cost less than indexing the whole table.
        if self.by_port[i] == 0 && self.probes < 12 {
            self.probes += 1;
            let proto: &[u8] = match db { UDP => b"/udp", TCP => b"/tcp", _ => b"/" };
            let key = [digits(port as u64, &mut [0;20]), proto].concat();
            self.by_port[i] = candidates(data, &key).find_map(|line| {
                let (name, n, table) = service(line)?;
                (n as u32 == port && (db == 0 || db == table)).then(|| offset(name))
            }).unwrap_or(u32::MAX);
        } else if self.by_port[i] == 0 && self.probes == 12 {
            self.probes += 1;
            let mut data = data;
            while !data.is_empty() {
                let end = rt::memchr(data, b'\n').unwrap_or(data.len());
                if let Some((name, n, db)) = service(&data[..end]) {
                    for key in [db, 0] {
                        let pos = &mut self.by_port[slot(n as u32, key)];
                        if *pos == 0 { *pos = offset(name); }
                    }
                }
                data = data.get(end+1..).unwrap_or_default();
            }
        }
        words(data.get(self.by_port[i].wrapping_sub(1) as usize..)?).next()
    }
}

fn ifreq(mut req: [u8; 40], command: usize) -> Option<[u8; 40]> {
    unsafe {
        let fd = rt::call(41, V4 as usize, 2 | sys::O_CLOEXEC as usize, 0, 0, 0, 0);
        if fd < 0 { return None; }
        let ok = rt::call(16, fd as usize, command, req.as_mut_ptr() as usize, 0, 0, 0) == 0;
        sys::close(fd as i32);
        ok.then_some(req)
    }
}

pub(super) fn index(name: &[u8]) -> Option<u32> {
    if name.len() >= 16 { return None; }
    let mut req = [0u8; 40];
    req[..name.len()].copy_from_slice(name);
    let result = ifreq(req, 0x8933)?; // SIOCGIFINDEX
    Some(u32::from_ne_bytes(result[16..20].try_into().unwrap()))
}

pub(super) fn device(index: u32) -> Vec<u8> {
    let mut req = [0u8; 40];
    req[16..20].copy_from_slice(&index.to_ne_bytes());
    if let Some(found) = ifreq(req, 0x8910) { // SIOCGIFNAME
        return found[..rt::memchr(&found, 0).unwrap_or(16)].to_vec();
    }
    let mut name = b"if".to_vec();
    num(&mut name, index as u64);
    name
}

fn proc_path(pid: u32, suffix: &[u8]) -> Vec<u8> {
    [b"/proc/", digits(pid as u64, &mut [0;20]), suffix].concat()
}

pub(super) fn task(pid: u32) -> Option<Vec<u8>> {
    let s = sys::read_file(&proc_path(pid, b"/stat")).ok()?;
    let name = &s[rt::memchr(&s, b'(')? + 1..];
    Some(name[..rt::memchr(name, b')')?].to_vec())
}

fn ids(path: &[u8], mut visit: impl FnMut(i32, u32, &[u8])) {
    let fd = unsafe { sys::open(path.as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) };
    if fd < 0 { return; }
    if let Ok(list) = sys::list(fd) {
        for (_, _, s) in sys::entries(&list) {
            if let Some(n) = decimal(&s[..s.len()-1]) { visit(fd, n, s); }
        }
    }
    unsafe { sys::close(fd); }
}

struct Task { name: Vec<u8>, pid: u32, tid: u32 }

#[derive(Default)]
pub(super) struct Users {
    tasks: Vec<Task>,
    sockets: Vec<(u32, u32, u32)>, // inode, task, descriptor
}

impl Users {
    fn scan(&mut self, pid: u32, tid: u32) {
        let index = self.tasks.len();
        ids(&proc_path(tid, b"/fd\0"), |dir, fd, s| {
            let mut link = [0u8; 32];
            let n = unsafe { rt::call(267, dir as usize, s.as_ptr() as usize, link.as_mut_ptr() as usize, link.len(), 0, 0) };
            if n < 10 || !link.starts_with(b"socket:[") { return; }
            let Some(ino) = decimal(&link[8..n as usize - 1]) else { return; };
            if self.tasks.len() == index {
                let mut name = task(tid).unwrap_or_default();
                for c in &mut name {
                    if c.is_ascii_control() { *c = b'.'; }
                    else if !c.is_ascii() { *c = b'?'; }
                }
                self.tasks.push(Task { name, pid, tid });
            }
            self.sockets.push((ino, index as u32, fd));
        });
    }

    pub(super) fn read(threads: bool) -> Users {
        let mut users = Users::default();
        ids(b"/proc\0", |_, pid, _| {
            users.scan(pid, pid);
            if threads {
                ids(&proc_path(pid, b"/task\0"), |_, tid, _| {
                    if pid != tid { users.scan(pid, tid); }
                });
            }
        });
        users.sockets.sort_unstable();
        users
    }

    pub(super) fn show(&self, ino: u32, threads: bool, out: &mut Vec<u8>) {
        let end = self.sockets.partition_point(|s| s.0 <= ino);
        let start = out.len();
        for &(id, task, fd) in self.sockets[..end].iter().rev() {
            if id != ino { break; }
            let t = &self.tasks[task as usize];
            if out.len() == start { out.extend(b" users:("); } else { out.push(b','); }
            out.extend(b"(\"");
            out.extend(&t.name);
            out.extend(b"\",pid=");
            num(out, t.pid as u64);
            if threads { out.extend(b",tid="); num(out, t.tid as u64); }
            out.extend(b",fd=");
            num(out, fd as u64);
            out.push(b')');
        }
        if out.len() != start { out.push(b')'); }
    }
}
