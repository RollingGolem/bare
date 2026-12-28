use super::*;
use crate::sort::lines::Lines;
use crate::stat::fs;

mod net;
mod scan;
mod show;

const USAGE: &[u8] = b"Usage: fuser [-fIMuvw] [-a|-s] [-4|-6] [-c|-m|-n SPACE]
             [-k [-i] [-SIGNAL]] NAME...
       fuser -l
       fuser -V
Show which processes use the named files, sockets, or filesystems.

  -a,--all              display unused files too
  -i,--interactive      ask before killing (ignored without -k)
  -I,--inode            use always inodes to compare files
  -k,--kill             kill processes accessing the named file
  -l,--list-signals     list available signal names
  -m,--mount            show all processes using the named filesystems or
                        block device
  -M,--ismountpoint     fulfill request only if NAME is a mount point
  -n,--namespace SPACE  search in this name space (file, udp, or tcp)
  -s,--silent           silent operation
  -SIGNAL               send this signal instead of SIGKILL
  -u,--user             display user IDs
  -v,--verbose          verbose output
  -w,--writeonly        kill only processes with write access
  -V,--version          display version information
  -4,--ipv4             search IPv4 sockets only
  -6,--ipv6             search IPv6 sockets only
  udp/tcp names: [local_port][,[rmt_host][,[rmt_port]]]

";

#[derive(Default)]
struct Flags { all: bool, silent: bool, user: bool, verbose: bool, v4: bool, v6: bool, point: bool }
struct Request { name: Arg, space: Arg, mount: bool }
enum End { Scan, List, Version, Usage(Vec<u8>) }

fn invalid(s: &[u8]) -> End { End::Usage(cli::message(&[b"Invalid option ", s])) }

fn parse(args: Args, f: &mut Flags, requests: &mut Vec<Request>) -> End {
    // Never resolve even the first file in a command that can signal a process.
    for a in &args[1..] {
        match *a {
            b"--kill" | b"--interactive" | b"--writeonly" => cli::original(args),
            [b'-', b'-', ..] => (),
            [b'-', s @ ..] if s.iter().any(|c| matches!(c, b'k' | b'i' | b'w')) => cli::original(args),
            _ => (),
        }
    }
    let mut space: Arg = b"file";
    let mut mount = false;
    let mut words = args[1..].iter().copied();
    while let Some(a) = words.next() {
        let flags: &[u8] = match a {
            b"--" => break,
            b"--all" => b"a", b"--inode" => b"I", b"--list-signals" => b"l", b"--mount" => b"m",
            b"--ismountpoint" => b"M", b"--namespace" => b"n", b"--silent" => b"s", b"--user" => b"u",
            b"--verbose" => b"v", b"--version" => b"V", b"--ipv4" => b"4", b"--ipv6" => b"6",
            [b'-', b'-', ..] => return invalid(a),
            [b'-', s @ ..] => s,
            _ => {
                let (name, space) = match rt::memchr(a, b'/') {
                    Some(k) if k > 0 && matches!(&a[k + 1..], b"file" | b"tcp" | b"udp") => (&a[..k], &a[k + 1..]),
                    _ => (a, space),
                };
                if space != b"file" && (mount || f.point) {
                    return End::Usage(b"You can only use files with mountpoint options\n".to_vec());
                }
                requests.push(Request { name, space, mount });
                continue;
            }
        };
        for &c in flags {
            match c {
                b'a' => f.all = true,
                b'I' | b'f' => (),
                b'c' | b'm' => mount = true,
                b'M' => f.point = true,
                b'n' => {
                    let Some(s) = words.next() else { return End::Usage(b"Namespace option requires an argument.\n".to_vec()); };
                    if !matches!(s, b"tcp" | b"udp" | b"file") { return End::Usage(b"Invalid namespace name\n".to_vec()); }
                    space = s;
                    break;
                }
                b's' => f.silent = true,
                b'u' => f.user = true,
                b'v' => f.verbose = true,
                b'4' => f.v4 = true,
                b'6' => f.v6 = true,
                b'l' => return End::List,
                b'V' => return End::Version,
                b'h' => return End::Usage(vec![]),
                b'A'..=b'Z' | b'0'..=b'9' => cli::original(args),
                _ => return invalid(&[c]),
            }
        }
    }
    End::Scan
}

type Key = (u64, u64); // device and inode, or a socket inode, or a whole device
const SOCKET: u64 = u64::MAX;
const FILE: u8 = 1;
const WRITE: u8 = 2;
const ROOT: u8 = 4;
const CWD: u8 = 8;
const EXE: u8 = 16;
const MAP: u8 = 32;
const MOUNT: u8 = 64;
const SWAP: u8 = 128;

struct Owner { pid: u32, uid: u32, comm: Vec<u8> }
struct Hit { owner: usize, access: u8 }
#[derive(Default)]
struct Target { label: Vec<u8>, skip: bool, hits: Vec<Hit> }
#[derive(Default)]
struct Search {
    targets: Vec<Target>, index: Vec<(Key, usize)>, owners: Vec<Owner>,
    files: bool, dirs: bool, maps: bool, mounts: bool, sockets: bool,
}

