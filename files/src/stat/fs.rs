// Linux statx and statfs, and the mount namespace shared by stat and df.
use alloc::borrow::Cow;
use bare::{prelude::*, rt, sys::{self, Timespec}};

#[repr(C)]
pub struct File {
    pub mask: u32, pub blksize: u32, attrs: u64,
    pub links: u32, pub uid: u32, pub gid: u32, pub mode: u16, spare: u16,
    pub ino: u64, pub size: u64, pub blocks: u64, supported: u64,
    pub atime: Timespec, pub birth: Timespec, pub ctime: Timespec, pub mtime: Timespec,
    pub rdev: [u32; 2], pub dev: [u32; 2], pub mount: u64, extra: [u64; 13],
}
#[repr(C)]
#[derive(Default)]
pub struct Fs {
    pub kind: u64, pub size: u64, pub blocks: u64, pub free: u64, pub avail: u64,
    pub files: u64, pub ffree: u64, pub id: u64, pub name_len: u64, pub unit: u64, flags: u64, reserved: [u64; 4],
}

pub fn statx(path: &[u8], stdin: bool, flags: usize, mask: usize) -> Result<File, i32> {
    let (fd, path, flags) = if stdin { (0, &b"\0"[..], flags | 0x1000) } else { (-100i32, path, flags) };
    let mut s: File = unsafe { core::mem::zeroed() };
    let r = unsafe { rt::call(332, fd as usize, path.as_ptr() as usize, flags, mask, &mut s as *mut _ as usize, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(s) }
}
pub fn statfs(path: &[u8]) -> Result<Fs, i32> {
    let mut s = Fs::default();
    let r = unsafe { rt::call(137, sys::cstr(path).as_ptr() as usize, &mut s as *mut _ as usize, 0, 0, 0, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(s) }
}
/// libselinux ignores a read-only mount, even if the process still has a label.
pub fn selinux() -> bool {
    statfs(b"/sys/fs/selinux").is_ok_and(|s| s.kind == 0xf97cff8c && s.flags & 1 == 0)
        && unsafe { sys::access(c"/etc/selinux/config".as_ptr().cast(), 0) == 0 }
}
pub fn device([a, b]: [u32; 2]) -> u64 {
    let (a, b) = (a as u64, b as u64);
    (a & 0xfff) << 8 | (a & !0xfff) << 32 | (b & 0xff) | (b & !0xff) << 12
}

pub struct Mount<'a> {
    pub id: u64, pub dev: u64, pub root: Cow<'a, [u8]>, pub point: Cow<'a, [u8]>,
    pub kind: &'a [u8], pub source: Cow<'a, [u8]>,
}
fn unescape(s: &[u8]) -> Cow<'_, [u8]> {
    let Some(i) = sys::find_byte(s, b'\\') else { return Cow::Borrowed(s); };
    let mut out = s[..i].to_vec();
    let mut r = &s[i..];
    while !r.is_empty() {
        if let [b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', rest @ ..] = r {
            out.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0')); r = rest;
        } else { out.push(r[0]); r = &r[1..]; }
    }
    Cow::Owned(out)
}
pub fn mounts(data: &[u8]) -> impl Iterator<Item = Mount<'_>> {
    data.split(|&c| c == b'\n').filter_map(|l| {
        let mut words = l.split(|&c| c == b' ');
        let id = core::str::from_utf8(words.next()?).ok()?.parse().ok()?;
        let mut dev = words.nth(1)?.split(|&c| c == b':');
        let mut num = || core::str::from_utf8(dev.next()?).ok()?.parse().ok();
        let dev = device([num()?, num()?]);
        let root = unescape(words.next()?);
        let point = unescape(words.next()?);
        words.find(|w| *w == b"-")?;
        let kind = words.next()?;
        let source = unescape(words.next()?);
        Some(Mount { id, dev, root, point, kind, source })
    })
}

