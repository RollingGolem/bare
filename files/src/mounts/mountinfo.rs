use super::*;
use findmnt::{Flags, Input};
#[path = "listmount.rs"]
pub(super) mod listmount;

pub(super) const MOUNTINFO: Arg = b"/proc/self/mountinfo";

pub(super) struct File { pub path: Vec<u8>, pub text: Vec<u8> }

pub(super) fn read(input: Input, mut files: Vec<Vec<u8>>) -> Vec<File> {
    let default = files.is_empty();
    if default {
        let path = if input == Input::Fstab { rt::getenv(b"LIBMOUNT_FSTAB").unwrap_or(b"/etc/fstab") }
            else { MOUNTINFO };
        files.push(path.to_vec());
    }
    let mut result = vec![];
    for path in files {
        let mut error = |e| -> ! {
            parse(input, &mut result); // Report earlier tab-file diagnostics in order.
            die(1, &[b"can't read ", if default && input != Input::Kernel { b"(null)" } else { &path }, b": ", &sys::strerr(e)])
        };
        if input == Input::Fstab {
            let st = sys::do_stat(&path, true).unwrap_or_else(|| error(sys::errno()));
            match st.mode & sys::S_IFMT {
                sys::S_IFDIR => {
                    let fd = unsafe { sys::open(sys::cstr(&path).as_ptr(), sys::O_CLOEXEC | 0o200000, 0) };
                    if fd < 0 { error(sys::errno()); }
                    let entries = sys::list(fd).unwrap_or_default();
                    unsafe { sys::close(fd); }
                    let mut names: Vec<_> = sys::entries(&entries).map(|(_, _, n)| &n[..n.len()-1])
                        .filter(|n| !n.starts_with(b".") && n.ends_with(b".fstab")).collect();
                    names.sort_unstable_by(|a, b| version_cmp(a, b));
                    for name in names {
                        let p = [path.as_slice(), b"/", name].concat();
                        if sys::do_stat(&p, true).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFREG) {
                            if let Ok(text) = sys::read_file(&p) { result.push(File { path: name.to_vec(), text }); }
                        }
                    }
                    continue;
                }
                sys::S_IFREG => (),
                _ => error(0),
            }
        }
        let text = match sys::read_file(&path) {
            Ok(text) => text,
            Err(_) if default && path == MOUNTINFO => {
                let path = b"/proc/mounts".to_vec();
                let text = sys::read_file(&path).unwrap_or_else(|e| die(1, &[b"can't read ", &path, b": ", &sys::strerr(e)]));
                result.push(File { path, text });
                continue;
            }
            Err(e) => error(e),
        };
        result.push(File { path, text });
    }
    result
}

// fstab fragments use versionsort(3). A leading zero starts a fractional run.
fn version_cmp(a: &[u8], b: &[u8]) -> core::cmp::Ordering {
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let start = a[..i].iter().rposition(|c| !c.is_ascii_digit()).map_or(0, |p| p+1);
    let digits = |s: &[u8]| s[start..].iter().take_while(|c| c.is_ascii_digit()).count();
    let (x, y) = (digits(a), digits(b));
    if x != 0 && y != 0 && x != y {
        if a[start] != b'0' && b[start] != b'0' { return x.cmp(&y); }
        if start < i && a[start..i].iter().all(|&c| c == b'0') && i-start == x.min(y) { return y.cmp(&x); }
    }
    a[i..].cmp(&b[i..])
}

#[derive(Default)]
pub(super) struct Mount<'a> {
    pub id: i32, pub parent: i32, pub unique: u64, pub dev: [u32; 2],
    pub root: &'a [u8], pub point: &'a [u8], pub source: &'a [u8], pub kind: &'a [u8],
    pub kernel: bool, pub shadowed: bool,
    tid: i32, freq: i32, passno: i32, sb_flags: u32, propagation: u64,
    vfs: &'a [u8], fields: &'a [u8], options: &'a [u8],
    extra: Vec<u8>,
}

