//! Bounded local conversions with FFmpeg 9.0.3's quiet command line.
#![no_std]
#[macro_use]
extern crate alloc;

use bare::{cli, fs, path, prelude::*, rt, sys};
use options::{number, time, File, Job, Word};

mod audio;
mod options;
mod video;

const ENCODER: &[u8;12] = b"Lavf63.1.103";

fn limit(which: i32) -> Option<usize> {
    let mut lim = [0; 2];
    (unsafe { sys::getrlimit(which, &mut lim) } == 0).then_some(lim[0] as usize)
}

fn local(name: &str) -> bool {
    !name.is_empty() && name.len() <= 900 && !name.starts_with(['-', ' ']) && !name.ends_with('/') &&
        name.bytes().all(|c| c.is_ascii_alphanumeric() || b"./_- +".contains(&c)) &&
        !name.split('/').any(|part| part == "..") && !["/dev/", "/proc/", "/sys/"].iter().any(|p| name.starts_with(p))
}

struct Input { fd: fs::Fd, stat: sys::Stat, size: usize }

impl Input {
    fn open(name: &str) -> Option<Self> {
        if !local(name) { return None; }
        let path = name.as_bytes();
        let st = sys::do_stat(path, false)?;
        if fs::kind(&st) != sys::S_IFREG || !(1..=1 << 34).contains(&st.size) { return None; }
        let (fd, stat) = fs::checked_regular(path, &st).ok()?;
        Some(Self { fd, stat, size: stat.size as usize })
    }
    fn read(&self, at: usize, data: &mut [u8]) -> Option<()> {
        if at.checked_add(data.len())? > self.size { return None; }
        fs::pread(self.fd.0, at, data).ok()
    }
    fn bytes(&self, len: usize) -> Option<Vec<u8>> {
        let mut buf = buffer(self.size.min(len))?;
        self.read(0, &mut buf)?;
        Some(buf)
    }
    fn unchanged(&self) -> Option<()> {
        let stamp = |s: sys::Stat| (s.size, s.mtime, s.mtimensec, s.ctime, s.ctimensec);
        (stamp(self.stat) == stamp(self.fd.stat().ok()?)).then_some(())
    }
}

fn buffer(n: usize) -> Option<Vec<u8>> {
    let mut b = Vec::new();
    b.try_reserve_exact(n).ok()?;
    b.resize(n, 0);
    Some(b)
}

enum Target {
    Null,
    Pipe(Vec<u8>),
    New { dir: fs::Fd, leaf: &'static [u8], tmp: Option<fs::Fd> },
}

fn temporary(dir: &fs::Fd) -> Option<fs::Fd> {
    fs::open(dir.0, b".", 0o20000000 | fs::DIRECTORY | sys::O_RDWR, 0o666).ok()
}

struct Sink { target: Target, size: usize, max: usize, checksum: Option<u32> }

impl Sink {
    fn open(out: &File) -> Option<Self> {
        let name = out.name;
        let mut max = 1 << 30;
        let target = if out.format == "null" {
            if !matches!(name, "-" | "/dev/null" | "pipe:" | "pipe:1") { return None; }
            Target::Null
        } else if matches!(name, "-" | "pipe:" | "pipe:1") {
            let flags = unsafe { sys::fcntl(1, 3, 0) };
            let st = sys::do_fstat(1)?;
            if flags < 0 || flags & 3 == 0 || flags & 0o4000 != 0 ||
                !matches!(fs::kind(&st), sys::S_IFIFO | sys::S_IFREG) && st.rdev != 0x103 { return None; }
            max = 128 << 20;
            if fs::kind(&st) == sys::S_IFREG {
                let at = if flags & 0o2000 != 0 { st.size } else { unsafe { sys::lseek(1,0,1) } };
                max = max.min(limit(1)?.checked_sub(usize::try_from(at).ok()?)?);
            }
            Target::Pipe(Vec::new())
        } else {
            if !local(name) { return None; }
            let (dir,leaf) = (path::dir(name.as_bytes()), cli::base(name.as_bytes()));
            let base = fs::root(&[if dir.starts_with(b"/") { b"/" } else { b"." }]).ok()?;
            let dir = if matches!(dir, b"." | b"/") { base } else {
                base.source_dir(dir.strip_prefix(b"/").unwrap_or(dir), fs::PATH).ok()?
            };
            if !matches!(sys::stat_at(dir.0, &sys::cstr(leaf), false), Err(sys::ENOENT)) { return None; }
            max = max.min(limit(1)?);
            Target::New { dir, leaf, tmp: None }
        };
        Some(Self { target, size: 0, max, checksum: (out.format == "crc").then_some(1) })
    }

    fn write(&mut self, data: &[u8]) -> Option<()> {
        self.size = self.size.checked_add(data.len())?;
        if let Some(sum) = &mut self.checksum {
            if self.size > 1 << 30 { return None; }
            *sum = zip::adler32(*sum,data);
            return Some(());
        }
        if self.size > self.max { return None; }
        match &mut self.target {
            Target::Null => {}
            Target::Pipe(out) => {
                out.try_reserve(data.len()).ok()?;
                out.extend_from_slice(data);
            }
            Target::New { dir, tmp, .. } => {
                if tmp.is_none() { *tmp = Some(temporary(dir)?); }
                sys::write_all(tmp.as_ref()?.0, data).ok()?;
            }
        }
        Some(())
    }

    // Until here all bytes are private. Never hand off after a link or stdout write.
    fn finish(mut self, silent: bool) -> Option<i32> {
        if let Some(sum) = self.checksum.take() {
            self.size = 0;
            self.write(format!("CRC=0x{sum:08x}\n").as_bytes())?;
        }
        let result = match self.target {
            Target::Null => Ok(()),
            Target::Pipe(out) => {
                let mut p = sys::Pollfd { fd: 1, events: 0, revents: 0 };
                if unsafe { sys::poll(&mut p,1,0) } != 0 { return None; }
                sys::set_signal(sys::SIGPIPE, 1);
                sys::write_all(1, &out)
            }
            Target::New { dir,leaf,tmp } => {
                let tmp = tmp.or_else(|| temporary(&dir))?;
                tmp.link(&dir, leaf).ok()?;
                tmp.finish()
            }
        };
        Some(match result {
            Ok(()) => 0,
            Err(e) => {
                if !silent { let _ = sys::write_all(2, &[b"Error writing output: ".as_slice(), &sys::strerr(e), b"\n"].concat()); }
                -e
            }
        })
    }
}

fn dispatch(args: &[&'static [u8]]) -> Option<i32> {
    let job = Job::parse(args)?;
    if fs::privileged() || rt::getenv(b"FFREPORT").is_some() || rt::getenv(b"LD_PRELOAD").is_some() ||
        limit(3)? < 1 << 20 || limit(7)? < 32 || limit(9)? < 512 << 20 || limit(2)? < 512 << 20 ||
        (0..3).any(|i| unsafe { sys::fcntl(i, sys::F_GETFD, 0) < 0 }) { return None; }
    let mut sink = Sink::open(&job.out)?;
    if job.audio() { audio::convert(&job, &mut sink)?; }
    else { video::convert(&job, &mut sink)?; }
    sink.finish(job.silent)
}

pub fn main(args: &[&'static [u8]]) -> i32 { dispatch(args).unwrap_or_else(|| cli::original(args)) }