pub fn type_name(kind: u64) -> Option<&'static [u8]> {
    Some(match kind {
        0x2f => b"qnx4", 0x187 => b"autofs", 0x137f => b"minix", 0x138f => b"minix (30 char.)",
        0x1cd1 => b"devpts", 0x2468 => b"minix v2", 0x2478 => b"minix v2 (30 char.)", 0x3434 => b"nilfs",
        0x4d44 => b"msdos", 0x4d5a => b"minix3", 0x517b => b"smb", 0x564c => b"novell", 0x6969 => b"nfs",
        0x72b6 => b"jffs2", 0x9660 => b"isofs", 0x9fa0 => b"proc", 0x9fa1 => b"openprom", 0x9fa2 => b"usbdevfs",
        0xadf5 => b"adfs", 0xadff => b"affs", 0xef53 => b"ext2/ext3", 0xf15f => b"ecryptfs",
        0x27e0eb => b"cgroupfs", 0x414a53 => b"efs", 0xc0ffee => b"hostfs", 0xc36400 => b"ceph",
        0x1021994 => b"tmpfs", 0x1021997 => b"v9fs", 0x12ff7b7 => b"coh", 0x7655821 => b"rdt",
        0x9041934 => b"anon-inode FS", 0xbad1dea => b"futexfs", 0x11307854 => b"inodefs", 0x15013346 => b"udf",
        0x19800202 => b"mqueue", 0x2011bab0 => b"exfat", 0x28cd3d45 => b"cramfs", 0x2fc12fc1 => b"zfs",
        0x3153464a => b"jfs", 0x42494e4d => b"binfmt_misc", 0x43415d53 => b"smackfs", 0x444d4142 => b"dma-buf-fs",
        0x453dcd28 => b"cramfs-wend", 0x454d444d => b"devmem", 0x474d454d => b"guest-memfd",
        0x50494446 => b"pidfs", 0x50495045 => b"pipefs", 0x52654973 => b"reiserfs", 0x5345434d => b"secretmem",
        0x5346414f => b"afs", 0x5346544e => b"ntfs", 0x534f434b => b"sockfs", 0x58465342 => b"xfs",
        0x5a3c69f0 => b"aafs", 0x5a4f4653 => b"zonefs", 0x5dca2df5 => b"sdcardfs", 0x6165676c => b"pstorefs",
        0x62646576 => b"bdevfs", 0x62656570 => b"configfs", 0x62656572 => b"sysfs", 0x63677270 => b"cgroup2fs",
        0x64626720 => b"debugfs", 0x64646178 => b"daxfs", 0x65735543 => b"fusectl", 0x65735546 => b"fuse",
        0x67596969 => b"rpc_pipefs", 0x68191122 => b"qnx6", 0x6b414653 => b"k-afs", 0x6c6f6f70 => b"binderfs",
        0x6e736673 => b"nsfs", 0x73636673 => b"securityfs", 0x73717368 => b"squashfs",
        0x73727279 => b"btrfs_test", 0x73757245 => b"coda", 0x7461636f => b"ocfs2", 0x74726163 => b"tracefs",
        0x794c7630 => b"overlayfs", 0x858458f6 => b"ramfs", 0x9123683e => b"btrfs", 0x958458f6 => b"hugetlbfs",
        0xabba1974 => b"xenfs", 0xca451a4e => b"bcachefs", 0xcafe4a11 => b"bpf_fs", 0xde5e81e4 => b"efivarfs",
        0xe0f5e1e2 => b"erofs", 0xf2f52010 => b"f2fs", 0xf97cff8c => b"selinux", 0xf995e849 => b"hpfs",
        0xfe534d42 => b"smb2", 0xff534d42 => b"cifs",
        _ => return None,
    })
}

/// Btrfs records the volume's device number in mountinfo, but gives each subvolume its own.
impl Mount<'_> {
    pub fn mounted_dev(&self) -> u64 {
        if self.kind == b"btrfs" { sys::do_stat(&self.point, true).map_or(self.dev, |s| s.dev) } else { self.dev }
    }
}

/// Find the first device boundary above an unlisted subvolume.
pub fn boundary(path: &[u8], follow: bool, dev: u64) -> Option<Vec<u8>> {
    let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), 1 << 21 | if follow { 0 } else { 1 << 17 }, 0) }; // O_PATH | O_NOFOLLOW
    if fd < 0 { return None; }
    let mut buf = [0u8; 4096];
    let n = unsafe { rt::call(89, format!("/proc/self/fd/{fd}\0").as_ptr() as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) };
    unsafe { sys::close(fd); }
    if n <= 0 { return None; }
    let mut p = &buf[..n as usize];
    while p != b"/" {
        let up = &p[..rt::memrchr(p, b'/')?.max(1)];
        if sys::do_stat(up, true)?.dev != dev { break; }
        p = up;
    }
    Some(p.to_vec())
}