pub(super) fn parse(input: Input, data: &mut [File]) -> Vec<Mount<'_>> {
    let mut mounts = vec![];
    enum Layout { Table, Mountinfo, Swaps }
    let mut layout = (input == Input::Fstab).then_some(Layout::Table);
    for file in data {
        if input == Input::Mtab { layout = None; }
        let mut tid = None;
        for (idx, raw) in file.text.split_mut(|&b| b == b'\n').enumerate() {
            let raw = if raw.last() == Some(&b'\r') { let n = raw.len(); &mut raw[..n-1] } else { raw };
            let line = skip(raw);
            if line.is_empty() || line[0] == b'#' { continue; }
            let fmt = layout.get_or_insert_with(|| {
                if line.starts_with(b"Filename\t") { return Layout::Swaps; }
                let mut w = line.split(|b| b.is_ascii_whitespace()).filter(|s| !s.is_empty());
                let first = w.next().and_then(ascii::<i64>);
                let next = w.next().unwrap_or_default();
                let next = next.strip_prefix(b"-").or_else(|| next.strip_prefix(b"+")).unwrap_or(next);
                if first.is_some() && next.first().is_some_and(u8::is_ascii_digit) { Layout::Mountinfo }
                else { Layout::Table }
            });
            let result = match fmt {
                Layout::Mountinfo => {
                    let id = *tid.get_or_insert_with(|| match file.path.as_slice() {
                        MOUNTINFO => unsafe { sys::getpid() },
                        p => canonical(p).and_then(|s| ascii(path::base(path::dir(&s)))).unwrap_or(0),
                    });
                    Mount::kernel(line, id)
                }
                Layout::Swaps if line.starts_with(b"Filename\t") => continue,
                Layout::Swaps => Mount::swap(line),
                Layout::Table => Mount::fstab(line, file.path == b"/proc/mounts"),
            };
            if let Some(m) = result { mounts.push(m); }
            else { say(&[&file.path, b": parse error at line ", digits(idx as u64 + 1, &mut [0; 20]), b" -- ignored"]); }
        }
    }
    if input == Input::Mtab && mounts.iter().any(|m| !m.root.is_empty()) {
        merge_userspace(&mut mounts);
    }
    mounts
}

fn skip(s: &mut [u8]) -> &mut [u8] {
    let i = s.iter().position(|&b| !matches!(b, b' ' | b'\t')).unwrap_or(s.len());
    &mut s[i..]
}

// All fields borrow from one file buffer. Decode escaped octets in place only
// after finding the boundaries, since escaped spaces are part of the value.
fn word<'a>(rest: &mut &'a mut [u8]) -> Option<&'a [u8]> {
    let data = skip(core::mem::take(rest));
    if data.is_empty() { return None; }
    let end = data.iter().position(|&b| matches!(b, b' ' | b'\t')).unwrap_or(data.len());
    let (s, tail) = data.split_at_mut(end);
    *rest = tail;
    Some(unescape(s))
}

fn unescape(s: &mut [u8]) -> &[u8] {
    let Some(mut i) = rt::memchr(s, b'\\') else { return s };
    let mut n = i;
    while i < s.len() {
        let b = match &s[i..] {
            [b'\\', a @ b'0'..=b'7', b @ b'0'..=b'7', c @ b'0'..=b'7', ..] => {
                i += 4;
                ((a & 7) << 6) | ((b & 7) << 3) | (c & 7)
            }
            [x, ..] => { i += 1; *x }
            [] => break,
        };
        if b == 0 { break; }
        s[n] = b;
        n += 1;
    }
    &s[..n]
}

pub(super) fn devno(s: &[u8]) -> Option<[u32; 2]> {
    let i = rt::memchr(s, b':')?;
    let s2 = s[i+1..].trim_ascii_start();
    let offset = matches!(s2.first(), Some(b'+' | b'-')) as usize;
    let n = offset + s2[offset..].iter().take_while(|b| b.is_ascii_digit()).count();
    Some([ascii::<i64>(s[..i].trim_ascii_start())? as u32, ascii::<i64>(&s2[..n])? as u32])
}

