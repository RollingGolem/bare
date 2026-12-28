use super::*;
use alloc::collections::BTreeSet;
use bare::{fs::{id, kind, Io, CWD}, locale, path, pattern::{Pat, PO}};
use crate::output::{directory, publish, temporary};

mod write;

#[derive(Default)]
struct Options {
    quiet: bool, verbose: bool, recurse: bool, junk: bool, no_dirs: bool, strip: bool,
    latest: bool, descriptor: bool, level: u8, suffixes: Arg, include: Vec<Pat>, exclude: Vec<Pat>,
}
impl Options {
    fn parse(args: Args) -> Option<(Self, Arg, Vec<Arg>)> {
        if rt::getenv(b"ZIP").is_some() || rt::getenv(b"ZIPOPT").is_some() { return None; }
        let mut o = Self { level: 6, suffixes: b".Z:.zip:.zoo:.arc:.lzh:.arj", ..Self::default() };
        let (mut dest, mut files, mut literal, mut no_wild) = (None, Vec::new(), false, false);
        let mut verbose = 0usize;
        let mut args = args[1..].iter().copied().peekable();
        while let Some(arg) = args.next() {
            if literal || arg.len() < 2 || arg[0] != b'-' {
                if arg.is_empty() { return None; }
                if dest.is_none() { dest = Some(arg); } else { files.push(arg); }
                continue;
            }
            let flags: Arg = match arg {
                b"--" if dest.is_some() => { literal = true; continue; }
                b"-i" | b"--include" | b"-x" | b"--exclude" => {
                    let list = if matches!(arg, b"-i" | b"--include") { &mut o.include } else { &mut o.exclude };
                    let start = list.len();
                    while let Some(mut p) = args.next_if(|p| !p.starts_with(b"-")) {
                        if p == b"@" { break; }
                        if p.starts_with(b"@") || p.starts_with(b"=") || p.len() > 1023 || !p.is_ascii()
                            || p.iter().any(|&b| matches!(b, b'[' | b'\\') || b.is_ascii_control()) { return None; }
                        while let Some(rest) = p.strip_prefix(b"./") { p = rest; }
                        if p.is_empty() || p.starts_with(b"/") || list.len() >= 64 { return None; }
                        list.push(Pat::new(p, PO::default()));
                    }
                    if list.len() == start { return None; }
                    continue;
                }
                b"--quiet" => b"q", b"--verbose" => b"v", b"--recurse-paths" => b"r",
                b"--junk-paths" => b"j", b"--no-dir-entries" => b"D", b"--strip-extra" => b"X",
                b"--latest-time" => b"o",
                b"--force-descriptors" | b"-fd" => { o.descriptor = true; continue; }
                b"--store" => b"0", b"--compression-method" => b"Z", b"--suffixes" => b"n",
                b"--compression-method=store" => b"0",
                b"--compression-method=deflate" if o.level != 0 => continue,
                b"--no-wild" | b"-nw" => { no_wild = true; continue; }
                b"--must-match" | b"-MM" | b"--paths" | b"--symlinks" => continue,
                _ if matches!(arg.strip_prefix(b"--compress-"), Some([b'1'..=b'9'])) => &arg[11..],
                _ if arg.starts_with(b"--suffixes=") => { o.suffixes = &arg[11..]; continue; }
                _ => &arg[1..],
            };
            for (i, &c) in flags.iter().enumerate() {
                match c {
                    b'q' => { o.quiet = true; verbose = verbose.saturating_sub(1); }
                    b'v' => { o.quiet = false; verbose += 1; }
                    b'r' => o.recurse = true, b'j' => o.junk = true, b'D' => o.no_dirs = true,
                    b'X' => o.strip = true, b'o' => o.latest = true, b'p' | b'y' => {}
                    b'0' => o.level = 0,
                    b'1'..=b'9' if o.level != 0 => o.level = c - b'0',
                    b'n' | b'Z' => {
                        let rest = &flags[i + 1..];
                        if c == b'n' && rest.starts_with(b"w") { return None; }
                        let value = if rest.is_empty() { args.next()? } else { rest.strip_prefix(b"=").unwrap_or(rest) };
                        if value.is_empty() || value.starts_with(b"-") { return None; }
                        if c == b'n' { o.suffixes = value; }
                        else if value == b"store" { o.level = 0; }
                        else if value != b"deflate" || o.level == 0 { return None; }
                        break;
                    }
                    _ => return None,
                }
            }
        }
        o.verbose = verbose != 0;
        if files.is_empty() || files.contains(&b"-".as_slice()) || o.quiet && o.verbose
            || (o.junk || no_wild) && !(o.include.is_empty() && o.exclude.is_empty())
            || o.suffixes.len() > 1024 || o.suffixes != b":" && o.suffixes.split(|&c| c == b':' || c == b';')
                .any(|s| s.is_empty() || s.starts_with(b"./") || s.starts_with(b"/")) { return None; }
        Some((o, dest?, files))
    }
    fn compress(&self, name: &[u8]) -> bool {
        self.level == 9 || self.level != 0 && !self.suffixes.split(|&c| c == b':' || c == b';')
            .any(|s| !s.is_empty() && name.ends_with(s))
    }
    fn selected(&self, name: &[u8]) -> bool {
        let any = |list: &[Pat]| list.iter().any(|p| p.matches(name));
        (self.include.is_empty() || any(&self.include)) && !any(&self.exclude)
    }
}

