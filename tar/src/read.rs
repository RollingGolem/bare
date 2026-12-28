// Positioned reads leave the archive offset alone until every member has passed inspection.
use super::*;
use extract::{Plan, Capture};

enum Source { Plain, Gzip, Cached(Vec<u8>), Zstd(Box<zstd::Decoder>) }
pub struct Archive {
    fd: Fd, base: usize, len: usize,
    at: usize, buf: Vec<u8>, source: Source,
}
impl Archive {
    pub fn window(&mut self, pos: usize, n: usize) -> Option<&[u8]> {
        let end = pos.checked_add(n)?;
        if end > self.len || n > BUFFER { return None; }
        if pos < self.at || end > self.at + self.buf.len() {
            let count = (self.len - pos).min(BUFFER);
            self.buf.resize(count, 0);
            pread(self.fd.0, self.base + pos, &mut self.buf).ok()?;
            self.at = pos;
        }
        Some(&self.buf[pos - self.at..])
    }
    pub fn trailer(&mut self) -> Option<[u8; 8]> {
        let pos = self.len.checked_sub(8)?;
        if self.len <= BUFFER { return self.window(pos, 8)?.try_into().ok(); }
        let mut tail = [0; 8];
        pread(self.fd.0, self.base + pos, &mut tail).ok()?;
        Some(tail)
    }
    fn bytes(&mut self, pos: usize, n: usize) -> Option<&[u8]> {
        self.window(pos, n)?.get(..n)
    }
    fn copy(&mut self, mut pos: usize, mut len: usize, out: i32) -> Io<()> {
        if len >= BUFFER / 2 {
            let n = send(self.fd.0, out, self.base + pos, len)?;
            pos += n;
            len -= n;
        }
        while len > 0 {
            let n = len.min(BUFFER);
            sys::write_all(out, self.bytes(pos, n).ok_or(5)?)?;
            pos += n;
            len -= n;
        }
        Ok(())
    }
    pub fn deliver(&mut self, mut emit: impl FnMut(Payload) -> bool) -> bool {
        match &mut self.source {
            Source::Cached(bytes) => emit(Payload::Chunk(0, bytes)),
            Source::Gzip => gzip::decode(self, self.len, |base, b| emit(Payload::Chunk(base, b)).then_some(())).is_some(),
            Source::Zstd(z) => z.decode(self.fd.0, |base, b| emit(Payload::Chunk(base, b)).then_some(())).is_some(),
            Source::Plain => emit(Payload::Archive(self)),
        }
    }
}

pub enum Payload<'a> { Archive(&'a mut Archive), Chunk(usize, &'a [u8]) }
impl Payload<'_> {
    pub fn copy(&mut self, pos: usize, size: usize, out: i32) -> Io<usize> {
        if size == 0 { return Ok(0); }
        match self {
            Self::Archive(a) => { a.copy(pos, size, out)?; Ok(size) }
            Self::Chunk(base, bytes) => {
                let off = pos.checked_sub(*base).ok_or(5)?;
                let n = size.min(bytes.len().saturating_sub(off));
                if n != 0 { sys::write_all(out, &bytes[off..off + n])?; }
                Ok(n)
            }
        }
    }
}

