//! GNU cpio. Validate the whole operation while the original can still read stdin.
use alloc::collections::BTreeMap;
use bare::{cli, fs::{self, Fd, Io, CWD, PATH, SYM}, ids, num, path, pattern::Pat, prelude::*, rt, sys};
use sys::{S_IFDIR as DIR, S_IFIFO as FIFO, S_IFREG as REG};
use crate::checksum::byte_sum;

mod create;
mod extract;
mod format;
mod input;
mod read;
use format::{Format, Header};
use input::Input;

type Arg = &'static [u8];
const BUFFER: usize = 64 << 10;
const MAX_PLAN: usize = 32 << 20;
const TMPFILE: i32 = 0o20200000 | sys::O_WRONLY;

#[derive(Default)]
struct Flags {
    create: bool, list: bool, verify: bool, stdout: bool, verbose: bool, dot: bool, quiet: bool,
    null: bool, numeric: bool, invert: bool, dirs: bool, time: bool, relative: bool, follow: bool,
    sparse: bool, swap: u8, renumber: bool, no_dev: bool, dir_links: bool, uid: Option<u32>, gid: Option<u32>,
    archive: Option<Arg>, dir: Option<Arg>, pass: Option<Vec<u8>>, format: Option<Format>, block: usize, patterns: Vec<Pat>,
}

fn decimal(s: &[u8]) -> Option<u32> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) { return None; }
    s.iter().try_fold(0u32, |n, c| n.checked_mul(10)?.checked_add((c - b'0') as u32))
}

