use super::*;
use core::cell::Cell;

fn dos(t: i64) -> i64 {
    let d = time::local((t + 1) & !1);
    if d.year < 80 { return 0x00210000; }
    ((d.year - 80) as i64) << 25 | ((d.mon + 1) << 21 | d.mday << 16 | d.hour << 11 | d.min << 5 | d.sec / 2) as i64
}

fn extra(out: &mut Vec<u8>, st: &sys::Stat, local: bool) {
    out.extend([b'U', b'T', if local { 9 } else { 5 }, 0, 3]);
    out.extend((st.mtime as u32).to_le_bytes());
    if local { out.extend((st.atime as u32).to_le_bytes()); }
    out.extend(b"ux\x0b\0\x01\x04");
    out.extend(st.uid.to_le_bytes());
    out.push(4);
    out.extend(st.gid.to_le_bytes());
}

fn savings(size: usize, packed: usize) -> i64 {
    let size = size as i64;
    ((size - packed as i64) * 200 + size).checked_div(2 * size).unwrap_or(0)
}

struct Output {
    fd: i32, start: usize, buf: Vec<u8>, central: Vec<u8>, messages: Vec<u8>,
    files: u16, size: usize, packed: usize, latest: i64,
}
impl Output {
    fn pos(&self) -> usize { self.start + self.buf.len() }
    fn flush(&mut self) -> Io<()> {
        sys::write_all(self.fd, &self.buf)?;
        self.start += self.buf.len();
        self.buf.clear();
        Ok(())
    }
    fn put(&mut self, data: &[u8]) -> Io<()> {
        if data.len() >= 64 << 10 {
            self.flush()?;
            sys::write_all(self.fd, data)?;
            self.start += data.len();
        } else {
            if self.buf.len() + data.len() > 128 << 10 { self.flush()?; }
            self.buf.extend_from_slice(data);
        }
        Ok(())
    }
    fn patch(&mut self, offset: usize, data: &[u8]) -> Io<()> {
        if offset >= self.start {
            let at = offset - self.start;
            self.buf[at..at + data.len()].copy_from_slice(data);
        } else {
            let n = fs::check(unsafe { rt::call(18, self.fd as usize, data.as_ptr() as usize, data.len(), offset, 0, 0) })?;
            if n != data.len() { return Err(5); }
        }
        Ok(())
    }