fn safe(s: &[u8]) -> bool {
    s.len() <= 1023 && !s.iter().any(|&c| c.is_ascii_control() || b"*?[\\:;".contains(&c)) &&
        (s.is_ascii() || locale::cur(0).utf8 && core::str::from_utf8(s).is_ok_and(|s| !s.chars().any(char::is_control)))
}

struct Destination { parent: Fd, path: Arg, name: Vec<u8>, id: fs::Id }
impl Destination {
    fn new(arg: Arg) -> Option<Self> {
        let mut name = cli::base(arg).to_vec();
        if !safe(arg) || matches!(name.as_slice(), b"" | b"." | b"..") { return None; }
        if !name.contains(&b'.') { name.extend(b".zip"); }
        let path = path::dir(arg);
        let parent = directory(CWD, path).ok()?;
        if !matches!(sys::stat_at(parent.0, &sys::cstr(&name), false), Err(sys::ENOENT)) { return None; }
        Some(Self { id: id(&parent.stat().ok()?), parent, path, name })
    }
    fn finish(self, file: Fd) -> Io<()> {
        if id(&directory(CWD, self.path)?.stat()?) != self.id { return Err(116); }
        publish(file, self.parent.0, &self.name)
    }
}

struct Member { fd: Fd, stat: sys::Stat, name: Vec<u8> }
impl Member {
    fn open(o: &Options, parent: &Fd, leaf: &[u8], mut name: Vec<u8>) -> Option<Self> {
        // Neither open accepts symlinks, pipes or devices, even during a rename.
        let fd = match fs::regular(parent.0, leaf, true) {
            Ok(file) => file,
            Err(_) => parent.source_dir(leaf, if o.recurse { 0o1000000 } else { fs::PATH }).ok()?, // O_NOATIME
        };
        let stat = fd.stat().ok()?;
        if kind(&stat) == sys::S_IFDIR {
            if !name.is_empty() && !name.ends_with(b"/") { name.push(b'/'); }
        } else if kind(&stat) != sys::S_IFREG || !(0..u32::MAX as i64).contains(&stat.size) { return None; }
        (name.len() <= 1023).then_some(Self { fd, stat, name })
    }
    fn dir(&self) -> bool { kind(&self.stat) == sys::S_IFDIR }
    fn name(&self, o: &Options) -> &[u8] {
        if o.junk { cli::base(&self.name) } else if o.no_dirs && self.dir() { b"" } else { &self.name }
    }
    fn unchanged(&self) -> Io<()> {
        let key = |s: &sys::Stat| (id(s), s.size, s.mode, s.mtime, s.mtimensec, s.ctime, s.ctimensec);
        if key(&self.fd.stat()?) == key(&self.stat) { Ok(()) } else { Err(116) }
    }
}

const MAX_PLAN: usize = 16 << 20;
#[derive(Default)]
struct Plan { entries: Vec<Member>, cost: usize }
impl Plan {
    fn add(&mut self, o: &Options, arg: Arg) -> Option<()> {
        let absolute = arg.starts_with(b"/");
        let root = if absolute { directory(CWD, b"/").ok()? } else { Fd(CWD) };
        let mut p = arg.strip_prefix(b"/").unwrap_or(arg);
        while let Some(rest) = p.strip_prefix(b"./") { p = rest; }
        if p.is_empty() && !absolute { p = b"."; }
        if !safe(p) || p == b"-" || absolute && p == b"." || p != b"." && p.strip_suffix(b"/").unwrap_or(p).split(|&c| c == b'/')
            .any(|s| matches!(s, b"" | b"." | b"..")) { return None; }
        let name = if p == b"." { Vec::new() } else { p.to_vec() };
        self.visit(o, Member::open(o, &root, p, name)?, 0)
    }