impl Flags {
    fn parse(args: &[Arg]) -> Option<Self> {
        let mut f = Self { block: 512, ..Self::default() };
        let mut args = args[1..].iter().copied();
        let (mut options, mut mode, mut file, mut local) = (true, 0, 0, false);
        let (mut replace, mut no_owner, mut patterns) = (false, false, None);
        while let Some(word) = args.next() {
            if options && word == b"--" { options = false; continue; }
            if !options || word.len() < 2 || word[0] != b'-' {
                options = false;
                if mode == b'p' {
                    if f.pass.is_some() || word.is_empty() || word.len() >= 4096 { return None; }
                    f.pass = Some(word.to_vec());
                } else { f.pattern(word)?; }
                continue;
            }
            let mut attached = None;
            let flags: Arg = if let Some(long) = word.strip_prefix(b"--") {
                let mut parts = long.splitn(2, |&b| b == b'=');
                let k = parts.next()?;
                attached = parts.next();
                let s: Arg = match k {
                    b"file" => b"F", b"format" => b"H", b"directory" => b"D", b"owner" => b"R",
                    b"pattern-file" => b"E", b"io-size" => b"C", b"block-size" => b"B",
                    _ if attached.is_some() => return None,
                    b"create" => b"o", b"extract" => b"i", b"list" => b"t", b"pass-through" => b"p",
                    b"dot" => b"V", b"verbose" => b"v", b"null" => b"0",
                    b"make-directories" => b"d", b"preserve-modification-time" => b"m",
                    b"numeric-uid-gid" => b"n", b"nonmatching" => b"f", b"dereference" => b"L",
                    b"unconditional" => b"u", b"swap" => b"b", b"swap-bytes" => b"s", b"swap-halfwords" => b"S",
                    b"only-verify-crc" => { f.verify = true; continue; }
                    b"to-stdout" => { f.stdout = true; continue; }
                    b"no-preserve-owner" => { no_owner = true; continue; }
                    b"sparse" => { f.sparse = true; continue; }
                    b"quiet" => { f.quiet = true; continue; }
                    b"force-local" => { local = true; continue; }
                    b"absolute-filenames" | b"no-absolute-filenames" => { f.relative = k.starts_with(b"no-"); continue; }
                    b"reproducible" | b"device-independent" => { f.renumber = true; f.no_dev = true; f.dir_links = true; continue; }
                    b"renumber-inodes" => { f.renumber = true; continue; }
                    b"ignore-devno" => { f.no_dev = true; continue; }
                    b"ignore-dirnlink" => { f.dir_links = true; continue; }
                    _ => return None,
                };
                if k == b"block-size" { attached = Some(attached.or_else(|| args.next())?); }
                s
            } else { &word[1..] };
            for (i, &c) in flags.iter().enumerate() {
                match c {
                    b'i' | b'o' | b'p' if mode == 0 => mode = c,
                    b't' => f.list = true, b'v' => f.verbose = true, b'V' => f.dot = true,
                    b'0' => f.null = true, b'f' => f.invert = true, b'n' => f.numeric = true,
                    b'd' => f.dirs = true, b'm' => f.time = true, b'u' => replace = true, b'L' => f.follow = true,
                    b's' => f.swap |= 1, b'S' => f.swap |= 2, b'b' => f.swap = 3,
                    b'c' if f.format.is_none() => f.format = Some(Format::Newc),
                    b'B' if attached.is_none() => f.block = 5120,
                    b'C' | b'B' | b'F' | b'I' | b'O' | b'H' | b'D' | b'E' | b'R' => {
                        let arg = if i + 1 < flags.len() { &flags[i + 1..] } else { attached.or_else(|| args.next())? };
                        match c {
                            b'C' | b'B' => f.block = decimal(arg)? as usize * if c == b'B' { 512 } else { 1 },
                            b'F' | b'I' | b'O' if file == 0 => { file = c; f.archive = Some(arg); }
                            b'H' if f.format.is_none() => f.format = Some(Format::parse(arg)?),
                            b'D' => f.dir = Some(arg),
                            b'E' if patterns.is_none() => patterns = Some(arg),
                            b'R' if f.uid.is_none() && f.gid.is_none() => f.owner(arg)?,
                            _ => return None,
                        }
                        break;
                    }
                    _ => return None,
                }
            }
        }
        if !(1..=1 << 20).contains(&f.block) || !local && f.archive.is_some_and(|p| p.contains(&b':')) { return None; }
        f.create = mode == b'o';
        if f.swap != 0 && (f.create || mode == b'p') { return None; }
        if mode == b'p' {
            if f.list || f.stdout || f.relative || file != 0 || f.format.is_some()
                || f.renumber || f.no_dev || f.dir_links || patterns.is_some()
                || f.uid.is_some() || f.gid.is_some() { return None; }
            let dest = f.pass.as_ref()?;
            if f.dir.is_some() && !dest.starts_with(b"/") {
                let mut path = sys::cwd()?;
                path.push(b'/');
                path.extend(dest);
                f.pass = Some(path);
            }
        } else if f.create {
            if f.list || f.stdout || f.dirs || f.time || f.sparse || no_owner || replace || file == b'I'
                || patterns.is_some() || !f.patterns.is_empty() { return None; }
        } else {
            if !f.list && mode != b'i' || file == b'O' || f.follow || f.renumber || f.no_dev || f.dir_links
                || f.uid.is_some() || f.gid.is_some() || f.stdout && (f.dirs || f.time || f.sparse || no_owner) { return None; }
            if let Some(p) = patterns {
                let file = fs::regular(CWD, p, false).ok()?;
                let size = file.stat().ok()?.size as usize;
                if size > BUFFER { return None; }
                let mut buf = vec![0; size];
                fs::pread(file.0, 0, &mut buf).ok()?;
                for line in buf.split_inclusive(|&c| c == b'\n') { f.pattern(line.strip_suffix(b"\n").unwrap_or(line))?; }
            }
        }
        Some(f)
    }

    fn owner(&mut self, arg: &[u8]) -> Option<()> {
        let mut parts = arg.splitn(2, |&c| c == b':' || c == b'.');
        let user = parts.next()?;
        let id = |s: &[u8], group| {
            if let Some(n) = decimal(s.strip_prefix(b"+").unwrap_or(s)) { return (n != u32::MAX).then_some(n); }
            if !ids::local(false) { return None; }
            if group { ids::group(s) } else { ids::user(s) }
        };
        if !user.is_empty() { self.uid = Some(id(user, false)?); }
        if let Some(group) = parts.next() { self.gid = Some(id(group, true)?); }
        (self.uid.is_some() || self.gid.is_some()).then_some(())
    }

