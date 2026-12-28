use super::*;

// The first untagged record decides whether a mode character is present.
pub(super) struct Format { pub kind: Kind, pub reversed: Option<bool> }
struct Record<'a> { digest: Digest, base64: bool, code: &'a [u8], path: &'a [u8] }

fn blank(c: u8) -> bool { c == b' ' || c == b'\t' }
fn trim(mut s: &[u8]) -> &[u8] { while s.first().is_some_and(|c| blank(*c)) { s = &s[1..]; } s }
fn unescape<'a>(name: &[u8], buf: &'a mut Vec<u8>) -> Option<&'a [u8]> {
    buf.clear();
    let mut chars = name.iter();
    while let Some(&c) = chars.next() {
        buf.push(match c {
            0 => return None,
            b'\\' => match *chars.next()? { b'n' => b'\n', b'r' => b'\r', b'\\' => b'\\', _ => return None },
            _ => c,
        });
    }
    Some(buf)
}

fn encoded(k: Kind, n: Option<usize>, s: &[u8], allow64: bool) -> Option<(Digest, bool)> {
    if s.is_empty() || s.len() > 128 || s.len() % 2 != 0 { return None; }
    let hex = s.iter().all(u8::is_ascii_hexdigit);
    let pad = if s.ends_with(b"==") { 2 } else { s.ends_with(b"=") as usize };
    if n.is_none() && k == Blake && pad != 0 && (s.len() != 4 || pad != 2) && s[..s.len() - pad].iter().all(u8::is_ascii_hexdigit) { return None; }
    let size = n.unwrap_or_else(|| {
        if !matches!(k, Sha2 | Sha3 | Blake) { k.size() }
        else if hex { s.len() / 2 }
        else { (s.len() / 4 * 3).saturating_sub(pad) }
    });
    let digest = if n.is_some() && !matches!(k, Sha2 | Sha3) && (1..=k.size()).contains(&size) {
        Digest { kind: k, n: size }
    } else { k.digest(size)? };
    let base64 = allow64 && s.len() == size.div_ceil(3) * 4;
    if base64 {
        if s.len() / 4 * 3 - pad != size || !s[..s.len() - pad].iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/')) { return None; }
    } else if !hex || s.len() != 2 * size { return None; }
    Some((digest, base64))
}

impl Format {
    fn parse<'a>(&mut self, f: &Flags, line: &'a [u8], buf: &'a mut Vec<u8>) -> Option<Record<'a>> {
        let mut s = trim(line);
        let escape = s.starts_with(b"\\");
        if escape { s = &s[1..]; }
        let mut tag = None;
        if s.first().is_some_and(u8::is_ascii_uppercase) {
            let split = s.iter().position(|c| matches!(c, b' ' | b'\t' | b'(' | b'-' | 0)).unwrap_or(s.len());
            tag = KINDS.iter().copied().find(|k| !k.legacy() && k.name() == &s[..split] &&
                (f.auto || self.kind == *k || self.kind == Sha2 && matches!(k, Sha224 | Sha256 | Sha384 | Sha512)));
        }
        let (digest, base64, code, path) = if let Some(k) = tag {
            self.kind = k;
            s = &s[k.name().len()..];
            let mut size = k.size();
            if (f.cksum || k == Blake) && s.starts_with(b"-") {
                s = &s[1..];
                // Tags use C base prefixes, unlike --length.
                let radix = match s {
                    [b'0', b'x' | b'X', ..] => { s = &s[2..]; 16 }
                    [b'0', b'b' | b'B', ..] => { s = &s[2..]; 2 }
                    [b'0', ..] => 8, _ => 10,
                };
                let mut bits = 0;
                while let Some(v) = s.first().and_then(|&b| (b as char).to_digit(radix)) {
                    bits = bits * radix + v;
                    if bits > 512 { return None; }
                    s = &s[1..];
                }
                if bits == 0 || bits % 8 != 0 { return None; }
                size = bits as usize / 8;
            }
            let s = s.strip_prefix(b" ").unwrap_or(s).strip_prefix(b"(")?;
            let close = rt::memrchr(s, b')')?;
            let code = trim(trim(&s[close + 1..]).strip_prefix(b"=")?);
            let (d, b64) = encoded(k, Some(size), code, f.cksum)?;
            (d, b64, code, &s[..close])
        } else {
            if f.auto { return None; }
            let split = s.iter().position(|c| blank(*c) || *c == 0)?;
            let code = &s[..split];
            let (d, b64) = encoded(self.kind, None, code, f.cksum)?;
            let mut tail = &s[split + 1..];
            if tail.is_empty() && !f.cksum && self.kind != Blake { return None; }
            let marker = tail.len() >= 2 && matches!(tail[0], b' ' | b'*');
            if !*self.reversed.get_or_insert(!marker) {
                if !marker { return None; }
                tail = &tail[1..];
            }
            (d, b64, code, tail)
        };
        let path = if escape { unescape(path, buf)? } else { &path[..sys::find_byte(path, 0).unwrap_or(path.len())] };
        Some(Record { digest, base64, code, path })
    }
}

