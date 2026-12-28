use super::*;

// A private mirror sees only the bytes already buffered by the producer.
// Never enlarge the caller's pipe: an oversized stream must still be handed off intact.
fn peek() -> Option<(Vec<u8>, bool)> {
    let capacity = unsafe { sys::fcntl(0, 1032, 0) }; // F_GETPIPE_SZ
    if !(1..=1 << 20).contains(&capacity) { return None; }
    let mut p = sys::Pollfd { fd: 0, events: 1, revents: 0 };
    if unsafe { sys::poll(&mut p, 1, -1) } != 1 { return None; }
    if p.revents & 16 == 0 {
        // A full pipe can block its writer. Otherwise allow a short burst to finish.
        let mut buffered = 0i32;
        unsafe { rt::call(16, 0, 0x541b, &mut buffered as *mut i32 as usize, 0, 0, 0); } // FIONREAD
        p.events = 0;
        if buffered < capacity && unsafe { sys::poll(&mut p, 1, 2) } < 0 { return None; }
    }
    let mut pair = [0; 2];
    if unsafe { sys::pipe2(pair.as_mut_ptr(), sys::O_CLOEXEC) } != 0 { return None; }
    let (r, w) = (Fd(pair[0]), Fd(pair[1]));
    if unsafe { sys::fcntl(w.0, 1032, 0) < capacity && sys::fcntl(w.0, 1031, capacity) < capacity } { return None; }
    let n = unsafe { sys::tee(0, w.0, capacity as usize, 2) };
    if n < 0 { return None; }
    drop(w);
    let mut data = vec![0; n as usize];
    if n > 0 && unsafe { sys::read(r.0, data.as_mut_ptr(), data.len()) } != n { return None; }
    Some((data, p.revents & 16 != 0))
}

pub(super) struct Input {
    file: Fd, stat: sys::Stat, stdin: bool, eof: bool,
    start: usize, pub len: usize, base: usize, buf: Vec<u8>,
}
impl Input {
    pub fn open(name: Option<Arg>) -> Option<Self> {
        let stdin = name.is_none();
        let file = if let Some(path) = name { fs::regular(CWD, path, false).ok()? } else { Fd(sys::dup_high(0)) };
        let stat = file.stat().ok()?;
        let mut s = Self { file, stat, stdin, eof: true, start: 0, len: 0, base: 0, buf: Vec::new() };
        match fs::kind(&stat) {
            REG => {
                if stdin { s.start = unsafe { sys::lseek(0, 0, 1) }.try_into().ok()?; }
                s.len = usize::try_from(stat.size).ok()?.checked_sub(s.start)?;
                if s.len == 0 && unsafe { rt::call(17, s.file.0 as usize, &mut 0u8 as *mut _ as usize, 1, s.start, 0, 0) } != 0 { return None; }
            }
            FIFO if stdin && unsafe { sys::fcntl(0, 3, 0) } & 0o4000 == 0 => {
                (s.buf, s.eof) = peek()?;
                s.len = s.buf.len();
            }
            0o020000 if stdin && format::device(stat.rdev) == (1, 3) => {} // /dev/null
            _ => return None,
        }
        Some(s)
    }

    pub fn at(&mut self, pos: usize, n: usize) -> Io<&mut [u8]> {
        if pos + n > self.len { return Err(5); }
        if pos < self.base || pos + n > self.base + self.buf.len() {
            self.buf.resize((self.len - pos).min(n.max(BUFFER)), 0);
            fs::pread(self.file.0, self.start + pos, &mut self.buf)?;
            self.base = pos;
        }
        Ok(&mut self.buf[pos - self.base..pos + n - self.base])
    }
    pub fn load_names(&mut self) -> Option<()> {
        if !self.eof || self.len > 8 << 20 { return None; }
        self.at(0, self.len).ok().map(drop)
    }
    pub fn names(&self) -> &[u8] { &self.buf }
    pub fn same(&self, fd: i32) -> bool {
        sys::do_fstat(fd).is_some_and(|s| fs::kind(&s) == REG && fs::id(&s) == fs::id(&self.stat))
    }
    pub fn ready(&self, size: usize) -> Option<usize> {
        if size > self.len && !self.eof { return None; }
        if fs::kind(&self.stat) == REG {
            let s = self.file.stat().ok()?;
            if (s.size, s.ctime, s.ctimensec) != (self.stat.size, self.stat.ctime, self.stat.ctimensec) { return None; }
        }
        Some(size.min(self.len))
    }
    // Beyond this point errors belong to us. Consume only through GNU's last input block.
    pub fn consume(&self, size: usize) -> Io<()> {
        if !self.stdin || size == 0 { return Ok(()); }
        if fs::kind(&self.stat) == REG {
            if unsafe { sys::lseek(0, (self.start + size) as i64, 0) } < 0 { return Err(sys::errno()); }
        } else {
            let mut buf = [0u8; 8192];
            let mut at = 0;
            while at < size {
                let n = unsafe { sys::read(0, buf.as_mut_ptr(), (size - at).min(buf.len())) };
                if n < 0 && sys::errno() == sys::EINTR { continue; }
                if n <= 0 || buf[..n as usize] != self.buf[at..at + n as usize] { return Err(5); }
                at += n as usize;
            }
        }
        Ok(())
    }

    pub fn copy(&mut self, fd: i32, pos: usize, size: usize, f: &Flags) -> Io<()> {
        let mut n = 0;
        let swap = f.swaps(size);
        if !f.sparse && swap == 0 && size >= BUFFER && fs::kind(&self.stat) == REG { n = fs::send(self.file.0, fd, self.start + pos, size)?; }
        while n < size {
            let b = self.at(pos + n, (size - n).min(BUFFER))?;
            if swap & 1 != 0 { for w in b.as_chunks_mut::<2>().0 { w.swap(0, 1); } }
            if swap & 2 != 0 { for w in b.as_chunks_mut::<4>().0 { w.rotate_left(2); } }
            n += b.len();
            write_data(fd, b, f.sparse, n == size)?;
        }
        Ok(())
    }
    pub fn checksum(&mut self, pos: usize, size: usize) -> Option<u32> {
        let mut sum = 0u32;
        for i in (0..size).step_by(BUFFER) {
            sum = sum.wrapping_add(byte_sum(self.at(pos + i, BUFFER.min(size - i)).ok()?));
        }
        Some(sum)
    }
}

// GNU skips whole zero sectors and writes the last byte to extend a trailing hole.
pub(super) fn write_data(fd: i32, mut data: &[u8], sparse: bool, last: bool) -> Io<()> {
    while sparse && data.len() >= 512 {
        let hole = data[..512] == [0; 512];
        let mut n = 512;
        while n + 512 <= data.len() && (data[n..n + 512] == [0; 512]) == hole { n += 512; }
        if hole {
            n -= usize::from(last && n == data.len());
            if unsafe { sys::lseek(fd, n as i64, 1) } < 0 { return Err(sys::errno()); }
        } else { sys::write_all(fd, &data[..n])?; }
        data = &data[n..];
    }
    sys::write_all(fd, data)
}