    fn member(&mut self, e: &Member, o: &Options, pack: &mut Pack) -> Io<()> {
        let name = e.name(o);
        let dir = e.dir();
        let mut st = e.stat;
        if dir && o.recurse {
            // The scan left atime untouched so that a rejected tree can still be handed off.
            if unsafe { sys::fcntl(e.fd.0, 4, 0) } != 0 || !e.fd.entries(512).ok_or(116)?.is_empty() { return Err(116); }
            st.atime = e.fd.stat()?.atime;
        } else if !dir && st.nlink > 1 { st.atime = e.fd.stat()?.atime; }
        if name.is_empty() { return Ok(()); }
        let size = if dir { 0 } else { st.size as usize };
        let stream = !dir && o.descriptor;
        let try_deflate = size != 0 && o.compress(&e.name);
        let flags = if stream { 8 } else if !try_deflate { 0 } else { match o.level { 1 | 2 => 4, 8 | 9 => 2, _ => 0 } };
        let stamp = dos(st.mtime);
        let offset = self.pos();
        let mut h = [0u8; 24];
        h[0] = if try_deflate { 20 } else { 10 };
        h[2] = flags;
        h[3] = if name.is_ascii() { 0 } else { 8 };
        h[4] = if try_deflate { 8 } else { 0 };
        h[6..10].copy_from_slice(&(stamp as u32).to_le_bytes());
        h[18..22].copy_from_slice(&(size as u32).to_le_bytes());
        h[22..].copy_from_slice(&(name.len() as u16).to_le_bytes());
        if !try_deflate { h[14..18].copy_from_slice(&(size as u32).to_le_bytes()); }
        self.buf.extend(b"PK\x03\x04");
        self.buf.extend(h);
        self.buf.extend([if o.strip { 0 } else { 28 }, 0]);
        self.buf.extend_from_slice(name);
        if !o.strip { extra(&mut self.buf, &st, true); }

        let data = self.pos();
        let level = if try_deflate { o.level } else { 0 };
        if !dir && size == 0 && unsafe { read(e.fd.0, 0, &mut 0u8, 1)? } != 0 { return Err(116); }
        let (crc, text, deflated) = pack.write(e.fd.0, size, level, stream, self)?;
        if !deflated { h[0] = 10; h[4] = 0; }
        let packed = self.pos() - data;
        h[10..14].copy_from_slice(&crc.to_le_bytes());
        h[14..18].copy_from_slice(&(packed as u32).to_le_bytes());
        if stream {
            self.buf.extend(b"PK\x07\x08");
            self.buf.extend_from_slice(&h[10..22]);
        } else if size != 0 { self.patch(offset + 4, &h[..18])?; }

        let attr = st.mode << 16 | (dir as u32) << 4 | (st.mode & 0o200 == 0) as u32;
        self.central.extend(b"PK\x01\x02\x1e\x03");
        self.central.extend(h);
        self.central.extend([if o.strip { 0 } else { 24 }, 0, 0, 0, 0, 0, text as u8, 0]);
        self.central.extend(attr.to_le_bytes());
        self.central.extend((offset as u32).to_le_bytes());
        self.central.extend_from_slice(name);
        if !o.strip { extra(&mut self.central, &st, false); }
        self.files += 1;
        self.size += size;
        self.packed += packed;
        if o.latest && !dir {
            // With UT fields, -o reads the timestamp back as an unsigned 32-bit value.
            self.latest = self.latest.max(if o.strip { stamp } else { dos(st.mtime as u32 as i64) });
        }
        if !o.quiet {
            self.messages.extend(b"  adding: ");
            self.messages.extend_from_slice(name);
            if o.verbose {
                if size >= 65536 - 262 || size != 0 && !try_deflate { self.messages.push(b' '); }
                self.messages.extend(format!("\t(in={size}) (out={packed})").as_bytes());
            }
            self.messages.extend_from_slice(if h[4] == 0 { b" (stored " } else { b" (deflated " });
            self.messages.extend(savings(size, packed).to_string().as_bytes());
            self.messages.extend(b"%)\n");
        }
        if self.buf.len() >= 128 << 10 { self.flush()?; }
        Ok(())
    }
}

struct Pack { reader: Reader, encoder: zip::Encoder, mode: Mode }

impl Pack {
    fn write(&mut self, fd: i32, size: usize, level: u8, stream: bool, out: &mut Output) -> Io<(u32, bool, bool)> {
        if size == 0 { return Ok((0, false, false)); }
        let r = &mut self.reader;
        r.fd = fd;
        r.data.clear();
        r.base = 0;
        r.seek(0, size);
        let mut error = None;
        let mut send = |b: &[u8]| out.put(b).map_err(|e| error = Some(e)).ok();
        let failure = |e: Option<i32>, r: &Reader| e.unwrap_or(if r.error > 0 { r.error } else { 5 });
        if level == 0 {
            let (n, crc) = r.decode(false, size, &mut send).ok_or_else(|| failure(error, r))?;
            if n != size { return Err(116); }
            return Ok((crc, false, false));
        }
        let probe = Cell::new(Some(Probe::default()));
        let mut input = Checked { r, mode: self.mode, crc: 0, probe: &probe };
        let (mut store, mut text, mut first) = (false, false, Vec::new());
        let ok = self.encoder.deflate(&mut input, level, &mut |b| {
            if let Some(sample) = probe.take() {
                text = sample.text == Some(true);
                if b[0] & 1 != 0 {
                    // A single block can still be stored if compression saved no bytes.
                    store = !stream && b.len() >= size;
                    if store { return Some(()); }
                } else if sample.start != sample.text {
                    // For mixed data, finish just the first block to locate the text cutoff.
                    first.extend_from_slice(b);
                    first[0] |= 1;
                }
            } else if !first.is_empty() {
                first.extend_from_slice(&b[..b.len().min(4)]);
                let mut kind = None;
                zip::raw(&mut first.as_slice(), size, &mut |s| { kind = classify(kind, s); Some(()) })?;
                text = kind == Some(true);
                first.clear();
            }
            send(b)
        });
        let crc = input.crc;
        ok.ok_or_else(|| failure(error, r))?;
        if r.pos != size { return Err(116); }
        if store {
            if r.base != 0 { return Err(5); }
            out.put(&r.data[..size])?;
        }
        Ok((crc, text, !store))
    }
}