impl<'a> Mount<'a> {
    fn kernel(mut s: &'a mut [u8], tid: i32) -> Option<Self> {
        let id = ascii::<i64>(word(&mut s)?)? as i32;
        let parent = ascii::<i64>(word(&mut s)?)? as i32;
        let dev = devno(word(&mut s)?)?;
        let root = word(&mut s)?;
        let point = word(&mut s)?;
        let vfs = word(&mut s)?;
        let sep = rt::memmem(s, b" - ")?;
        let (optional, mut tail) = s.split_at_mut(sep);
        let fields = optional.get(1..).unwrap_or_default();
        tail = &mut tail[3..];
        let kind = word(&mut tail)?;
        let source = if tail.starts_with(b"  ") { &b""[..] } else { word(&mut tail)? };
        let options = word(&mut tail)?;
        Some(Self { id, parent, dev, root, point, vfs, fields, kind, source, options, tid, kernel: true, ..Self::default() })
    }

    fn swap(mut s: &'a mut [u8]) -> Option<Self> {
        let source = word(&mut s)?;
        let source = source.strip_suffix(b" (deleted)").unwrap_or(source);
        word(&mut s)?;
        ascii::<u64>(word(&mut s)?)?;
        ascii::<u64>(word(&mut s)?)?;
        ascii::<i64>(word(&mut s)?)?;
        Some(Self { source, kind: b"swap", ..Self::default() })
    }

    fn fstab(mut s: &'a mut [u8], kernel: bool) -> Option<Self> {
        let source = word(&mut s)?;
        let point = word(&mut s)?;
        let kind = word(&mut s)?;
        let options = word(&mut s).unwrap_or_default();
        let mut int = || match word(&mut s) { Some(n) => ascii::<i64>(n).map(|v| v as i32), None => Some(0) };
        Some(Self { source, point, kind, options, freq: int()?, passno: int()?, kernel, ..Self::default() })
    }

    pub fn pseudo(&self) -> bool {
        const TYPES: &[Arg] = &[
            b"anon_inodefs", b"apparmorfs", b"autofs", b"bdev", b"binder", b"binfmt_misc", b"bpf", b"cgroup",
            b"cgroup2", b"configfs", b"cpuset", b"debugfs", b"devfs", b"devpts", b"devtmpfs", b"dlmfs",
            b"dmabuf", b"drm", b"efivarfs", b"fuse", b"fuse.archivemount", b"fuse.avfsd", b"fuse.dumpfs",
            b"fuse.encfs", b"fuse.gvfs-fuse-daemon", b"fuse.gvfsd-fuse", b"fuse.kio-fuse", b"fuse.lxcfs",
            b"fuse.portal", b"fuse.rofiles-fuse", b"fuse.vmware-vmblock", b"fuse.xwmfs", b"fusectl",
            b"hugetlbfs", b"ipathfs", b"mqueue", b"nfsd", b"none", b"nsfs", b"overlay", b"pidfs", b"pipefs",
            b"proc", b"pstore", b"ramfs", b"resctrl", b"rootfs", b"rpc_pipefs", b"securityfs", b"selinuxfs",
            b"smackfs", b"sockfs", b"spufs", b"sysfs", b"tmpfs", b"tracefs", b"vboxsf", b"virtiofs",
        ];
        TYPES.binary_search(&self.kind).is_ok()
    }

    pub fn network(&self) -> bool {
        self.kind.starts_with(b"nfs") || self.kind.starts_with(b"9p") ||
        matches!(self.kind, b"cifs" | b"smb3" | b"smbfs" | b"afs" | b"ncpfs" | b"glusterfs" | b"fuse.curlftpfs" | b"fuse.sshfs")
    }

    pub fn is_type(&self, pattern: &[u8]) -> bool {
        let exclude = pattern.starts_with(b"no");
        for kind in pattern.strip_prefix(b"no").unwrap_or(pattern).split(|&b| b == b',') {
            if kind.strip_prefix(b"no").is_some_and(|k| k.eq_ignore_ascii_case(self.kind)) { return false; }
            if kind.eq_ignore_ascii_case(self.kind) { return !exclude; }
        }
        exclude
    }