#[derive(Default)]
enum Need { #[default] Header, Extra(u8, usize), SecondZero, Done }
#[derive(Default)]
struct Scan { pos: usize, need: Need, extra: Extra, pending: u8 }

impl Scan {
    fn want(&self) -> Option<usize> {
        match self.need { Need::Extra(_, n) => Some(n), Need::Done => None, _ => Some(BLOCK) }
    }
    fn accept(&mut self, f: &mut Flags, plan: &mut Plan, bytes: &[u8]) -> Option<()> {
        self.pos = self.pos.checked_add(padded(bytes.len()))?;
        if let Need::Extra(kind, _) = self.need {
            self.extra.read(kind, bytes)?;
            self.need = Need::Header;
            return Some(());
        }
        let b: &[u8; BLOCK] = bytes.try_into().ok()?;
        if b == &[0; BLOCK] {
            if self.pending > 0 { return None; }
            self.need = if matches!(self.need, Need::SecondZero) { Need::Done } else { Need::SecondZero };
            return Some(());
        }
        let magic = &b[257..265];
        if !matches!(self.need, Need::Header) || magic != GNU_MAGIC && magic != USTAR_MAGIC
            || number(&b[148..156])? != checksum(b) as i64 { return None; }
        let raw = usize::try_from(number(&b[124..136])?).ok()?;
        if let typ @ (b'K' | b'L' | b'x' | b'g') = b[156] {
            if raw == 0 || raw > 65536 || self.pending == 4 { return None; }
            self.pending += 1;
            self.need = Need::Extra(typ, raw);
            return Some(());
        }
        let h = self.extra.entry(b, raw)?;
        let unsafe_name = |s: &[u8]| s.starts_with(b"/") || s.split(|&c| c == b'/').any(|p| p == b"..");
        if unsafe_name(h.name) || h.kind == b'1' && unsafe_name(h.link) { return None; }
        if f.selected(trim(h.name)) { plan.add(f, &h, self.pos)?; }
        self.pos = self.pos.checked_add(padded(h.size))?;
        self.extra = Extra::default();
        self.pending = 0;
        Some(())
    }
    fn compressed(&mut self, a: &mut Archive, f: &mut Flags, plan: &mut Plan, mut z: Option<Box<zstd::Decoder>>) -> Option<()> {
        let mut capture = Capture::default();
        let mut carry = Vec::new();
        let retained = z.as_ref().is_some_and(|d| d.retained());
        let mut feed = |base: usize, chunk: &[u8]| {
            // A header or long name can straddle compressed blocks.
            while let Some(n) = self.want() {
                let off = (self.pos + carry.len()).checked_sub(base)?;
                if off >= chunk.len() { break; }
                let part = &chunk[off..];
                if carry.is_empty() && part.len() >= n { self.accept(f, plan, &part[..n])?; }
                else {
                    carry.extend_from_slice(&part[..part.len().min(n - carry.len())]);
                    if carry.len() < n { break; }
                    self.accept(f, plan, &carry)?;
                    carry.clear();
                }
            }
            if f.op == b'x' && !retained { capture.collect(plan, base, chunk); }
            Some(())
        };
        if let Some(ref mut d) = z { d.decode(a.fd.0, &mut feed)?; }
        else { gzip::decode(a, a.len, &mut feed)?; }
        if self.want().is_some() { return None; }
        if f.op == b'x' {
            a.source = if retained { Source::Cached(z?.into_bytes()?) }
                else if let Some(b) = capture.finish(plan) { Source::Cached(b) }
                else { z.map_or(Source::Gzip, Source::Zstd) };
        }
        Some(())
    }
}

pub fn run(f: &mut Flags) -> Option<i32> {
    let stdin = f.archive == b"-";
    let mut pipe = None;
    let (fd, base) = if stdin {
        match kind(&sys::do_fstat(0)?) {
            REG => (Fd(sys::dup_high(0)), usize::try_from(unsafe { sys::lseek(0, 0, 1) }).ok()?),
            sys::S_IFIFO => {
                // Give all three archive readers the same positioned view without draining stdin.
                let bytes = peek_closed_stdin()?;
                let fd = Fd(unsafe { sys::memfd_create(c"tar".as_ptr().cast(), 9) }); // CLOEXEC | NOEXEC_SEAL
                if fd.0 < 3 { return None; }
                sys::write_all(fd.0, &bytes).ok()?;
                pipe = Some(bytes);
                (fd, 0)
            }
            _ => return None,
        }
    } else {
        match regular(CWD, f.archive, false) {
            Ok(fd) => (fd, 0),
            Err(e @ (2 | 13 | 20)) if f.input.is_none() => return Some(fatal(f, b"Cannot open", e)),
            Err(_) => return None,
        }
    };
    let before = fd.stat().ok()?;
    if kind(&before) != REG || id(&before) == id(&sys::do_fstat(1)?) { return None; }
    let len = usize::try_from(before.size).ok()?.checked_sub(base)?;
    let mut a = Archive { fd, base, len, at: 0, buf: Vec::new(), source: Source::Plain };
    let mut plan = Plan::default();
    let mut scan = Scan::default();
    let header = a.bytes(0, len.min(18))?;
    if f.zstd || !f.gzip && !stdin && header.starts_with(zstd::MAGIC) {
        let cache = if f.op == b'x' && f.whole() { 32 << 20 } else { 0 };
        let z = zstd::Decoder::new(base, len, header, cache)?;
        scan.compressed(&mut a, f, &mut plan, Some(z))?;
    } else if f.gzip || !stdin && header.starts_with(gzip::MAGIC) {
        scan.compressed(&mut a, f, &mut plan, None)?;
    }
    while let Some(n) = scan.want() { scan.accept(f, &mut plan, a.bytes(scan.pos, n)?)?; }
    let root = root(&f.dirs).ok()?;
    if f.op == b'x' && !f.stdout { plan.check(f, &root)?; }
    let after = a.fd.stat().ok()?;
    if (before.size, before.ctime, before.ctimensec) != (after.size, after.ctime, after.ctimensec) { return None; }

    if let Some(input) = f.input {
        if let Err(e) = input.commit_stdin()? { return Some(fatal(f, b"Cannot read", e)); }
    } else if stdin {
        let stop = base + if f.zstd || f.gzip { len } else { len.min(scan.pos.next_multiple_of(f.record)) };
        if let Some(bytes) = pipe {
            if let Err(e) = consume_stdin(&bytes[..stop]) { return Some(fatal(f, b"Cannot read", e)); }
        } else if unsafe { sys::lseek(0, stop as i64, 0) } < 0 { return None; }
    }
    let ok = plan.run(f, &root, &mut a);
    Some(if !ok && f.op == b't' { 2 } else if f.missing() || !ok { failure() } else { 0 })
}
