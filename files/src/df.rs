use crate::*;
use alloc::collections::BTreeMap;
use bare::cli::{Long, Options};
use ls::Unit::{Block, Human};
use stat::fs::{self, Mount};
mod size;
mod table;
use size::{Invalid, Size};
use table::{Table, Usage, NAMES};

const HELP: &[u8] = b"Usage: df [OPTION]... [FILE]...
Show space on the file systems containing FILEs, or on all mounted file systems.

  -a, --all               include dummy, duplicate and inaccessible file systems
  -B, --block-size=SIZE   scale by SIZE (e.g. 1K, 1M, MB, 1GiB)
      --direct            show statistics for the file itself
  -h, --human-readable    scale by powers of 1024
  -H, --si                scale by powers of 1000
  -i, --inodes            show inode counts
  -k                      use 1024-byte blocks
  -l, --local             only local file systems
      --output[=FIELDS]   select fields, default all
  -P, --portability       use POSIX output format
      --sync, --no-sync   flush writes first, or skip this (default)
      --total             print a grand total
  -t, --type=TYPE         include only TYPE
  -T, --print-type        show file system type
  -x, --exclude-type=TYPE exclude TYPE

FIELDS is a comma-separated selection of source,fstype,itotal,iused,iavail,
ipcent,size,used,avail,pcent,file,target.
";
const LONG: &[Long] = &[
    Long("all", b'a' as u32, 0), Long("block-size", 258, 1), Long("direct", 259, 0),
    Long("inodes", b'i' as u32, 0), Long("human-readable", b'h' as u32, 0), Long("si", b'H' as u32, 0),
    Long("local", b'l' as u32, 0), Long("output", 260, 2), Long("portability", b'P' as u32, 0),
    Long("print-type", b'T' as u32, 0), Long("sync", 261, 0), Long("no-sync", 262, 0),
    Long("total", 263, 0), Long("type", b't' as u32, 1), Long("exclude-type", b'x' as u32, 1),
    Long("help", 256, 0), Long("version", 257, 0),
];

#[derive(Default)]
struct Filter {
    all: bool, local: bool, direct: bool,
    types: Vec<&'static [u8]>, skip: Vec<&'static [u8]>,
}

fn block(s: &[u8], long: bool) -> Size {
    Size::parse(s).unwrap_or_else(|e| {
        let key = if long { b"--block-size".as_slice() } else { b"-B" };
        let (what, why): (&[u8], &[u8]) = match e {
            Invalid::Size => (b"invalid ", b""), Invalid::Suffix(_) => (b"invalid suffix in ", b""), Invalid::Overflow => (b"", b" too large"),
        };
        die(1, &[what, key, b" argument '", s, b"'", why]);
    })
}
fn fields(out: &mut Vec<usize>, list: &'static [u8]) {
    for word in list.split(|&c| c == b',') {
        let f = NAMES.iter().position(|&name| name == word);
        if let Some(i) = f {
            if !out.contains(&i) { out.push(i); continue; }
        }
        say(&[b"option --output: field ", &date::quoted(word), if f.is_some() { b" used more than once" } else { b" unknown" }]);
        usage1();
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    if !date::english(b"LC_MESSAGES") || !date::english(b"LC_NUMERIC") { cli::original(args); }
    let mut select = Filter::default();
    let (mut inode, mut posix, mut types, mut output, mut sync, mut total) = (false, false, false, false, false, false);
    let (mut columns, mut size) = (vec![], None);
    let mut o = Options::new(args, b"Btx", b"", LONG, usage1);
    while let Some((c, a)) = o.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => size = Some(block(a.unwrap(), true)),
            259 => select.direct = true,
            260 => output = true,
            261 => sync = true,
            262 => sync = false,
            263 => total = true,
            _ => match c as u8 {
                b'a' => select.all = true, b'i' => inode = true, b'l' => select.local = true, b'v' => (),
                b'P' => posix = true, b'T' => types = true,
                b'B' => size = Some(block(a.unwrap(), false)),
                b'h' | b'H' => size = Some(Size::new(Human(if c as u8 == b'h' { 1024 } else { 1000 }))),
                b'k' | b'm' => size = Some(Size::new(Block(if c as u8 == b'k' { 1024 } else { 1 << 20 }, ""))),
                b't' => select.types.push(a.unwrap()), b'x' => select.skip.push(a.unwrap()),
                _ => o.invalid(c),
            },
        }
        if output && (inode || posix || types) {
            say(&[b"options -", if inode { b"i" } else if posix { b"P" } else { b"T" }, b" and --output are mutually exclusive"]);
            usage1();
        }
        if let (260, Some(s)) = (c, a) { fields(&mut columns, s); }
    }
    if select.direct && select.local { say(&[b"options --direct and --local (-l) are mutually exclusive"]); usage1(); }
    let mut status = 0;
    for t in select.types.iter().rev() {
        if select.skip.contains(t) { say(&[b"file system type ", &date::quoted(t), b" both selected and excluded"]); status = 1; }
    }
    if status != 0 { return status; }
    if !output {
        columns.push(0);
        if types { columns.push(1); }
        columns.extend(if inode { 2..6 } else { 6..10 });
        columns.push(11);
    } else if columns.is_empty() { columns.extend(0..NAMES.len()); }
    if !posix && size.is_none() {
        size = [b"DF_BLOCK_SIZE".as_slice(), b"BLOCK_SIZE", b"BLOCKSIZE"].iter().find_map(|k| rt::getenv(k)).and_then(Size::env);
    }
    let size = size.unwrap_or_else(|| Size::new(Block(if o.strict { 512 } else { 1024 }, "")));
    let data = if select.direct && !o.free.is_empty() { vec![] } else { sys::read_file(b"/proc/self/mountinfo").unwrap_or_else(|_| cli::original(args)) };
    let mounts: Vec<_> = fs::mounts(&data).collect();
    if sync { unsafe { rt::call(162, 0, 0, 0, 0, 0, 0); } }
    let mut table = Table::new(columns, size, posix, output, select.direct);
    status = if o.free.is_empty() { select.list(&mounts, &mut table, total) } else { select.files(&o.free, &mounts, &mut table) };
    if table.empty() {
        if status == 0 { say(&[b"no file systems processed"]); }
        return 1;
    }
    table.print(total);
    status
}