    fn merge(&self, fs: &[u8], buf: &mut Vec<u8>) {
        if self.vfs.is_empty() || self.vfs == fs { buf.extend_from_slice(fs); }
        else {
            let start = buf.len();
            buf.extend(b"rw");
            let items = || options(self.vfs).chain(options(fs));
            let mut rw = items().filter(|&v| v == b"rw").take(2).count();
            let mut ro = 2 - rw;
            for item in items() {
                match item {
                    b"rw" if rw != 0 => rw -= 1,
                    b"ro" if ro != 0 => { ro -= 1; buf[start+1] = b'o'; }
                    _ => { buf.push(b','); buf.extend_from_slice(item); }
                }
            }
        }
        if !self.extra.is_empty() { buf.push(b','); buf.extend_from_slice(&self.extra); }
    }

    pub fn has_options(&self, pattern: &[u8]) -> bool {
        let mut buf = vec![];
        self.merge(self.options, &mut buf);
        options(pattern).all(|p| {
            let (key, value) = split_value(p);
            let (key, no) = match key {
                [b'+', rem @ ..] => (rem, false),
                [b'n', b'o', rem @ ..] => (rem, true),
                _ => (key, false),
            };
            if key.is_empty() { return !no; }
            let found = options(&buf).map(split_value).find(|(k, _)| *k == key)
                .is_some_and(|(_, v)| value.is_empty() || value == v);
            found != no
        })
    }

    pub fn changed(&self, other: &Mount) -> bool {
        self.vfs != other.vfs || self.options != other.options
    }

    pub fn add(&self, table: &mut Table, level: usize, f: &Flags) -> bool {
        self.emit(table, level, f, b"", None)
    }

    pub fn emit(&self, table: &mut Table, level: usize, f: &Flags, action: Arg, old: Option<&Mount>) -> bool {
        let mut usage = None;
        let mut tags = None;
        // For listmount, libmount caches the superblock flags if MAJ:MIN
        // is evaluated before the first options field (including in -Q).
        let mut pending = self.unique != 0 && !f.has_option_filter();
        let mut basic = None;
        table.add(level, |c, buf| match c {
            Target => buf.extend_from_slice(self.point),
            Action => buf.extend_from_slice(action),
            OldTarget if matches!(action, b"umount" | b"move") => buf.extend_from_slice(old.unwrap().point),
            OldOptions if matches!(action, b"umount" | b"remount") => if let Some(o) = old { o.merge(o.options, buf); },
            Source | Sources => {
                let resolved = if tag(self.source).is_some() && f.evaluate {
                    Some(resolve(self.source).unwrap_or_default())
                } else if f.canonicalize && tag(self.source).is_none() { canonical(self.source) } else { None };
                buf.extend_from_slice(resolved.as_deref().unwrap_or(self.source));
                if !f.nofsroot && !self.root.is_empty() && self.root != b"/" && !resolved.is_some_and(|s| s.is_empty()) {
                    buf.push(b'['); buf.extend_from_slice(self.root); buf.push(b']');
                }
            }
            FsType => buf.extend_from_slice(self.kind),
            FsRoot => buf.extend_from_slice(self.root),
            OptFields => buf.extend_from_slice(self.fields),
            Opts | FsOptions | VfsOptions => {
                if c != VfsOptions || f.vfs_all { pending = false; }
                let fs = basic.as_deref().unwrap_or(self.options);
                if c == Opts { self.merge(fs, buf); }
                else if c == VfsOptions && f.vfs_all {
                    let mut opts = vec![];
                    self.merge(fs, &mut opts);
                    if !opts.is_empty() { all_flags(&opts, buf); }
                } else if !self.root.is_empty() {
                    buf.extend_from_slice(if c == VfsOptions { self.vfs } else { fs });
                } else {
                    let start = buf.len();
                    for opt in options(self.options) {
                        if opt_type(opt) == Some(c) { comma(buf, start, opt); }
                    }
                }
            }
            Id | Parent | Tid => {
                let n = if c == Id { self.id } else if c == Parent { self.parent } else { self.tid };
                if n != 0 { signed(buf, n as i64); }
            }
            UniqId if self.unique != 0 => num(buf, self.unique),
            Freq | PassNo if !self.kernel => signed(buf, if c == Freq { self.freq } else { self.passno } as i64),
            MajMin => {
                if pending { basic = Some(listmount::basic(self.sb_flags)); pending = false; }
                if self.dev != [0, 0] { device(buf, self.dev, f.out.format == Text); }
            }
            Propagation if self.kernel => {
                buf.extend_from_slice(if self.propagation & (1 << 20) != 0 || rt::memmem(self.fields, b"shared:").is_some() { b"shared" } else { b"private" });
                if self.propagation & (1 << 19) != 0 || rt::memmem(self.fields, b"master:").is_some() { buf.extend(b",slave"); }
                if self.propagation & (1 << 17) != 0 || rt::memmem(self.fields, b"unbindable").is_some() { buf.extend(b",unbindable"); }
            }
            Space | Used | Avail | Use | InoTotal | InoUsed | InoAvail | InoUse => {
                if let Some(s) = usage.get_or_insert_with(|| fs::statfs(self.point).ok()) {
                    let unit = if s.unit != 0 { s.unit } else { s.size };
                    let used = s.blocks.wrapping_sub(s.free);
                    let iused = s.files.wrapping_sub(s.ffree);
                    match c {
                        InoTotal => num(buf, s.files),
                        InoUsed => num(buf, iused),
                        InoAvail => num(buf, s.ffree),
                        InoUse => percent(buf, iused, s.files),
                        Use => percent(buf, used, s.blocks),
                        _ => {
                            let n = match c { Space => s.blocks, Used => used, _ => s.avail };
                            size(buf, unit.wrapping_mul(n), f.out.bytes);
                        }
                    }
                }
            }
            Uuid | PartUuid | Label | PartLabel => {
                if let Some((_, value)) = tag(self.source).filter(|(k, _)| *k == c) {
                    buf.extend_from_slice(value);
                } else {
                    let data = tags.get_or_insert_with(|| udev(self.source));
                    put_tag(data, c, buf);
                }
            }
            _ => (),
        })
    }
}

