use super::*;
use table::LOCKS;

const LONG: &[Long] = &[
    opt("bytes", b'b', 0), opt("json", b'J', 0), opt("pid", b'p', 1), opt("help", b'h', 0),
    opt("output", b'o', 1), opt("output-all", ALL, 0), opt("notruncate", b'u', 0), opt("version", b'V', 0),
    opt("noheadings", b'n', 0), opt("raw", b'r', 0), opt("noinaccessible", b'i', 0),
    opt("filter", b'Q', 1), opt("list-columns", b'H', 0),
];

pub(super) fn run(args: Args) -> i32 {
    let mut filter = Filter::default();
    let mut o = Options::new(args, b"poQ", b"", LONG, usage);
    let (mut out, mut target, mut accessible, mut seen) = (Output::default(), 0, false, [0]);
    while let Some((c, arg)) = o.next() {
        exclusive(c as u8, &[b"Jr"], &mut seen, LONG);
        match c as u8 {
            b'b' => out.bytes = true,
            b'J' => out.format = Json,
            b'i' => accessible = true,
            b'n' => out.nohead = true,
            b'o' => out.columns = arg,
            b'p' => target = number(arg.unwrap(), b"invalid PID argument", 1, i32::MAX as i128) as i32,
            b'r' => out.format = Raw,
            b'u' => out.notruncate = true,
            b'H' => out.list = true,
            ALL => out.all = true,
            b'V' => return version(),
            b'Q' => filter = Filter::parse(args, arg.unwrap(), LOCKS),
            b'h' => { write(HELP); return 0; }
            _ => o.invalid(c),
        }
    }
    if out.list { return out.catalog(LOCKS, b"lslocks-columns"); }
    if out.columns.is_none() { out.columns = rt::getenv(b"LSLOCKS_COLUMNS"); }
    let cols = out.select(LOCKS, &[Command, Pid, Type, Size, Mode, Mandatory, Start, End, Path]);
    filter.check();
    let need = |c| cols.contains(&c) || filter.wants(c);
    let data = match sys::read_file(b"/proc/locks") { Ok(v) => v, Err(_) => return 255 };
    let mut locks: Vec<_> = data.split(|&b| b == b'\n').rev().filter_map(Lock::parse).collect();
    if locks.is_empty() { return 0; }

    // Most locks already identify their owners. Only shared descriptions, stale
    // owners and an explicit HOLDERS column need the system-wide fdinfo scan.
    let mut procs = BTreeMap::new();
    let mut wanted = vec![];
    for (i, lock) in locks.iter().enumerate() {
        let known = lock.pid > 0 && procs.entry(lock.pid).or_insert_with(|| Process::new(lock.pid)).name.is_some();
        if (!known && !lock.blocked) || need(Holders) && (target == 0 || target == lock.pid) {
            wanted.push((lock.ino, lock.start, i));
        }
    }
    if !wanted.is_empty() {
        wanted.sort_unstable();
        holders(&wanted, &mut locks, &mut procs);
    }

    for lock in &mut locks {
        if !lock.blocked {
            if let Some(&(pid, _)) = lock.holders.first() {
                if procs.get(&lock.pid).is_none_or(|p| p.name.is_none()) { lock.pid = pid; }
            }
        }
        if accessible || (target == 0 || target == lock.pid) && (need(Path) || need(Size)) {
            if let Some(p) = procs.get_mut(&lock.pid) { p.files.entry(lock.ino).or_default(); }
        }
    }
    for (&pid, proc) in &mut procs { proc.resolve(pid); }
    if need(Blocker) {
        let mut holder = (0, 0);
        for l in locks.iter_mut().rev() {
            if !l.blocked {
                holder = if accessible && procs.get(&l.pid).and_then(|p| p.file(l.ino)).is_none() { (0, 0) } else { (l.id, l.pid) };
            } else if l.id != 0 && l.id == holder.0 { l.blocker = holder.1; }
        }
    }
    let mut mounts = None;
    let mut table = Table::new(out, cols);
    table.filter = filter;
    let mut any = false;
    for l in &locks {
        let proc = procs.get(&l.pid);
        let file = proc.and_then(|p| p.file(l.ino));
        if accessible && file.is_none() { continue; }
        any = true;
        if target != 0 && target != l.pid { continue; }
        table.add(0, |field, buf| match field {
            Command => buf.extend_from_slice(proc.and_then(|p| p.name.as_deref())
                .unwrap_or(if l.pid > 0 { b"(unknown)" } else { b"(undefined)" })),
            Pid => signed(buf, l.pid as i64),
            Type => buf.extend_from_slice(l.kind),
            Size | RawSize => if let Some((_, n)) = file { if *n != 0 { size(buf, *n, out.bytes || field == RawSize); } },
            Inode => num(buf, l.ino),
            MajMin => device(buf, l.dev, out.format == Text),
            Mode => { buf.extend_from_slice(l.mode); if l.blocked { buf.push(b'*'); } }
            Mandatory => buf.push(b'0' + l.mandatory as u8),
            Start => signed(buf, l.start as i64),
            End => signed(buf, l.end as i64),
            Path => if let Some((name, _)) = file {
                buf.extend_from_slice(name);
            } else {
                let points = mounts.get_or_insert_with(|| {
                    let data = sys::read_file(b"/proc/self/mountinfo").unwrap_or_default();
                    let mut points = BTreeMap::new();
                    for m in fs::mounts(&data) { points.insert(m.dev, m.point.into_owned()); }
                    points
                });
                if let Some(at) = points.get(&fs::device(l.dev)) { buf.extend(at); buf.extend(b"..."); }
            },
            Blocker if l.blocker != 0 => signed(buf, l.blocker as i64),
            Holders => for (i, &(pid, fd)) in l.holders.iter().enumerate() {
                if i != 0 { buf.push(b'\n'); }
                num(buf, pid as u64);
                buf.push(b',');
                buf.extend_from_slice(procs[&pid].name.as_deref().unwrap_or_default());
                buf.push(b',');
                num(buf, fd as u64);
            },
            _ => (),
        });
    }
    if any { table.print(b"locks"); }
    0
}