fn remote(m: &Mount) -> bool {
    m.source.contains(&b':') || m.source.starts_with(b"//") && matches!(m.kind, b"cifs" | b"smbfs" | b"smb3") ||
        matches!(m.kind, b"afs" | b"coda" | b"auristorfs" | b"gpfs" | b"ibrix" | b"ocfs2" | b"vxfs")
}
fn error(path: &[u8], e: i32) -> i32 { say(&[&prefix(path), b": ", &sys::strerr(e)]); 1 }

impl Filter {
    fn accepts(&self, m: &Mount) -> bool {
        (!self.local || m.kind != b"autofs" && !remote(m)) && (self.types.is_empty() || self.types.contains(&m.kind)) && !self.skip.contains(&m.kind)
    }

    fn list(&self, mounts: &[Mount], table: &mut Table, total: bool) -> i32 {
        let mut status = 0;
        let mut selected = vec![false; mounts.len()];
        let mut devs: BTreeMap<u64, usize> = BTreeMap::new();
        for (i, m) in mounts.iter().enumerate() {
            if !self.accepts(m) { continue; }
            if !self.all {
                if matches!(m.kind, b"autofs" | b"proc" | b"sysfs" | b"devpts" | b"cgroup" | b"cgroup2" | b"debugfs" | b"securityfs" | b"tracefs" | b"pstore" | b"configfs" | b"fusectl" | b"mqueue") { continue; }
                let dev = m.mounted_dev();
                if let Some(&j) = devs.get(&dev) {
                    let prev = &mounts[j];
                    if total || !remote(m) || m.source == prev.source {
                        if (m.root.len(), m.point.len()) >= (prev.root.len(), prev.point.len()) && (!m.source.contains(&b'/') || prev.source.contains(&b'/')) { continue; }
                        selected[j] = false;
                    }
                }
                devs.insert(dev, i);
            }
            selected[i] = true;
        }
        for (m, _) in mounts.iter().zip(selected).filter(|x| x.1) {
            if self.all && fs::statx(&sys::cstr(&m.point), false, 0x800, 0x1001).is_ok_and(|s| s.mount != 0 && s.mount != m.id) {
                table.inaccessible(m); continue;
            }
            match fs::statfs(&m.point) {
                Ok(s) if self.all || s.blocks > 0 => table.add(b"-", &m.source, m.kind, &m.point, Usage::of(&s)),
                Ok(_) => (),
                Err(1 | 2 | 13) => if self.all { table.inaccessible(m); },
                Err(e) => status = error(&m.point, e),
            }
        }
        status
    }

    fn files(&self, files: &[&[u8]], mounts: &[Mount], table: &mut Table) -> i32 {
        let mut status = 0;
        let mut known = BTreeMap::new();
        for &path in files {
            let p = sys::cstr(path);
            if self.direct {
                let s = match fs::statfs(path) { Ok(s) => s, Err(e) => { status = error(path, e); continue; } };
                let mut buf = [0; 4097];
                let target = if table.wants_target() && !unsafe { sys::realpath(p.as_ptr(), buf.as_mut_ptr()) }.is_null() {
                    &buf[..sys::find_byte(&buf, 0).unwrap()]
                } else { path };
                table.add(path, b"-", b"-", target, Usage::of(&s));
                continue;
            }
            let file = match fs::statx(&p, false, 0, 0x1001) { Ok(s) => s, Err(e) => { status = error(path, e); continue; } };
            let dev = fs::device(file.dev);
            let special = matches!(file.mode & 0o170000, 0o020000 | 0o060000);
            let key = (file.mount, dev, fs::device(file.rdev));
            let (source, kind, target, usage) = match known.entry(key) {
                alloc::collections::btree_map::Entry::Occupied(row) => row.into_mut(),
                alloc::collections::btree_map::Entry::Vacant(row) => {
                    let device = if special {
                        mounts.iter().find(|m| m.source.starts_with(b"/") && sys::do_stat(&m.source, true).is_some_and(|s| s.rdev == key.2 && s.mode as u16 & 0o170000 == file.mode & 0o170000))
                    } else { None };
                    let m = device.or_else(|| mounts.iter().find(|m| (file.mount == 0 || m.id == file.mount) && m.mounted_dev() == dev));
                    let (source, kind, target) = if let Some(m) = m {
                        if !self.accepts(m) { continue; }
                        (m.source.as_ref(), m.kind, m.point.to_vec())
                    } else {
                        let t = if table.wants_target() { fs::boundary(path, true, dev).unwrap_or_else(|| b"-".to_vec()) } else { vec![] };
                        (b"-".as_slice(), b"-".as_slice(), t)
                    };
                    let at = device.map_or(path, |m| m.point.as_ref());
                    let s = match fs::statfs(at) { Ok(s) => s, Err(e) => { status = error(at, e); continue; } };
                    row.insert((source, kind, target, Usage::of(&s)))
                }
            };
            table.add(path, source, kind, target, *usage);
        }
        status
    }
}