    fn visit(&mut self, o: &Options, entry: Member, depth: usize) -> Option<()> {
        if depth > 96 || self.entries.len() >= 65534 { return None; }
        self.cost += 256 + entry.name.len() * 2;
        if self.cost > MAX_PLAN { return None; }
        // A virtual file can look regular and report length zero even when it has data.
        if self.entries.last().is_none_or(|e| e.stat.dev != entry.stat.dev) {
            let mut fs = sys::Fs::default();
            fs::check(unsafe { rt::call(138, entry.fd.0 as usize, &mut fs as *mut _ as usize, 0, 0, 0, 0) }).ok()?;
            if !matches!(fs.kind, 0xef53 | 0x9123683e | 0x58465342 | 0x01021994 | 0x794c7630 | 0x858458f6 | 0xf2f52010) { return None; }
        }
        let i = self.entries.len();
        self.entries.push(entry);
        if o.recurse && self.entries[i].dir() {
            let list = self.entries[i].fd.entries(MAX_PLAN - self.cost)?;
            self.cost += list.capacity();
            for (_, ty, z) in sys::entries(&list) {
                let child = &z[..z.len() - 1];
                if matches!(child, b"." | b"..") { continue; }
                if !matches!(ty, 0 | 4 | 8) || !safe(child) || child == b"-" { return None; }
                let next = [self.entries[i].name.as_slice(), child].concat();
                let file = Member::open(o, &self.entries[i].fd, child, next)?;
                self.visit(o, file, depth + 1)?;
            }
            self.cost -= list.capacity();
        }
        Some(())
    }
    fn validate(&mut self, o: &Options, dest: Option<&Destination>) -> Option<()> {
        let mut names = BTreeSet::new();
        let mut regular = false;
        let mut bound = 0;
        let limit = if dest.is_some() { u32::MAX as usize - 1 } else { 64 << 20 };
        let stdout = sys::do_fstat(1)?;
        let stderr = sys::do_fstat(2)?;
        if dest.is_none() && !o.quiet && id(&stdout) == id(&stderr) { return None; }
        for e in &mut self.entries {
            if (dest.is_none() || !o.quiet) && id(&stdout) == id(&e.stat)
                || dest.is_none() && !o.quiet && id(&stderr) == id(&e.stat) { return None; }
            if !o.selected(&e.name) { e.name.clear(); }
            let name = e.name(o);
            if name.is_empty() { continue; }
            if !names.insert(name) || dest.is_some_and(|d| d.id == id(&e.stat)) { return None; }
            regular |= !e.dir();
            let size = if e.dir() { 0 } else { e.stat.size as usize };
            bound += size + size.div_ceil(7) + 200 + 2 * name.len();
            if bound > limit || o.verbose && size >= 9 << 20 { return None; }
        }
        if o.latest && !regular { return None; }
        for &name in &names {
            for (i, &c) in name.iter().enumerate() {
                if c == b'/' && names.contains(&name[..i]) { return None; }
            }
        }
        (!names.is_empty()).then_some(())
    }
}

fn stdout() -> Option<bool> {
    let flags = unsafe { sys::fcntl(1, 3, 0) };
    if flags & (sys::O_APPEND | 0o44000) != 0 || flags & 3 == 0 { return None; }
    let st = sys::do_fstat(1)?;
    match kind(&st) {
        sys::S_IFIFO => Some(true),
        sys::S_IFREG if st.size == 0 && unsafe { sys::lseek(1, 0, 1) } == 0 => Some(false),
        _ => None,
    }
}

fn deliver(file: &Fd) -> Io<()> {
    stdout().ok_or(116)?;
    let len = file.stat()?.size as usize;
    let mut sent = fs::send(file.0, 1, 0, len)?;
    if sent == len { return Ok(()); }
    let mut buf = vec![0; 128 << 10];
    while sent < len {
        let n = buf.len().min(len - sent);
        fs::pread(file.0, sent, &mut buf[..n])?;
        sys::write_all(1, &buf[..n])?;
        sent += n;
    }
    Ok(())
}

pub(super) fn run(args: Args) -> Option<i32> {
    let (mut o, arg, paths) = Options::parse(args)?;
    if (0..=2).any(|n| unsafe { sys::fcntl(n, sys::F_GETFD, 0) } < 0) { return None; }
    let dest = if arg == b"-" {
        if o.latest { return None; }
        o.descriptor |= stdout()?;
        None
    } else { Some(Destination::new(arg)?) };
    let mut plan = Plan::default();
    for path in paths { plan.add(&o, path)?; }
    plan.validate(&o, dest.as_ref())?;
    // Load the time zone before the temporary file takes the last free descriptor.
    time::local(0);
    let file = if let Some(d) = &dest {
        temporary(d.parent.0, 0o666).ok()?
    } else {
        let fd = unsafe { sys::memfd_create(c"zip".as_ptr().cast(), 1) };
        if fd < 0 { return None; }
        Fd(fd)
    };
    let result = write::archive(&plan.entries, &o, &file).and_then(|messages| {
        for entry in &plan.entries { entry.unchanged()?; }
        drop(plan);
        let progress = if let Some(d) = dest {
            d.finish(file)?;
            1
        } else {
            deliver(&file)?;
            2
        };
        let _ = sys::write_all(progress, &messages);
        Ok(())
    });
    Some(match result {
        Ok(()) => 0,
        Err(e) => { cli::say(&[b"cannot create ", arg, b": ", &sys::strerr(e)]); 14 }
    })
}
