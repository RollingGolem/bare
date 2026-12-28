use super::*;

pub struct File {
    path: Vec<u8>, encoded: Vec<u8>, range: (Option<u64>, Option<u64>),
}

fn range(value: &[u8]) -> Option<(Option<u64>, Option<u64>)> {
    let mut parts = value.split(|&c| c == b'-');
    let value = |p: &[u8]| if p.is_empty() { Some(None) } else { Some(Some(number(p).filter(|n| *n <= i64::MAX as u64)?)) };
    let first = value(parts.next()?)?;
    let last = value(parts.next().unwrap_or_default())?;
    if first.is_none() && last.is_none() || parts.next().is_some() { return None; }
    Some((first, last))
}

impl File {
    pub fn prepare(path: &[u8], opt: &Options) -> Option<Self> {
        let mut encoded = path.to_vec();
        let mut path = Vec::with_capacity(encoded.len());
        let mut bytes = encoded.iter_mut();
        while let Some(&mut c) = bytes.next() {
            path.push(if c == b'%' {
                let mut hex = || {
                    let b = bytes.next()?;
                    b.make_ascii_uppercase();
                    (*b as char).to_digit(16).map(|d| d as u8)
                };
                let byte = hex()? << 4 | hex()?;
                if byte == 0 { return None; }
                byte
            } else { c });
        }
        let range = if opt.head || opt.range.is_none() { (Some(0), None) } else { range(opt.range?)? };
        let st = sys::do_stat(&path, true);
        if st.is_some_and(|s| !matches!(s.mode & sys::S_IFMT, sys::S_IFREG | sys::S_IFDIR) && path != b"/dev/null")
            || !destinations(opt, st.as_ref()) { return None; }
        Some(Self { path, encoded, range })
    }
    fn offsets(&self, size: u64, directory: bool) -> Result<(u64, u64)> {
        let bad = || (33, b"Requested range was not delivered by the server".to_vec());
        let resume = || (36, b"failed to resume file:// transfer".to_vec());
        match self.range {
            (None, Some(0)) => Err(bad()),
            (None, Some(n)) => {
                if directory { return Err(resume()); }
                // libcurl treats a computed resume offset of -1 as zero.
                if n == size + 1 { return Ok((0, n)); }
                Ok((size.checked_sub(n).ok_or_else(|| (36, b"Could not resume download".to_vec()))?, n))
            }
            (Some(first), last) => {
                if last.is_some_and(|n| n < first) { return Err(bad()); }
                if first > size || directory && first != 0 { return Err(resume()); }
                Ok((first, last.map_or(u64::MAX, |n| n + 1 - first)))
            }
            _ => unreachable!(),
        }
    }
    pub fn run(self, tx: &mut Transfer) -> Result {
        let missing = || (37, [b"Could not open file ".as_slice(), &self.encoded].concat());
        let input = open(&self.path, sys::O_RDONLY).ok_or_else(missing)?;
        let s = sys::do_fstat(input.0).ok_or_else(missing)?;
        let dir = s.mode & sys::S_IFMT == sys::S_IFDIR;
        let size = s.size.max(0) as u64;
        tx.info.first = monotonic_ns();
        if tx.opt.include || tx.opt.head || tx.dump.is_some() {
            if !dir {
                tx.info.headers = 1;
                tx.header(format!("Content-Length: {size}\r\n").as_bytes())?;
                tx.info.headers += 1;
                tx.header(b"Accept-ranges: bytes\r\n")?;
            }
            tx.info.headers += 1;
            bare::time::set_tz(Some(b"UTC0".to_vec()));
            let mut date = b"Last-Modified: ".to_vec();
            bare::time::strftime(b"%a, %d %b %Y %H:%M:%S GMT\r\n", &bare::time::local(s.mtime), false, &mut date);
            tx.header(&date)?;
            tx.header(b"\r\n")?;
        } else { tx.info.headers = if dir { 1 } else { 3 }; }
        if tx.opt.head { return Ok(()); }
        let (start, mut count) = self.offsets(size, dir)?;
        if start != 0 && sys::lseek(input.0, start as i64, 0) < 0 {
            return Err((36, b"Could not resume download".to_vec()));
        }
        if dir { return directory(input.0, tx, count); }
        // sendfile can transfer regular files without a userspace copy. A proc
        // file may have a zero size and still produce data on read.
        if size >= 131072 && tx.opt.timeout == 0 && count >= 131072 {
            if let Some(fd) = tx.destination() {
                while count != 0 {
                    let n = unsafe { rt::call(40, fd as usize, input.0 as usize, 0, count.min(0x7ffff000) as usize, 0, 0) };
                    if n < 0 { break; }
                    if n == 0 { return Ok(()); }
                    count -= n as u64;
                    tx.info.downloaded += n as u64;
                }
            }
        }
        let mut buf = vec![0; 128 << 10];
        while count != 0 {
            let want = buf.len().min(count as usize);
            let n = sys::read(input.0, &mut buf[..want]);
            if n < 0 {
                if sys::errno() == sys::EINTR { continue; }
                return Err((26, b"Failed to read file".to_vec()));
            }
            if n == 0 { break; }
            tx.data(&buf[..n as usize])?;
            count -= n as u64;
            if tx.opt.timeout != 0 && tx.info.elapsed() >= tx.opt.timeout { return Err(tx.info.timeout(Some(size))); }
        }
        Ok(())
    }
}

fn directory(fd: i32, tx: &mut Transfer, mut count: u64) -> Result {
    let entries = sys::list(fd).map_err(|_| (37, b"Could not read directory".to_vec()))?;
    let mut buf = Vec::with_capacity(16384);
    for (_, _, name) in sys::entries(&entries) {
        if name[0] == b'.' { continue; }
        let n = name.len().min(count as usize);
        buf.extend(&name[..n]);
        if n == name.len() { *buf.last_mut().unwrap() = b'\n'; }
        count -= n as u64;
        if count == 0 { break; }
        if buf.len() >= 16 << 10 { tx.data(&buf)?; buf.clear(); }
    }
    tx.data(&buf)
}
