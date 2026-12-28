//! Linux file attributes. O_PATH needs the pinned inode's procfs name on EBADF.
use super::*;

fn proc_fd(fd: i32) -> Vec<u8> { format!("/proc/self/fd/{fd}\0").into_bytes() }

/// An empty key lists names. An empty buffer queries the required length.
pub fn get(fd: i32, key: &[u8], buf: &mut [u8]) -> Io<usize> {
    let (p, n) = (buf.as_mut_ptr() as usize, buf.len());
    if key.is_empty() {
        let r = unsafe { rt::call(196, fd as usize, p, n, 0, 0, 0) };
        if r != -9 { return check(r); }
        return check(unsafe { rt::call(194, proc_fd(fd).as_ptr() as usize, p, n, 0, 0, 0) });
    }
    let name = terminated(key);
    let r = unsafe { rt::call(193, fd as usize, name.as_ptr() as usize, p, n, 0, 0) };
    if r == -9 { check(sys::getxattr(&proc_fd(fd), true, &name, buf)) } else { check(r) }
}

fn read(buf: &mut Vec<u8>, get: impl Fn(&mut [u8]) -> Io<usize>) -> Io<()> {
    let mut size = buf.capacity().clamp(256, 65536);
    loop {
        buf.resize(size, 0);
        match get(buf) {
            Ok(n) if n <= size => { buf.truncate(n); return Ok(()); }
            Err(34) if size < 65536 => size = 65536,
            r => { buf.clear(); return Err(r.err().unwrap_or(34)); }
        }
    }
}
pub fn load(fd: i32, key: &[u8], out: &mut Vec<u8>) -> Io<()> {
    read(out, |b| get(fd, key, b))
}
pub fn nofollow(dir: i32, path: &[u8], key: &[u8], out: &mut Vec<u8>) -> Io<()> {
    let (path, key) = (terminated(path), terminated(key));
    read(out, |b| {
        // xattr_args contains a u64 address, a u32 size and zero flags.
        let args = [b.as_mut_ptr() as u64, b.len() as u64];
        check(unsafe { rt::call(464, dir as usize, path.as_ptr() as usize, 0x100, key.as_ptr() as usize, args.as_ptr() as usize, 16) })
    })
}

pub fn set(fd: &Fd, key: &[u8], value: &[u8]) -> Io<()> {
    let name = terminated(key);
    let (k, p, n) = (name.as_ptr() as usize, value.as_ptr() as usize, value.len());
    let r = unsafe { rt::call(190, fd.0 as usize, k, p, n, 0, 0) };
    if r != -9 { return check(r).map(drop); }
    check(unsafe { rt::call(188, proc_fd(fd.0).as_ptr() as usize, k, p, n, 0, 0) }).map(drop)
}
pub fn remove(fd: &Fd, key: &[u8]) -> Io<()> {
    let name = terminated(key);
    let k = name.as_ptr() as usize;
    let r = unsafe { rt::call(199, fd.0 as usize, k, 0, 0, 0, 0) };
    if r != -9 { return check(r).map(drop); }
    check(unsafe { rt::call(197, proc_fd(fd.0).as_ptr() as usize, k, 0, 0, 0, 0) }).map(drop)
}

/// FS_IOC_GETFLAGS and FS_IOC_FSGETXATTR, including project ID.
pub fn flags(fd: i32) -> Io<(u64, [u32; 7])> {
    let mut flags = 0u64;
    let mut x = [0; 7];
    check(unsafe { rt::call(16, fd as usize, 0x80086601, &mut flags as *mut _ as usize, 0, 0, 0) })?;
    check(unsafe { rt::call(16, fd as usize, 0x801c581f, x.as_mut_ptr() as usize, 0, 0, 0) })?;
    Ok((flags, x))
}