fn percent(buf: &mut Vec<u8>, used: u64, total: u64) {
    if total == 0 { buf.push(b'-'); }
    else {
        let percent = used as f64 / total as f64 * 100.0;
        let n = percent as u64;
        let rem = percent - n as f64;
        num(buf, n.saturating_add((rem > 0.5 || rem == 0.5 && n % 2 == 1) as u64));
        buf.push(b'%');
    }
}

fn split_value(s: &[u8]) -> (&[u8], &[u8]) {
    rt::memchr(s, b'=').map_or((s, &[][..]), |n| (&s[..n], &s[n+1..]))
}

fn options(mut s: &[u8]) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || loop {
        if s.is_empty() { return None; }
        let mut quoted = false;
        let n = s.iter().position(|&b| {
            if b == b'"' { quoted = !quoted; }
            !quoted && b == b','
        }).unwrap_or(s.len());
        let value = &s[..n];
        s = s.get(n+1..).unwrap_or_default();
        if !value.is_empty() { return Some(value); }
    })
}

fn comma(buf: &mut Vec<u8>, start: usize, value: &[u8]) {
    if buf.len() > start { buf.push(b','); }
    buf.extend_from_slice(value);
}

const FLAGS: &[(Arg, Arg)] = &[
    (b"rw", b"ro"), (b"exec", b"noexec"), (b"suid", b"nosuid"), (b"dev", b"nodev"), (b"async", b"sync"),
    (b"", b"dirsync"), (b"", b"remount"), (b"", b"bind"), (b"loud", b"silent"), (b"nomand", b"mand"),
    (b"atime", b"noatime"), (b"noiversion", b"iversion"), (b"diratime", b"nodiratime"),
    (b"norelatime", b"relatime"), (b"nostrictatime", b"strictatime"), (b"nolazytime", b"lazytime"),
    (b"", b"unbindable"), (b"", b"private"), (b"", b"slave"), (b"", b"shared"),
    (b"symfollow", b"nosymfollow"), (b"", b"move"),
];