struct Lock<'a> {
    id: u32, kind: &'a [u8], mode: &'a [u8], blocked: bool, mandatory: bool,
    pid: i32, blocker: i32, dev: [u32; 2], ino: u64, start: u64, end: u64,
    holders: Vec<(i32, u32)>,
}

impl<'a> Lock<'a> {
    fn parse(line: &'a [u8]) -> Option<Self> {
        let mut w = line.split(|&b| b == b' ').filter(|s| !s.is_empty());
        let id = ascii(w.next()?.strip_suffix(b":")?)?;
        let mut kind = w.next()?;
        let blocked = kind == b"->";
        while kind == b"->" { kind = w.next()?; }
        let mandatory = w.next()?.starts_with(b"M");
        let mode = w.next()?;
        let pid = ascii(w.next()?)?;
        let mut node = w.next()?.split(|&b| b == b':');
        let mut hex = || u32::from_str_radix(core::str::from_utf8(node.next()?).ok()?, 16).ok();
        let dev = [hex()?, hex()?];
        let ino = ascii(node.next()?)?;
        let mut offset = || match w.next()? { b"EOF" => Some(0), s => ascii(s) };
        Some(Self { id, kind, mode, blocked, mandatory, pid, blocker: 0, dev, ino, start: offset()?, end: offset()?, holders: vec![] })
    }

    fn same(&self, other: &Lock) -> bool {
        self.ino == other.ino && self.dev == other.dev && self.start == other.start && self.end == other.end &&
        self.blocked == other.blocked && self.mandatory == other.mandatory && self.kind == other.kind && self.mode == other.mode
    }
}