// Info-ZIP marks text from the first block only. Some controls are neutral.
fn classify(mut kind: Option<bool>, s: &[u8]) -> Option<bool> {
    if kind == Some(false) { return kind; }
    for part in s.chunks(8) {
        if let Ok(w) = part.try_into() {
            let v = u64::from_le_bytes(w);
            let high = 0x2020202020202020;
            if (v | v >> 1 | v >> 2) & high == high { kind = Some(true); continue; }
        }
        for &b in part {
            match b {
                0..=6 | 14..=25 | 28..=31 => return Some(false),
                9 | 10 | 13 | 32.. => kind = Some(true),
                _ => {}
            }
        }
    }
    kind
}
#[derive(Clone, Copy, Default)]
struct Probe { start: Option<bool>, text: Option<bool> }
struct Checked<'a> { r: &'a mut Reader, mode: Mode, crc: u32, probe: &'a Cell<Option<Probe>> }
impl Input for Checked<'_> {
    fn chunk(&mut self, used: usize, want: usize) -> Option<&[u8]> {
        self.crc = self.mode.crc32b(self.crc, self.r.take(used)?);
        let data = self.r.chunk(0, want)?;
        if let Some(mut p) = self.probe.get() {
            let part = &data[..want.min(data.len())];
            // Even an early block flush needs at least 4,096 tokens and 8 KiB of input.
            let n = if used == 0 { part.len().min(8192) } else { 0 };
            if n != 0 {
                p.text = classify(None, &part[..n]);
                p.start = p.text;
            }
            p.text = classify(p.text, &part[n..]);
            self.probe.set(Some(p));
        }
        Some(data)
    }
}

pub(super) fn archive(entries: &[Member], o: &Options, file: &Fd) -> Io<Vec<u8>> {
    let mut out = Output {
        fd: file.0, start: 0, buf: Vec::with_capacity(128 << 10), central: Vec::new(), messages: Vec::new(),
        files: 0, size: 0, packed: 0, latest: 0,
    };
    let mut pack = Pack { reader: Reader::new(-1), encoder: zip::Encoder::for_zip(), mode: Mode::new(false, true) };
    for e in entries { out.member(e, o, &mut pack)?; }
    out.flush()?;
    let len = out.central.len() as u32;
    out.central.extend(b"PK\x05\x06\0\0\0\0");
    out.central.extend(out.files.to_le_bytes());
    out.central.extend(out.files.to_le_bytes());
    out.central.extend(len.to_le_bytes());
    out.central.extend((out.start as u32).to_le_bytes());
    out.central.extend([0, 0]);
    sys::write_all(file.0, &out.central)?;
    if o.latest {
        let t = out.latest as u32 as i64;
        let sec = time::epoch(1980 + (t >> 25), t >> 21 & 15, t >> 16 & 31, (t >> 11 & 31) * 3600 + (t >> 5 & 63) * 60 + (t & 31) * 2);
        file.set_times([sec, 0, sec, 0])?;
    }
    if o.verbose {
        out.messages.extend(format!("total bytes={}, compressed={} -> {}% savings\n", out.size, out.packed, savings(out.size, out.packed)).as_bytes());
    }
    Ok(out.messages)
}