    fn pattern(&mut self, p: &[u8]) -> Option<()> {
        if p.len() > 4096 || self.patterns.len() >= 1024 || p.contains(&0) || p.ends_with(b"\\") { return None; }
        self.patterns.push(Pat::name(p, false));
        Some(())
    }
    fn selected(&self, p: &[u8]) -> bool { self.patterns.is_empty() || self.patterns.iter().any(|pat| pat.matches(p)) != self.invert }
    fn extract(&self) -> bool { !self.create && !self.list && !self.stdout && !self.verify }
    fn swaps(&self, size: usize) -> u8 {
        self.swap & if size & 1 != 0 { 0 } else if size & 2 != 0 { 1 } else { 3 }
    }
    fn swap_warnings(&self, buf: &mut Vec<u8>, name: &[u8], size: usize) {
        let skipped = self.swap ^ self.swaps(size);
        if skipped == 0 { return; }
        for (bit, unit) in [(2, &b"halfwords"[..]), (1, b"bytes")] {
            if skipped & bit != 0 {
                buf.extend(cli::message(&[b"cannot swap ", unit, b" of ", name, b": odd number of ", unit]));
            }
        }
    }
    fn path(&self, buf: &mut Vec<u8>, name: &[u8]) {
        if let Some(dir) = &self.pass { buf.extend(dir); buf.push(b'/'); }
        buf.extend(name);
    }
    fn progress(&self, buf: &mut Vec<u8>, name: &[u8]) {
        if self.verbose { self.path(buf, name); buf.push(b'\n'); }
        if self.dot { buf.push(b'.'); }
    }
    fn finish(&self, buf: &mut Vec<u8>, size: usize) {
        if self.dot { buf.push(b'\n'); }
        self.blocks(buf, size);
    }
    fn blocks(&self, buf: &mut Vec<u8>, size: usize) {
        if !self.quiet {
            let blocks = size.div_ceil(self.block);
            buf.extend(num::digits(blocks as u64, &mut [0; 20]));
            buf.extend(if blocks == 1 { &b" block\n"[..] } else { b" blocks\n" });
        }
        let _ = sys::write_all(2, buf);
    }
}

fn traverses(p: &[u8]) -> bool { p.split(|&b| b == b'/').any(|c| c == b"..") }

fn directory(p: &[u8]) -> Option<Fd> {
    if traverses(p) { return None; }
    if p.starts_with(b"/") {
        let root = fs::open(CWD, b"/", PATH | fs::DIRECTORY, 0).ok()?;
        if p == b"/" { Some(root) } else { root.source_dir(&p[1..], PATH).ok() }
    } else { Fd(CWD).source_dir(p, PATH).ok() }
}

fn run(args: &[Arg]) -> Option<i32> {
    if rt::getenv(b"POSIXLY_CORRECT").is_some() || (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) < 0 }) { return None; }
    let f = Flags::parse(args)?;
    if (f.create || f.pass.is_some() || f.extract()) && fs::privileged() { return None; }
    // GNU interleaves progress with its individual data blocks on a merged stream.
    if (f.verbose || f.dot || f.swap != 0) && (f.create && f.archive.is_none() || f.stdout && !f.list && !f.verify)
        || f.list && f.verify {
        let out = sys::do_fstat(1)?;
        if fs::id(&out) == fs::id(&sys::do_fstat(2)?) && !(fs::kind(&out) == 0o020000 && format::device(out.rdev) == (1, 3)) { return None; }
    }
    let root = directory(f.dir.unwrap_or(b"."))?;
    if f.dir.is_some() && unsafe { sys::faccessat(root.0, c"".as_ptr().cast(), 1, 0x1200) } != 0 { return None; }
    if f.create || f.pass.is_some() { create::run(&f, &root) } else { read::run(&f, root) }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}
