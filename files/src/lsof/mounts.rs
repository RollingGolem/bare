use super::*;
use bare::{fs::Fd, proc};

pub(super) fn run<F: FnOnce() -> i32>(mounts: &[fs::Mount], prepare: impl FnOnce(u32) -> Option<F>) -> Option<i32> {
    let mut guard = false;
    for m in mounts {
        if !m.point.starts_with(b"/") || m.point.contains(&0) { return None; }
        match m.kind {
            b"autofs" if m.point.as_ref() == b"/proc/sys/fs/binfmt_misc" => guard = true,
            b"fuse.portal" | b"fuse.gvfsd-fuse" => guard = true,
            name if name.starts_with(b"fuse.") && name.ends_with(b".AppImage") => guard = true,
            b"proc" | b"sysfs" | b"tmpfs" | b"devtmpfs" | b"devpts" | b"mqueue" | b"hugetlbfs" | b"ramfs" |
            b"btrfs" | b"xfs" | b"ext2" | b"ext3" | b"ext4" | b"overlay" | b"squashfs" | b"erofs" | b"zfs" |
            b"vfat" | b"exfat" | b"ntfs3" | b"iso9660" | b"udf" | b"f2fs" | b"bcachefs" | b"rootfs" |
            b"selinuxfs" | b"securityfs" | b"pstore" | b"efivarfs" | b"binfmt_misc" | b"rpc_pipefs" | b"fusectl" |
            b"bpf" | b"cgroup" | b"cgroup2" | b"debugfs" | b"tracefs" | b"configfs" | b"nsfs" => (),
            _ => return None,
        }
    }
    if !guard { return Some(prepare(0)?()); }

    // Even a desktop FUSE daemon can stall. Cover the mount checks and every
    // subsequent lookup, but never time out a writer waiting on its consumer.
    let token = Fd(unsafe { rt::call(290, 1, 0x80800, 0, 0, 0, 0) } as i32); // eventfd2, nonblocking
    if token.0 < 3 { return None; }
    let claim = || crate::read(token.0, [0; 8].as_mut_ptr(), 8) == 8;
    let parent = unsafe { sys::getpid() };
    let mut fd = -1i32;
    // CLONE_PIDFD, no exit signal so SIG_IGN for SIGCHLD can't discard the status.
    let pid = unsafe { rt::call(56, 0x1000, 0, &mut fd as *mut _ as usize, 0, 0, 0) } as i32;
    if pid < 0 { return None; }
    if pid == 0 {
        // PR_SET_PDEATHSIG also stops a blocked worker when the caller cancels.
        if unsafe { rt::call(157, 1, 9, 0, 0, 0, 0) < 0 || sys::getppid() != parent } { cli::exit(125); }
        let Some(print) = prepare(unsafe { sys::getpid() as u32 }) else { cli::exit(125) };
        if !claim() { cli::exit(125); }
        cli::exit(print());
    }
    let child = Fd(fd);
    let mut p = sys::Pollfd { fd, events: 1, revents: 0 };
    let done = unsafe { sys::poll(&mut p, 1, 2000) } > 0;
    // Exactly one side can claim the output, even on a timeout race.
    let fallback = claim();
    if fallback && !done {
        let _ = proc::send_pidfd(&child, 9, None);
        if unsafe { sys::poll(&mut p, 1, 20) } <= 0 { return None; }
    }
    let mut status = 0;
    loop {
        let id = unsafe { sys::waitpid(pid, &mut status, 0x40000000) }; // __WALL
        if id == pid { return (!fallback).then(|| proc::exit_status(status)); }
        if sys::errno() != sys::EINTR { return (!fallback).then_some(1); }
    }
}
