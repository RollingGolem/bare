//! Socket calls borrow complete buffers. No kernel pointer outlives a call.
use crate::{fs::{check, Fd, Io}, rt::call, sys::O_CLOEXEC};

pub fn open(family: u8, kind: i32, protocol: i32) -> Io<i32> {
    check(unsafe { call(41, family as usize, (kind | O_CLOEXEC) as usize, protocol as usize, 0, 0, 0) }).map(|n| n as i32)
}

pub fn connect(fd: i32, addr: &[u8]) -> Io<()> {
    check(unsafe { call(42, fd as usize, addr.as_ptr() as usize, addr.len(), 0, 0, 0) }).map(drop)
}

fn get<const N: usize>(fd: i32, option: usize) -> Io<[u32; N]> {
    let mut data = [0; N];
    let mut size = size_of_val(&data) as u32;
    check(unsafe { call(55, fd as usize, 1, option, data.as_mut_ptr() as usize, &mut size as *mut _ as usize, 0) })?;
    if size as usize != size_of_val(&data) { return Err(5); }
    Ok(data)
}
pub fn connected(fd: i32) -> Io<()> {
    match get(fd, 4)? { [0] => Ok(()), [e] => Err(e as i32) } // SO_ERROR
}
pub fn peer_uid(fd: i32) -> Io<u32> { Ok(get::<3>(fd, 17)?[1]) } // SO_PEERCRED

pub fn buffer_sizes(fd: i32, send: i32, recv: i32) -> Io<()> {
    for (key, bytes) in [(7, send), (8, recv)] {
        check(unsafe { call(54, fd as usize, 1, key, &bytes as *const _ as usize, 4, 0) })?;
    }
    Ok(())
}

pub fn send(fd: i32, data: &[u8]) -> isize {
    unsafe { crate::rt::ret(call(44, fd as usize, data.as_ptr() as usize, data.len(), 0x4000, 0, 0)) } // MSG_NOSIGNAL
}

pub fn request(fd: i32, words: &[u32]) -> Io<()> {
    let len = size_of_val(words);
    let n = check(unsafe { call(44, fd as usize, words.as_ptr() as usize, len, 0, 0, 0) })?;
    if n == len { Ok(()) } else { Err(5) }
}
/// Require a complete netlink datagram from the kernel, even with MSG_TRUNC.
pub fn reply(fd: i32, buf: &mut [u8], nonblock: bool) -> Io<&[u8]> {
    let mut sender = [0u32; 3];
    let mut size = 12u32;
    let flags = if nonblock { 0x60 } else { 0x20 };
    let n = check(unsafe { call(45, fd as usize, buf.as_mut_ptr() as usize, buf.len(), flags,
        sender.as_mut_ptr() as usize, &mut size as *mut _ as usize) })?;
    if n < 16 || n > buf.len() || size != 12 || sender[0] as u16 != 16 || sender[1] != 0 { return Err(5); }
    Ok(&buf[..n])
}

pub fn interface(mut req: [u8; 40], by_index: bool) -> Io<[u8; 40]> {
    let fd = Fd(open(2, 2, 0)?);
    // SIOCGIFNAME and SIOCGIFINDEX both take a single struct ifreq.
    let command = if by_index { 0x8910 } else { 0x8933 };
    check(unsafe { call(16, fd.0 as usize, command, req.as_mut_ptr() as usize, 0, 0, 0) })?;
    Ok(req)
}

#[repr(C)]
struct Message { name: usize, name_len: usize, parts: usize, count: usize, control: usize, control_len: usize, flags: usize }
/// Send bytes on a Unix socket, with at most one descriptor.
pub fn send_with(fd: i32, data: &[u8], pass: Option<i32>) -> Io<usize> {
    let part = [data.as_ptr() as usize, data.len()];
    let control = [20usize, 1 | 1 << 32, pass.unwrap_or(0) as usize]; // SOL_SOCKET, SCM_RIGHTS
    let m = Message { name: 0, name_len: 0, parts: part.as_ptr() as usize, count: 1,
        control: control.as_ptr() as usize, control_len: if pass.is_some() { 24 } else { 0 }, flags: 0 };
    check(unsafe { call(46, fd as usize, &m as *const _ as usize, 0x4000, 0, 0, 0) }) // MSG_NOSIGNAL
}
/// Read without waiting. Descriptors that came along are added to `fds`.
pub fn receive_with(fd: i32, buf: &mut [u8], fds: &mut alloc::vec::Vec<Fd>) -> Io<usize> {
    let part = [buf.as_mut_ptr() as usize, buf.len()];
    let mut control = [0usize; 32];
    let mut m = Message { name: 0, name_len: 0, parts: part.as_ptr() as usize, count: 1,
        control: control.as_mut_ptr() as usize, control_len: size_of_val(&control), flags: 0 };
    let n = check(unsafe { call(47, fd as usize, &mut m as *mut _ as usize, 0x40000040, 0, 0, 0) })?; // MSG_DONTWAIT, CMSG_CLOEXEC
    let mut at = 0;
    while at * 8 + 16 <= m.control_len {
        let len = control[at];
        if len < 16 || at * 8 + len > m.control_len { break; }
        if control[at + 1] == 1 | 1 << 32 {
            fds.extend((0..(len - 16) / 4).map(|i| Fd((control[at + 2 + i / 2] >> (i % 2 * 32)) as u32 as i32)));
        }
        at += len.div_ceil(8);
    }
    Ok(n)
}
/// Memory shared with whoever holds the descriptor.
pub struct Shared(*mut u32, usize);
impl Shared {
    pub fn map(fd: i32, words: usize) -> Io<Self> {
        check(unsafe { call(9, 0, words * 4, 3, 1, fd as usize, 0) }).map(|p| Self(p as *mut u32, words))
    }
    /// The other side only reads, so at worst it sees a half-drawn picture.
    pub fn words(&mut self) -> &mut [u32] { unsafe { core::slice::from_raw_parts_mut(self.0, self.1) } }
}
impl Drop for Shared { fn drop(&mut self) { unsafe { call(11, self.0 as usize, self.1 * 4, 0, 0, 0, 0); } } }