fn recursive(opt: &[u8]) -> bool { matches!(opt, b"bind" | b"unbindable" | b"private" | b"slave" | b"shared") }
fn flag(opt: &[u8]) -> Option<(usize, bool)> {
    let name = opt.strip_prefix(b"r").filter(|s| recursive(s)).unwrap_or(opt);
    FLAGS.iter().enumerate().find_map(|(i, &(off, on))| (name == on || name == off).then_some((i, name == on)))
}

fn opt_type(opt: &[u8]) -> Option<Col> {
    if flag(opt).is_some() { return Some(VfsOptions); }
    let (k, _) = split_value(opt);
    if matches!(k, b"defaults" | b"auto" | b"noauto" | b"user" | b"nouser" | b"users" | b"nousers" |
        b"owner" | b"noowner" | b"group" | b"nogroup" | b"_netdev" | b"comment" | b"loop" | b"offset" |
        b"sizelimit" | b"encryption" | b"nofail" | b"uhelper" | b"helper") ||
        k.starts_with(b"x-") || k.starts_with(b"X-") || k.starts_with(b"verity.") { None }
    else { Some(FsOptions) }
}

fn all_flags(opts: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    let mut set = [false; FLAGS.len()];
    let mut rec = false;
    for o in options(opts) {
        if let Some((i, on)) = flag(o) {
            set[i] = on;
            rec |= o.starts_with(b"r") && recursive(&o[1..]);
        }
        match split_value(o).0 {
            b"user" | b"users" => set[1..4].fill(true),
            b"group" | b"owner" => set[2..4].fill(true),
            _ => (),
        }
    }
    for (&(off, on), enabled) in FLAGS.iter().zip(set) {
        let val = if enabled { on } else { off };
        if !val.is_empty() { comma(out, start, val); }
        if recursive(on) && (enabled || rec) { out.extend(b",r"); out.extend(on); }
    }
}

pub(super) fn canonical(s: &[u8]) -> Option<Vec<u8>> {
    let mut buf = [0; 4097];
    if unsafe { sys::realpath(sys::cstr(s).as_ptr(), buf.as_mut_ptr()) }.is_null() { return None; }
    Some(buf[..rt::memchr(&buf, 0)?].to_vec())
}

pub(super) fn same_path(a: &[u8], b: &[u8]) -> bool {
    a == b || a.starts_with(b"/") == b.starts_with(b"/") &&
        a.split(|&c| c == b'/').filter(|s| !s.is_empty()).eq(b.split(|&c| c == b'/').filter(|s| !s.is_empty()))
}

pub(super) fn tag(spec: &[u8]) -> Option<(Col, &[u8])> {
    let (key, value) = split_value(spec);
    let key = match key { b"LABEL" => Label, b"UUID" => Uuid, b"PARTLABEL" => PartLabel, b"PARTUUID" => PartUuid, b"ID" => Id, _ => return None };
    let v = match value {
        [q @ (b'"' | b'\''), rest @ ..] => &rest[..rt::memrchr(rest, *q)?],
        _ => value,
    };
    (!v.is_empty()).then_some((key, v))
}

pub(super) fn resolve(spec: &[u8]) -> Option<Vec<u8>> {
    let Some((key, value)) = tag(spec) else { return canonical(spec) };
    let mut p = b"/dev/disk/by-".to_vec();
    p.extend(key.name().iter().map(u8::to_ascii_lowercase));
    p.push(b'/');
    for &b in value {
        if b.is_ascii_alphanumeric() || b"#+-.:=@_".contains(&b) || b >= 128 { p.push(b); }
        else { p.extend(format!("\\x{b:02x}").bytes()); }
    }
    canonical(&p)
}

