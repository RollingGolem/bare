// Read-only process inspection for PSmisc.
use crate::Buf;
use bare::{cli, ids, num::digits, path, prelude::*, rt, sys};

mod fuser;
mod pstree;

type Arg = &'static [u8];
type Args<'a> = &'a [Arg];

pub fn main(args: &[&'static [u8]]) -> i32 {
    let mut header = [0x20080522u32, 0];
    let mut caps = [0u32; 6];
    // capget v3 returns effective, permitted and inheritable masks in two halves.
    if unsafe {
        sys::geteuid() == 0 || sys::getegid() == 0 || sys::geteuid() != sys::getuid() || sys::getegid() != sys::getgid()
            || rt::call(125, header.as_mut_ptr() as usize, caps.as_mut_ptr() as usize, 0, 0, 0, 0) != 0
            || caps[0] | caps[1] | caps[3] | caps[4] != 0 || (0..3).any(|fd| sys::fcntl(fd, sys::F_GETFD, 0) < 0)
    } { cli::original(args); }
    match cli::base(args[0]) {
        b"fuser" => fuser::run(args),
        b"pstree" | b"pstree.x11" => pstree::run(args),
        _ => 127,
    }
}

fn version(tool: &[u8]) -> i32 {
    let _ = sys::write_all(2, &[tool, concat!(" (bare) ", env!("CARGO_PKG_VERSION"), ", compatible with PSmisc 23.7\n").as_bytes()].concat());
    0
}

fn num(out: &mut Vec<u8>, n: u64) { out.extend_from_slice(digits(n, &mut [0; 20])); }
fn number(b: &[u8]) -> Option<u64> { core::str::from_utf8(b).ok()?.parse().ok() }
fn words(b: &[u8]) -> impl Iterator<Item = &[u8]> { b.split(|c| c.is_ascii_whitespace()).filter(|s| !s.is_empty()) }

fn open(path: &[u8], flags: i32) -> Option<i32> {
    let fd = unsafe { sys::open(path.as_ptr(), flags | sys::O_CLOEXEC, 0) };
    (fd >= 0).then_some(fd)
}
fn close(fd: i32) { unsafe { sys::close(fd); } }

fn pids(dir: &[u8]) -> Option<Vec<u32>> {
    let fd = open(dir, 0o200000)?;
    let list = sys::list(fd);
    close(fd);
    Some(sys::entries(&list.ok()?).filter_map(|(_, _, s)| {
        if !s[0].is_ascii_digit() { return None; }
        Some(number(&s[..s.len() - 1])? as u32)
    }).collect())
}
fn processes(args: Args) -> Vec<u32> {
    if path::readlink(b"/proc/self").ok().as_deref().and_then(number) != Some(unsafe { sys::getpid() as u64 }) {
        cli::original(args);
    }
    pids(b"/proc\0").unwrap_or_else(|| cli::original(args))
}

// Reuse a single NUL-terminated path across tasks.
struct Proc { buf: Vec<u8>, base: usize }
impl Proc {
    fn new() -> Self { Self { buf: Vec::with_capacity(48), base: 0 } }
    fn at(&mut self, pid: u32) {
        self.buf.clear();
        self.buf.extend(b"/proc/");
        num(&mut self.buf, pid as u64);
        self.buf.push(b'/');
        self.base = self.buf.len();
    }
    fn path(&mut self, name: &[u8]) -> &[u8] {
        self.buf.truncate(self.base);
        self.buf.extend(name);
        self.buf.push(0);
        &self.buf
    }
    fn stat(&mut self, name: &[u8]) -> Option<sys::Stat> { sys::stat_at(-100, self.path(name), true).ok() }
    fn read<'a>(&mut self, name: &[u8], b: &'a mut Buf, limit: usize) -> Option<&'a [u8]> {
        let fd = open(self.path(name), 0)?;
        let line = b.fill(fd, limit);
        close(fd);
        line.ok()
    }
}

// Stable order for process and port indices. Share one merge loop.
fn order(ids: &mut [usize], before: &dyn Fn(usize, usize) -> bool) {
    fn sort(ids: &mut [usize], tmp: &mut [usize], before: &dyn Fn(usize, usize) -> bool) {
        if ids.len() <= 12 {
            for i in 1..ids.len() {
                let mut j = i;
                while j > 0 && before(ids[j], ids[j - 1]) { ids.swap(j, j - 1); j -= 1; }
            }
            return;
        }
        let half = ids.len() / 2;
        sort(&mut ids[..half], tmp, before);
        sort(&mut ids[half..], tmp, before);
        if !before(ids[half], ids[half - 1]) { return; }
        tmp[..half].copy_from_slice(&ids[..half]);
        let (mut a, mut b) = (0, half);
        while a < half {
            let i = a + b - half;
            if b < ids.len() && before(ids[b], tmp[a]) { ids[i] = ids[b]; b += 1; }
            else { ids[i] = tmp[a]; a += 1; }
        }
    }
    if !ids.windows(2).any(|w| before(w[1], w[0])) { return; }
    let mut tmp = vec![0; if ids.len() <= 12 { 0 } else { ids.len() / 2 }];
    sort(ids, &mut tmp, before);
}
