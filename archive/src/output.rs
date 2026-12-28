use super::*;
pub use bare::fs::CWD;

pub fn directory(parent: i32, name: &[u8]) -> fs::Io<Fd> {
    fs::open2(parent, name, fs::DIRECTORY as u64, 0, 4) // RESOLVE_NO_SYMLINKS
}
pub fn mkdir(parent: &Fd, name: &[u8], mode: u32) -> fs::Io<Fd> {
    parent.mkdir(name, mode)?;
    directory(parent.0, name)
}
pub fn metadata(file: &Fd, mode: Option<u32>, [a, m]: [sys::Timespec; 2]) -> fs::Io<()> {
    if let Some(bits) = mode { file.chmod(bits)?; }
    file.set_times([a.sec, a.nsec, m.sec, m.nsec])
}
// An unnamed inode stays invisible until all bytes and metadata are in place.
pub fn temporary(dir: &Fd, mode: u32) -> fs::Io<Fd> {
    fs::open(dir.0, b".", 0o20000000 | fs::DIRECTORY | sys::O_WRONLY, mode)
}
pub fn publish(file: Fd, dir: &Fd, name: &[u8]) -> fs::Io<()> {
    file.link(dir, name)?;
    file.finish()
}
