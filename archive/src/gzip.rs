use super::*;
use bare::path;
use crate::output::{directory, metadata, temporary, publish, CWD};

mod read;
mod write;
mod report;

#[derive(Default)]
struct Options {
    decompress: bool, stdout: bool, test: bool, list: bool, keep: bool, force: bool,
    quiet: bool, verbose: bool, name: Option<bool>, level: u8, suffix: Arg,
}
impl Options {
    fn parse(args: Args, tool: Arg) -> Option<(Self, Vec<Arg>)> {
        if rt::getenv(b"GZIP").is_some() || rt::getenv(b"POSIXLY_CORRECT").is_some() { return None; }
        let mut o = Self { decompress: tool != b"gzip", stdout: tool == b"zcat", level: 6, suffix: b".gz", ..Self::default() };
        let mut names = Vec::new();
        let mut options = true;
        let mut args = args[1..].iter().copied();
        while let Some(s) = args.next() {
            if options && s == b"--" { options = false; continue; }
            if !options || s.len() < 2 || s[0] != b'-' {
                names.push(s);
                continue;
            }
            if let Some(suffix) = s.strip_prefix(b"--suffix=") { o.suffix = suffix; continue; }
            let flags: Arg = match s {
                b"--decompress" | b"--uncompress" => b"d", b"--stdout" | b"--to-stdout" => b"c",
                b"--test" => b"t", b"--list" => b"l", b"--name" => b"N", b"--no-name" => b"n",
                b"--force" => b"f", b"--keep" => b"k", b"--verbose" => b"v", b"--quiet" => b"q",
                b"--fast" => b"1", b"--best" => b"9", b"--suffix" => b"S", _ => &s[1..],
            };
            for (i, &c) in flags.iter().enumerate() {
                match c {
                    b'd' => o.decompress = true, b'c' => o.stdout = true,
                    b't' => o.test = true, b'l' => o.list = true,
                    b'k' => o.keep = true, b'f' => o.force = true,
                    b'n' | b'N' => o.name = Some(c == b'N'),
                    b'S' => {
                        o.suffix = if i + 1 == flags.len() { args.next()? } else { &flags[i + 1..] };
                        break;
                    }
                    b'q' | b'v' => { o.quiet = c == b'q'; o.verbose = !o.quiet; }
                    b'1'..=b'9' => o.level = c - b'0',
                    _ => return None,
                }
            }
        }
        if o.suffix.is_empty() || o.suffix.len() > 255 || o.suffix.contains(&b'/') { return None; }
        if o.list || o.test { o.decompress = true; o.stdout = true; }
        if names.is_empty() { names.push(b"-"); }
        if names == [b"-"] { o.stdout = true; }
        if names.len() > 256 || names.len() > 1 && names.contains(&b"-".as_slice()) { return None; }
        if !o.stdout && (!o.keep || o.decompress && o.name == Some(true)) { return None; }
        if !o.force && unsafe { sys::isatty(if o.decompress { 0 } else { 1 }) } != 0 &&
            (if o.decompress { names[0] == b"-" } else { o.stdout }) { return None; }
        Some((o, names))
    }
}

// Recognize gzip without consuming a byte from a pipe or a shared file description.
fn peek(fd: i32, st: &sys::Stat) -> Option<bool> {
    let mut header = [0; 4];
    let pipe = fd == 0 && st.mode & sys::S_IFMT == sys::S_IFIFO;
    let n = if pipe {
        let (r, w) = sys::pipe()?;
        let (r, w) = (Fd(r), Fd(w));
        let n = unsafe { sys::tee(0, w.0, 4, 0) };
        if n < 0 || n > 0 && unsafe { sys::read(r.0, header.as_mut_ptr(), n as usize) } != n { return None; }
        n
    } else if st.mode & sys::S_IFMT == sys::S_IFREG {
        let pos = if fd == 0 { unsafe { sys::lseek(0, 0, 1) } } else { 0 };
        if pos < 0 { return None; }
        unsafe { rt::call(17, fd as usize, header.as_mut_ptr() as usize, 4, pos as usize, 0, 0) }
    } else { return None; };
    match header.get(..n as usize)? {
        [0x1f, 0x8b, 8, flags] if flags & 0xe0 == 0 => Some(true),
        [0x1f, ..] | [b'P', b'K', ..] => None,
        [b'P'] if pipe => None,
        _ => Some(false),
    }
}

fn stripped(name: &[u8], custom: &[u8]) -> Option<Vec<u8>> {
    let suffixes = [custom, b".gz", b"-gz", b".z", b"-z", b"_z", b".tgz", b".taz"];
    let base = cli::base(name);
    let ext = suffixes.into_iter().filter(|s| s.len() < base.len() && name[name.len() - s.len()..].eq_ignore_ascii_case(s)).max_by_key(|s| s.len())?;
    let p = &name[..name.len() - ext.len()];
    Some(if matches!(ext, b".tgz" | b".taz") { [p, b".tar"].concat() } else { p.to_vec() })
}

