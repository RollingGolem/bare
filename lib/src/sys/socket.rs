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
