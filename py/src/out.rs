// Until the VM finishes, nothing leaves the process. A handoff discards these buffers.
use crate::{g, over, prelude::*, val::{File, V}};
use bare::{cli, fs, rt, sys};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

static COMMITTED: AtomicBool = AtomicBool::new(false);
pub fn committed() -> bool { COMMITTED.load(Relaxed) }

pub struct Out {
    pub input: Option<&'static fs::Snapshot>,
    pub files: Vec<Pending>,
    bytes: usize,
    stdout: Vec<u8>,
    start: sys::Timespec,
}
pub struct Pending {
    parent: fs::Fd,
    pub path: Vec<u8>,
    pub data: Vec<u8>,
    pub append: bool,
    original: Option<sys::Stat>,
}

impl Out {
    pub fn new(input: Option<&'static fs::Snapshot>) -> Self {
        Self { input, files: vec![], bytes: 0, stdout: vec![], start: sys::now(1) }
    }
    pub fn cheap(&self) -> bool {
        let t = sys::now(1);
        rt::getenv(b"BARE_PY_ONLY").is_none() &&
            (t.sec - self.start.sec) * 1_000_000_000 + t.nsec - self.start.nsec < 3_000_000
    }
    pub fn take_stdout(&mut self) -> Vec<u8> { core::mem::take(&mut self.stdout) }
}

pub fn pieces(v: &[&[u8]]) {
    let state = g();
    let b = &mut state.out.borrow_mut().stdout;
    if b.is_empty() && sys::isatty(1) == 1 {
        // A terminal sees each line immediately. Only the module's final call can wait.
        let end = state.codes.borrow().last().unwrap().ops.as_ptr_range().end;
        if state.at.get() != end.wrapping_sub(2).addr() { over("live terminal output") }
    }
    for part in v {
        if part.len() > (128 << 10) - b.len() { over("streaming output") }
        b.extend_from_slice(part);
    }
}

pub fn file(parent: fs::Fd, path: Vec<u8>, original: Option<sys::Stat>, append: bool) -> usize {
    let files = &mut g().out.borrow_mut().files;
    if files.len() >= 1024 { over("many output files") }
    let i = files.len();
    files.push(Pending { parent, path, data: vec![], append, original });
    i
}

pub fn write(i: usize, b: &[u8]) {
    let mut out = g().out.borrow_mut();
    if b.len() > (64 << 20) - out.bytes { over("streaming file output") }
    out.bytes += b.len();
    out.files[i].data.extend_from_slice(b);
}

impl Pending {
    fn publish(&self) -> fs::Io<()> {
        let fd = fs::write_regular(&self.parent, bare::path::base(&self.path), self.original.is_none(), self.append)?;
        if let Some(old) = &self.original {
            let now = fd.stat()?;
            if now.nlink != 1 || fs::id(&now) != fs::id(old) { return Err(116); }
            if !self.append {
                if (old.ctime, old.ctimensec) != (now.ctime, now.ctimensec) { return Err(116); }
                fd.truncate(0)?;
            }
        }
        sys::write_all(fd.0, &self.data)?;
        fd.finish()
    }
}

/// The only publication point, including on SystemExit and uncaught exceptions.
/// A failed write or panic from here on must never execute the script again.
pub fn commit() {
    let state = g();
    if let Some(V::File(f)) = state.stdin.get() {
        if matches!(&*f.r(), File::In(text, at, _) if *at != text.b().len()) { over("a partial stdin read") }
    }
    let out = state.out.borrow();
    if !out.files.is_empty() {
        let limit = sys::limit(1).unwrap_or(0); // RLIMIT_FSIZE
        for f in &out.files {
            let at = if f.append { f.original.map_or(0, |s| s.size as u64) } else { 0 };
            if f.data.len() as u64 > limit.saturating_sub(at) { over("file size limit") }
        }
    }
    COMMITTED.store(true, Relaxed);
    bare::RESCUE.with(|r| *r = None);
    sys::set_signal(sys::SIGPIPE, sys::SIG_IGN);
    if let Some(input) = out.input {
        if !matches!(input.commit_stdin(), Some(Ok(()))) { cli::die(1, &[b"standard input changed"]); }
    }
    for f in &out.files {
        if let Err(e) = f.publish() { cli::die(1, &[&f.path, b": ", &sys::strerr(e)]); }
    }
    if let Err(e) = sys::write_all(1, &out.stdout) {
        let k = if e == 32 { "BrokenPipeError" } else { "OSError" };
        let _ = sys::write_all(2, format!("Exception ignored while flushing sys.stdout:\n{k}: [Errno {e}] {}\n", String::from_utf8_lossy(&sys::strerr(e))).as_bytes());
        cli::exit(120)
    }
}
