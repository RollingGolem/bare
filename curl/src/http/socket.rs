use super::*;

fn wait(fd: i32, events: i16, until: i64) -> bool {
    let mut poll = sys::Pollfd { fd, events, revents: 0 };
    loop {
        let left = until - monotonic_ns();
        if left <= 0 { return false; }
        let ms = if until == i64::MAX { -1 } else { ((left + 999_999) / 1_000_000).min(i32::MAX as i64) as i32 };
        let r = unsafe { sys::poll(&mut poll, 1, ms) };
        if r >= 0 || sys::errno() != sys::EINTR { return r > 0; }
    }
}

pub fn connect(addr: &[u8], until: i64) -> Option<Fd> {
    unsafe {
        let fd = rt::call(41, addr[0] as usize, 1 | 0o4000 | sys::O_CLOEXEC as usize, 0, 0, 0, 0);
        if fd < 0 { return None; }
        let sock = Fd(fd as i32);
        let fd = fd as usize;
        match rt::call(42, fd, addr.as_ptr() as usize, addr.len(), 0, 0, 0) {
            0 => (),
            -115 | -4 if wait(sock.0, 4, until) => {
                let (mut err, mut size) = (0i32, 4u32);
                if rt::call(55, fd, 1, 4, &mut err as *mut _ as usize, &mut size as *mut _ as usize, 0) != 0 || err != 0 { return None; }
            }
            _ => return None,
        }
        Some(sock)
    }
}

pub struct Socket {
    fd: Fd, deadline: i64, buf: Vec<u8>, off: usize, end: usize, eof: bool,
}
impl Socket {
    pub fn new(fd: Fd, deadline: i64) -> Self {
        Self { fd, deadline, buf: vec![0; 16384], off: 0, end: 0, eof: false }
    }
    pub fn send(&self, mut data: &[u8], info: &Info) -> Result {
        while !data.is_empty() {
            let n = unsafe { sys::write(self.fd.0, data.as_ptr(), data.len()) };
            if n > 0 { data = &data[n as usize..]; continue; }
            match sys::errno() {
                sys::EINTR => (),
                11 => if !wait(self.fd.0, 4, self.deadline) { return Err(info.timeout(None)); },
                e => return Err((55, [b"Send failure: ".as_slice(), &sys::strerr(e)].concat())),
            }
        }
        Ok(())
    }
    fn fill(&mut self, info: &mut Info, total: Option<u64>) -> Result<bool> {
        if self.off < self.end { return Ok(true); }
        if self.eof { return Ok(false); }
        loop {
            if self.deadline != i64::MAX && monotonic_ns() >= self.deadline { return Err(info.timeout(total)); }
            let n = unsafe { sys::read(self.fd.0, self.buf.as_mut_ptr(), self.buf.len()) };
            if n == 0 { self.eof = true; return Ok(false); }
            if n > 0 {
                if info.first == 0 { info.first = monotonic_ns(); }
                self.off = 0;
                self.end = n as usize;
                return Ok(true);
            }
            match sys::errno() {
                sys::EINTR => (),
                11 => if !wait(self.fd.0, 1, self.deadline) { return Err(info.timeout(total)); },
                e => return Err((56, [b"Recv failure: ".as_slice(), &sys::strerr(e)].concat())),
            }
        }
    }
    pub fn line(&mut self, line: &mut Vec<u8>, info: &mut Info) -> Result<bool> {
        line.clear();
        while self.fill(info, None)? {
            let b = &self.buf[self.off..self.end];
            let lf = sys::find_byte(b, b'\n');
            let n = lf.map_or(b.len(), |i| i + 1);
            if line.len() + n > 102400 { return Err((100, b"A value or data field grew larger than allowed".to_vec())); }
            line.extend(&b[..n]);
            self.off += n;
            if lf.is_some() { return Ok(true); }
        }
        Ok(false)
    }
    pub fn body(&mut self, tx: &mut Transfer, mut count: u64, total: Option<u64>) -> Result<u64> {
        while count > 0 && self.fill(&mut tx.info, total)? {
            let n = (self.end - self.off).min(count as usize);
            tx.data(&self.buf[self.off..self.off+n])?;
            self.off += n;
            count -= n as u64;
        }
        Ok(count)
    }
}
