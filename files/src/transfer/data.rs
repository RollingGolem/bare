use super::*;
use crate::Buf;

const BLOCK: usize = 128 << 10;
const UNKNOWN: &[u8] = b"unknown";
const UNSUPPORTED: &[u8] = b"unsupported";

pub struct Data {
    cloned: Arg, offload: Arg, sparse: Arg,
}
impl Data {
    pub fn new(f: &Flags) -> Self { Self { cloned: if f.reflink == When::Never { b"no" } else { UNKNOWN }, offload: UNKNOWN, sparse: UNKNOWN } }
    pub fn report(&self, out: &mut cli::Out) {
        out.put(&[b"copy offload: ", self.offload, b", reflink: ", self.cloned, b", sparse detection: ", self.sparse, b"\n"].concat());
    }
    pub fn copy(&mut self, f: &Flags, src: &Path, dst: &Path, s: &Stat, a: &Fd, b: &Fd) -> Done {
        if f.reflink != When::Never {
            let Err(e) = bare::fs::clone_file(a.0, b.0) else { self.cloned = b"yes"; return Ok(()); };
            self.cloned = UNSUPPORTED;
            if f.reflink == When::Always || matches!(e, 5 | 12 | 28 | 122) {
                return fail(&[b"failed to clone ", &dst.q(), b" from ", &src.q(), b": ", &sys::strerr(e)]);
            }
        }
        self.bytes(f, s, a, b).map_err(|(read, e)| {
            if read { src.err(b"error reading", e); } else { dst.err(b"error writing", e); }
        })
    }
    fn bytes(&mut self, f: &Flags, s: &Stat, a: &Fd, b: &Fd) -> Result<(), (bool, i32)> {
        let mut buf = Buf::new(BLOCK);
        let mut pos = 0;
        let mut holes = kind(s) == REG && s.blocks < s.size / 512;
        let mut zeros = f.sparse == When::Always;
        self.sparse = if zeros { b"zeros" } else { b"no" };
        loop {
            let mut end = i64::MAX;
            if holes {
                if pos == s.size { break; }
                let next = sys::seek(a.0, pos, 3); // SEEK_DATA
                if next < 0 && next != -6 {
                    if pos != 0 { return Err((true, -next as i32)); }
                    holes = false;
                    zeros |= f.sparse != When::Never;
                    if zeros { self.sparse = b"zeros"; }
                } else {
                    self.sparse = if zeros && (next >= 0 || pos != 0) { b"SEEK_HOLE + zeros" } else { b"SEEK_HOLE" };
                    if f.sparse == When::Never {
                        if next < 0 { return fill(b, s.size).map_err(|e| (false, e)); }
                        seek(a, 0).map_err(|e| (true, e))?;
                        holes = false;
                    } else {
                        if next == -6 || next >= s.size {
                            let size = a.stat().map_err(|e| (true, e))?.size.min(s.size);
                            return b.truncate(size).map_err(|e| (false, e));
                        }
                        let hole = sys::seek(a.0, next, 4); // SEEK_HOLE
                        if hole <= next { return Err((true, if hole < 0 { -hole as i32 } else { 5 })); }
                        seek(a, next).map_err(|e| (true, e))?;
                        if next != pos { seek(b, next).map_err(|e| (false, e))?; }
                        pos = next;
                        end = hole.min(s.size);
                    }
                }
            }
            if !zeros && f.reflink != When::Never && self.offload != UNSUPPORTED {
                while pos < end {
                    let n = bare::fs::copy_range(a.0, b.0, None, (end - pos).min(64 << 20) as usize);
                    if n == -4 { continue; }
                    if n < 0 {
                        if matches!(-n, 5 | 12 | 27 | 28 | 122) { return Err((false, -n as i32)); }
                        self.offload = UNSUPPORTED;
                        break;
                    }
                    if n == 0 {
                        if pos != 0 { return Ok(()); }
                        break; // Some virtual files report EOF but still have readable data.
                    }
                    self.offload = b"yes";
                    pos += n as i64;
                    bare::fs::passed(a.0, Some(pos as usize), n as usize);
                }
            } else if self.offload == UNKNOWN { self.offload = b"avoided"; }
            while pos < end {
                let bytes = buf.fill(a.0, (end - pos) as usize).map_err(|e| (true, e))?;
                if bytes.is_empty() {
                    if zeros { b.truncate(pos).map_err(|e| (false, e))?; }
                    return Ok(());
                }
                if zeros { sparse_write(b, bytes, pos) } else { sys::write_all(b.0, bytes) }.map_err(|e| (false, e))?;
                pos += bytes.len() as i64;
            }
            if !holes { break; }
        }
        if zeros { b.truncate(pos).map_err(|e| (false, e))?; }
        Ok(())
    }
}
fn seek(fd: &Fd, pos: i64) -> Io<()> { bare::fs::check(sys::seek(fd.0, pos, 0) as isize).map(drop) }
fn fill(fd: &Fd, mut n: i64) -> Io<()> {
    let zero = vec![0u8; BLOCK];
    while n > 0 { let k = (n as usize).min(BLOCK); sys::write_all(fd.0, &zero[..k])?; n -= k as i64; }
    Ok(())
}
/// Coalesce adjacent data blocks into one write.
fn sparse_write(fd: &Fd, bytes: &[u8], pos: i64) -> Io<()> {
    const ZERO: &[u8; 4096] = &[0; 4096];
    let (mut at, mut start, mut skip) = (0, 0, false);
    for b in bytes.chunks(ZERO.len()) {
        let zero = b == &ZERO[..b.len()];
        if skip != zero {
            if skip { seek(fd, pos + at as i64)?; start = at; }
            else { sys::write_all(fd.0, &bytes[start..at])?; }
            skip = zero;
        }
        at += b.len();
    }
    if skip { seek(fd, pos + at as i64) } else { sys::write_all(fd.0, &bytes[start..]) }
}

pub fn equal(a: &Path, b: &Path, s: &Stat, d: &Stat, f: &Flags) -> Option<Fd> {
    if kind(s) != REG || kind(d) != REG || (s.mode | d.mode) & 0o7000 != 0 || s.size != d.size
        || d.mode & 0o777 != f.mode || d.uid != sys::getuid() || d.gid != sys::getgid() { return None; }
    let (x, y) = (a.open(NONBLOCK, 0).ok()?, b.open(NONBLOCK | NOFOLLOW, 0).ok()?);
    if id(&x.stat().ok()?) != id(s) || id(&y.stat().ok()?) != id(d) { return None; }
    let (mut bx, mut by) = (Buf::new(BLOCK), Buf::new(BLOCK));
    loop {
        match (bx.fill(x.0, BLOCK), by.fill(y.0, BLOCK)) {
            (Ok([]), Ok([])) => return Some(y),
            (Ok(u), Ok(v)) if u == v => {}
            _ => return None,
        }
    }
}