struct Process {
    name: Option<Vec<u8>>,
    files: BTreeMap<u64, Option<(Vec<u8>, u64)>>,
}
impl Process {
    fn new(pid: i32) -> Self {
        let name = sys::read_file(format!("/proc/{pid}/comm").as_bytes()).ok().map(|mut s| { s.pop(); s });
        Self { name, files: BTreeMap::new() }
    }

    fn file(&self, ino: u64) -> Option<&(Vec<u8>, u64)> { self.files.get(&ino)?.as_ref() }

    fn resolve(&mut self, pid: i32) {
        let mut left = self.files.len();
        if left == 0 { return; }
        let _ = directory(format!("/proc/{pid}/fd").as_bytes(), |dir, name, fd| {
            if fd == 0 { return true; }
            if let Ok(st) = sys::stat_at(dir, name, true) {
                if let Some(slot @ None) = self.files.get_mut(&st.ino) {
                    let mut s = [0; 4096];
                    let n = unsafe { rt::call(267, dir as usize, name.as_ptr() as usize, s.as_mut_ptr() as usize, s.len()-1, 0, 0) };
                    if n > 0 {
                        *slot = Some((s[..n as usize].to_vec(), st.size as u64));
                        left -= 1;
                    }
                }
            }
            left != 0
        });
    }
}

fn directory(path: &[u8], mut visit: impl FnMut(i32, &[u8], u32) -> bool) -> Result<(), i32> {
    let dir = unsafe { sys::open(sys::cstr(path).as_ptr(), sys::O_CLOEXEC | 0o200000, 0) };
    if dir < 0 { return Err(sys::errno()); }
    if let Ok(entries) = sys::list(dir) {
        for (_, _, name) in sys::entries(&entries) {
            if let Some(id) = ascii(&name[..name.len()-1]) {
                if !visit(dir, name, id) { break; }
            }
        }
    }
    unsafe { sys::close(dir); }
    Ok(())
}

fn holders(wanted: &[(u64, u64, usize)], locks: &mut [Lock], procs: &mut BTreeMap<i32, Process>) {
    directory(b"/proc", |_, _, pid| {
        let pid = pid as i32;
        let _ = directory(format!("/proc/{pid}/fd").as_bytes(), |dir, name, fd| {
            if sys::stat_at(dir, name, true).is_ok_and(|st| wanted.binary_search_by_key(&st.ino, |t| t.0).is_err()) { return true; }
            let Ok(info) = sys::read_file(format!("/proc/{pid}/fdinfo/{fd}").as_bytes()) else { return true };
            for line in info.split(|&b| b == b'\n') {
                let Some(l) = line.strip_prefix(b"lock:\t").and_then(Lock::parse) else { continue };
                let first = wanted.partition_point(|t| (t.0, t.1) < (l.ino, l.start));
                for &(ino, start, idx) in &wanted[first..] {
                    if (ino, start) != (l.ino, l.start) { break; }
                    if l.same(&locks[idx]) && procs.entry(pid).or_insert_with(|| Process::new(pid)).name.is_some() {
                        locks[idx].holders.push((pid, fd));
                    }
                }
            }
            true
        });
        true
    }).unwrap_or_else(|e| die(1, &[b"failed to open /proc: ", &sys::strerr(e)]));
}

const HELP: Arg = b"
Usage:
 lslocks [options]

List local system locks.

Options:
 -b, --bytes            print SIZE in bytes rather than in human readable format
 -J, --json             use JSON output format
 -i, --noinaccessible   ignore locks without read permissions
 -n, --noheadings       don't print headings
 -o, --output <list>    output columns (see --list-columns)
     --output-all       output all columns
 -p, --pid <pid>        display only locks held by this process
 -Q, --filter <expr>    apply display filter
 -r, --raw              use the raw output format
 -u, --notruncate       don't truncate text in columns

 -H, --list-columns     list the available columns
 -h, --help             display this help
 -V, --version          display version

For more details see lslocks(8).
";
