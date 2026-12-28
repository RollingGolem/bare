use super::*;

pub const CWD: i32 = -100;
const DIRECTORY: usize = 0o200000;
const TMPFILE: usize = 0o20000000 | DIRECTORY;

fn check(n: isize) -> Result<i32, i32> {
    if n < 0 { Err(-n as i32) } else { Ok(n as i32) }
}
pub fn directory(parent: i32, name: &[u8]) -> Result<Fd, i32> {
    let how = [DIRECTORY | sys::O_CLOEXEC as usize, 0, 4]; // openat2, RESOLVE_NO_SYMLINKS
    let fd = check(unsafe { rt::call(437, parent as usize, sys::cstr(name).as_ptr() as usize, how.as_ptr() as usize, 24, 0, 0) })?;
    Ok(Fd(fd))
}
pub fn mkdir(parent: i32, name: &[u8], mode: usize) -> Result<Fd, i32> {
    check(unsafe { rt::call(258, parent as usize, sys::cstr(name).as_ptr() as usize, mode, 0, 0, 0) })?;
    directory(parent, name)
}
pub fn metadata(file: &Fd, mode: Option<u32>, times: [sys::Timespec; 2]) -> Result<(), i32> {
    if let Some(m) = mode { check(unsafe { rt::call(91, file.0 as usize, m as usize, 0, 0, 0, 0) })?; }
    check(unsafe { rt::call(280, file.0 as usize, 0, times.as_ptr() as usize, 0, 0, 0) })?;
    Ok(())
}
// An unnamed inode stays invisible until all bytes and metadata are in place.
pub fn temporary(dir: i32, mode: usize) -> Result<Fd, i32> {
    let flags = TMPFILE | (sys::O_CLOEXEC | sys::O_WRONLY) as usize;
    check(unsafe { rt::call(257, dir as usize, c".".as_ptr() as usize, flags, mode, 0, 0) }).map(Fd)
}
pub fn publish(file: Fd, dir: i32, name: &[u8]) -> Result<(), i32> {
    check(unsafe { rt::call(265, file.0 as usize, c"".as_ptr() as usize, dir as usize, sys::cstr(name).as_ptr() as usize, 0x1000, 0) })?;
    let fd = file.0;
    core::mem::forget(file);
    if unsafe { sys::close(fd) } < 0 { return Err(sys::errno()); }
    Ok(())
}