struct Source {
    file: Option<Fd>, name: Arg, stat: sys::Stat, dest: Vec<u8>, dir: Option<Fd>,
}
impl Source {
    fn open(o: &Options, path: Arg) -> Option<Self> {
        let stdin = path == b"-";
        let (file, stat) = if stdin { (None, sys::do_fstat(0)?) } else {
            if path.is_empty() || path.len() > 1000 { return None; }
            let (fd, st) = fs::checked_regular(path, &sys::do_stat(path, true)?).ok()?;
            (Some(fd), st)
        };
        let fd = file.as_ref().map_or(0, |f| f.0);
        if o.decompress && !peek(fd, &stat)? && !o.stdout { return None; }
        let mut dir = None;
        let mut dest = b"stdout".to_vec();
        if !stdin && (o.list || !o.stdout) {
            dest = if o.decompress {
                match stripped(path, o.suffix) {
                    Some(s) => s, None if o.list => path.to_vec(), _ => return None,
                }
            } else {
                if stripped(path, o.suffix).is_some() { return None; }
                [path, o.suffix].concat()
            };
            if !o.stdout {
                if stat.nlink != 1 || stat.uid != unsafe { sys::geteuid() } || stat.gid != unsafe { sys::getegid() }
                    || stat.mode & 0o7000 != 0 || sys::do_stat(path, false)?.mode & sys::S_IFMT != sys::S_IFREG { return None; }
                let d = directory(CWD, path::dir(&dest)).ok()?;
                let base = cli::base(&dest);
                if matches!(base, b"" | b"." | b"..") || base.len() > 255 || !matches!(sys::stat_at(d.0, &sys::cstr(base), false), Err(sys::ENOENT)) { return None; }
                dir = Some(d);
            }
        }
        Some(Self { file, name: if stdin { b"stdin" } else { path }, stat, dest, dir })
    }
    fn fd(&self) -> i32 { self.file.as_ref().map_or(0, |f| f.0) }
    fn timestamp(&self) -> i64 {
        if self.stat.mode & sys::S_IFMT == sys::S_IFREG { self.stat.mtime } else { 0 }
    }
    fn finish(&self, file: Fd) -> Result<(), i32> {
        let st = self.stat;
        let times = [sys::Timespec { sec: st.atime, nsec: st.atimensec }, sys::Timespec { sec: st.mtime, nsec: st.mtimensec }];
        metadata(&file, Some(st.mode & 0o777), times)?;
        publish(file, self.dir.as_ref().unwrap().0, cli::base(&self.dest))
    }
}

#[derive(Default)]
struct Stats { packed: usize, size: usize, overhead: usize, crc: u32, time: i64, name: Vec<u8> }
enum Failure { Stop, Skip, Invalid(usize) }

fn say(parts: &[&[u8]]) { let _ = sys::write_all(2, &parts.concat()); }
fn error(name: &[u8], text: &[u8]) { say(&[b"\ngzip: ", name, b": ", text, b"\n"]); }

pub(super) fn run(args: Args, tool: Arg) -> Option<i32> {
    let (opts, paths) = Options::parse(args, tool)?;
    let mut sources = Vec::new();
    let stdout = if opts.stdout && !opts.test { sys::do_fstat(1) } else { None };
    let mut names = alloc::collections::BTreeSet::new();
    for path in paths {
        let s = Source::open(&opts, path)?;
        if let Some(dir) = &s.dir {
            let st = sys::do_fstat(dir.0)?;
            if !names.insert((st.dev, st.ino, cli::base(&s.dest).to_vec())) { return None; }
        } else if stdout.is_some_and(|st| st.mode & sys::S_IFMT == sys::S_IFREG && (st.dev, st.ino) == (s.stat.dev, s.stat.ino)) {
            return None;
        }
        sources.push(s);
    }
    let mut outputs = Vec::new();
    for s in &sources { outputs.push(s.dir.as_ref().map(|d| temporary(d.0, 0o600)).transpose().ok()?); }
    let mut total = Stats::default();
    let mut encoder = zip::Encoder::default();
    let mut status = 0;
    for (src, temp) in sources.iter().zip(outputs) {
        let dest = temp.as_ref().map_or(1, |d| d.0);
        let mut r = Reader::new(src.fd());
        let result = if opts.decompress { read::decode(&mut r, src, &opts, dest) }
            else { write::encode(&mut encoder, &mut r, src, &opts, dest) };
        let (stats, code) = match result {
            Ok(x) => x,
            Err(Failure::Stop) => return Some(1),
            Err(Failure::Skip) => { total.overhead = 0; status = 1; continue; }
            Err(Failure::Invalid(overhead)) => {
                if !opts.list && !opts.test { return Some(1); }
                status = 1;
                if opts.list { report::subtotal(&opts, &mut total, overhead); }
                continue;
            }
        };
        if code != 0 && status == 0 { status = code; }
        if let Some(file) = temp {
            if let Err(e) = src.finish(file) { error(&src.dest, &sys::strerr(e)); return Some(1); }
        }
        if opts.list {
            if stats.packed != 0 { report::list(&opts, src, &stats, &mut total); }
            else { report::subtotal(&opts, &mut total, 0); }
        } else if opts.verbose && (src.file.is_some() || stats.packed != 0) {
            report::done(&opts, src, &stats);
        }
    }
    if opts.list && !opts.quiet && sources.len() > 1 && total.size > 0 {
        report::line(&opts, &total, b"(totals)", true);
    }
    Some(status)
}