// Proc tables can be much larger than the set of files or sockets we seek.
struct Table(Lines);
impl Table {
    fn new(path: &[u8]) -> Option<Self> { Some(Self(Lines::new(open(path, 0)?, 32 << 10))) }
    fn row(&mut self) -> Option<&[u8]> { self.0.advance(b'\n').ok()?.then(|| self.0.current()) }
}
impl Drop for Table { fn drop(&mut self) { close(self.0.fd); } }

// PSmisc permits ".." after an existing file or an unsearchable directory.
fn parents(p: &[u8]) -> Option<Vec<u8>> {
    let mut out = if p.starts_with(b"/") { b"/".to_vec() } else { sys::cwd()? };
    for part in p.split(|&c| c == b'/') {
        match part {
            b"" | b"." => (),
            b".." => {
                out = path::resolve(&out, path::Require::All, path::Links::Physical).ok()?;
                out.truncate(path::dir(&out).len());
            }
            _ => { if out.len() > 1 { out.push(b'/'); } out.extend(part); }
        }
    }
    path::resolve(&out, path::Require::All, path::Links::Physical).ok()
}

fn file(name: &[u8], diag: &mut Vec<u8>) -> (Vec<u8>, Option<sys::Stat>) {
    let mut p = name;
    while p.len() > 1 && (p.ends_with(b"/") || p.ends_with(b"/.")) { p = &p[..p.len() - 1]; }
    let mut buf = [0u8; 4097];
    let real = unsafe { sys::realpath(sys::cstr(p).as_ptr(), buf.as_mut_ptr()) };
    let mut label = if !real.is_null() && buf[0] == b'/' {
        buf[..rt::memchr(&buf, 0).unwrap()].to_vec()
    } else if real.is_null() && matches!(sys::errno(), 13 | 20) && p.split(|&c| c == b'/').any(|s| s == b"..") {
        parents(p).unwrap_or_else(|| name.to_vec())
    } else { name.to_vec() };
    let mut st = sys::do_stat(&label, true);
    if st.is_none() && !real.is_null() && label != name {
        // An open but unlinked file can still be addressed via /proc/PID/fd.
        label = name.to_vec();
        st = sys::do_stat(&label, true);
    }
    if st.is_none() {
        let e = sys::errno();
        if e == sys::ENOENT {
            diag.extend(b"Specified filename "); diag.extend(name); diag.extend(b" does not exist.\n");
        } else {
            diag.extend(b"Cannot stat "); diag.extend(name); diag.extend(b": "); diag.extend(sys::strerr(e)); diag.push(b'\n');
        }
        return (name.to_vec(), None);
    }
    (label, st)
}

impl Search {
    fn kernel(&mut self, n: usize, kind: u8, name: &[u8]) {
        self.targets[n].hits.push(Hit { owner: self.owners.len(), access: kind });
        self.owners.push(Owner { pid: 0, uid: 0, comm: name.to_vec() });
    }
}

fn usage(msg: &[u8]) -> i32 {
    let _ = sys::write_all(2, msg);
    let _ = sys::write_all(2, USAGE);
    1
}

pub(super) fn run(args: Args) -> i32 {
    let mut f = Flags::default();
    let mut requests = vec![];
    let end = parse(args, &mut f, &mut requests);
    if f.silent { f.user = false; f.verbose = false; }
    if (f.user || f.verbose) && !ids::local(false) { cli::original(args); }
    let mut diag = vec![];
    let mut search = Search::default();
    let mut sockets = vec![];
    let mut services = None;
    let mut files = vec![];
    for (i, r) in requests.iter().enumerate() {
        let label = if r.space == b"file" {
            let (label, st) = file(r.name, &mut diag);
            files.push((i, st));
            label
        } else {
            if let Some(socket) = net::parse(args, r, i, &mut services, &mut diag) { sockets.push(socket); }
            [r.name, b"/", r.space].concat()
        };
        search.targets.push(Target { label, ..Target::default() });
    }
    let end = if matches!(end, End::Scan) {
        if !files.is_empty() { search.files(args, &requests, files, &f, &mut diag); }
        if requests.is_empty() { End::Usage(b"No process specification given\n".to_vec()) }
        else if f.all && f.silent { End::Usage(b"all option cannot be used with silent option.\n".to_vec()) }
        else if f.v4 && f.v6 { End::Usage(b"You cannot search for only IPv4 and only IPv6 sockets at the same time\n".to_vec()) }
        else {
            net::resolve(&sockets, &f, &mut search);
            if !search.index.is_empty() { search.scan(args, &f); }
            End::Scan
        }
    } else { end };
    let _ = sys::write_all(2, &diag);
    match end {
        End::Usage(msg) => usage(&msg),
        End::List => {
            cli::write(b"HUP INT QUIT ILL TRAP ABRT BUS FPE KILL USR1 SEGV USR2 PIPE ALRM TERM STKFLT\nCHLD CONT STOP TSTP TTIN TTOU URG XCPU XFSZ VTALRM PROF WINCH POLL PWR SYS\n");
            0
        }
        End::Version => version(b"fuser"),
        End::Scan => show::report(&search, &f),
    }
}