fn udev(source: &[u8]) -> Vec<u8> {
    let path = if tag(source).is_some() { resolve(source) } else { None };
    let dev = path.as_deref().unwrap_or(source);
    if !dev.starts_with(b"/dev/") { return vec![]; }
    let Some(s) = sys::do_stat(dev, true).filter(|s| s.mode & sys::S_IFMT == 0o060000) else { return vec![] };
    let major = (s.rdev >> 8 & 4095) | (s.rdev >> 32 & !4095);
    let minor = (s.rdev & 255) | (s.rdev >> 12 & 0xfffff00);
    sys::read_file(format!("/run/udev/data/b{major}:{minor}").as_bytes()).unwrap_or_default()
}

fn put_tag(data: &[u8], col: Col, out: &mut Vec<u8>) {
    let key: Arg = match col {
        Label => b"E:ID_FS_LABEL_ENC=", Uuid => b"E:ID_FS_UUID_ENC=",
        PartLabel => b"E:ID_PART_ENTRY_NAME=", _ => b"E:ID_PART_ENTRY_UUID=",
    };
    if let Some(mut value) = data.split(|&b| b == b'\n').find_map(|s| s.strip_prefix(key)) {
        while let Some((&b, rest)) = value.split_first() {
            if b == b'\\' && rest.starts_with(b"x") && rest.len() >= 3 {
                if let Some(n) = core::str::from_utf8(&rest[1..3]).ok().and_then(|s| u8::from_str_radix(s, 16).ok()) {
                    out.push(n);
                    value = &rest[3..];
                    continue;
                }
            }
            out.push(b);
            value = rest;
        }
    }
}

pub(super) fn index(mounts: &[Mount]) -> BTreeMap<u64, usize> {
    let mut ids = BTreeMap::new();
    for (i, m) in mounts.iter().enumerate() { ids.insert(m.id as u64, i); }
    ids
}

pub(super) fn mark_shadowed(mounts: &mut [Mount]) {
    let ids = index(mounts);
    for i in 0..mounts.len() {
        let m = &mounts[i];
        if let Some(&j) = ids.get(&(m.parent as u64)) {
            if !m.root.is_empty() && same_path(m.point, mounts[j].point) { mounts[j].shadowed = true; }
        }
    }
}

pub(super) fn dedup(mounts: &mut Vec<Mount>, nocache: bool) {
    let mut points = alloc::collections::BTreeSet::new();
    let mut dropped = BTreeMap::new();
    mounts.reverse();
    mounts.retain(|m| {
        let point = if m.kernel || nocache { None } else { canonical(m.point) };
        let mut key = point.unwrap_or_else(|| m.point.to_vec());
        key.dedup_by(|a, b| *a == b'/' && *b == b'/');
        if key.len() > 1 && key.ends_with(b"/") { key.pop(); }
        if points.insert(key) { return true; }
        if !m.root.is_empty() { dropped.insert(m.id as u64, m.parent as usize); }
        false
    });
    mounts.reverse();
    for m in mounts {
        for _ in 0..dropped.len() {
            let Some(&next) = dropped.get(&(m.parent as u64)) else { break };
            if next as i32 == m.parent { break; }
            m.parent = next as i32;
        }
    }
}

fn merge_userspace(mounts: &mut [Mount]) {
    let Ok(mut data) = sys::read_file(rt::getenv(b"LIBMOUNT_UTAB").unwrap_or(b"/run/mount/utab")) else { return };
    for mut line in data.split_mut(|&b| b == b'\n').rev() {
        let (mut src, mut root, mut target, mut opts, mut id) = (None, None, None, None, None);
        while let Some(kv) = word(&mut line) {
            let (k, v) = split_value(kv);
            match k {
                b"SRC" => src = Some(v), b"ROOT" => root = Some(v), b"TARGET" => target = Some(v),
                b"ID" => id = ascii(v), b"OPTS" => opts = Some(v), _ => (),
            }
        }
        let (Some(src), Some(root), Some(target), Some(opts)) = (src, root, target, opts) else { continue };
        if let Some(m) = mounts.iter_mut().rfind(|m| m.extra.is_empty() && match id {
            Some(n) if n > 0 && m.id > 0 => m.id == n,
            _ => m.root == root && same_path(m.point, target) && same_path(m.source, src),
        }) { m.extra.extend_from_slice(opts); }
    }
}