#[derive(Default)]
struct Checks {
    source: Vec<u8>, stdin: bool, scratch: Vec<u8>,
    line: usize, malformed: usize, unread: usize, failed: usize, valid: bool, matched: bool,
}
impl Checks {
    fn line(&mut self, run: &mut Run, fmt: &mut Format, s: &[u8]) {
        self.line += 1;
        let s = s.strip_suffix(b"\r").unwrap_or(s);
        if s.is_empty() || s.starts_with(b"#") { return; }
        let Some(r) = fmt.parse(&run.f, s, &mut self.scratch).filter(|r| !self.stdin || r.path != b"-") else {
            self.malformed += 1;
            if run.f.report == Report::Warn {
                say(&[&self.source, b": ", self.line.to_string().as_bytes(), b": improperly formatted ", fmt.kind.name(), b" checksum line"]);
            }
            return;
        };
        self.valid = true;
        let status: &[u8] = match run.file(r.path, r.digest) {
            Err(sys::ENOENT) if run.f.ignore => return,
            Err(e) => { self.unread += 1; run.error(r.path, e); b": FAILED open or read\n" }
            Ok(value) => {
                let mut buf = [0; 128];
                let code = encode(&value.bytes[..r.digest.n], r.base64, &mut buf);
                if if r.base64 { code == r.code } else { code.eq_ignore_ascii_case(r.code) } {
                    self.matched = true;
                    if run.f.report == Report::Quiet { return; }
                    b": OK\n"
                } else { self.failed += 1; b": FAILED\n" }
            }
        };
        if run.f.report != Report::Status { run.out.put(&prefix(r.path)); run.out.put(status); run.out.flush(); }
    }
    fn summary(&self, f: &Flags) -> bool {
        if !self.valid { say(&[&self.source, b": no properly formatted checksum lines found"]); return false; }
        if f.report != Report::Status {
            let warn = |n: usize, one: &[u8], many: &[u8]| {
                if n != 0 { say(&[b"WARNING: ", n.to_string().as_bytes(), if n == 1 { one } else { many }]); }
            };
            warn(self.malformed, b" line is improperly formatted", b" lines are improperly formatted");
            warn(self.unread, b" listed file could not be read", b" listed files could not be read");
            warn(self.failed, b" computed checksum did NOT match", b" computed checksums did NOT match");
            if f.ignore && !self.matched { say(&[&self.source, b": no file was verified"]); }
        }
        self.matched && self.unread == 0 && self.failed == 0 && (!f.strict || self.malformed == 0)
    }
}

impl Run {
    pub(super) fn verify(&mut self, file: &[u8], fmt: &mut Format) -> bool {
        let fd = match self.open(file) { Ok(fd) => fd, Err(e) => { self.error(file, e); return false; } };
        let stdin = file == b"-";
        let mut checks = Checks { source: prefix(if stdin { b"standard input" } else { file }), stdin, ..Checks::default() };
        let mut buf = Buf::new(32 << 10);
        let mut pending = vec![];
        loop {
            let mut s = match buf.fill(fd, 32 << 10) {
                Ok([]) => break,
                Ok(s) => s,
                Err(_) => { close(fd); say(&[&checks.source, b": read error"]); return false; }
            };
            while let Some(i) = sys::find_byte(s, b'\n') {
                if pending.is_empty() { checks.line(self, fmt, &s[..i]); }
                else { pending.extend_from_slice(&s[..i]); checks.line(self, fmt, &pending); pending.clear(); }
                s = &s[i + 1..];
            }
            pending.extend_from_slice(s);
        }
        if !pending.is_empty() { checks.line(self, fmt, &pending); }
        close(fd);
        checks.summary(&self.f)
    }
}
