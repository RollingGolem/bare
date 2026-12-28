//! Exact unified diffs. Offsets, fuzz and partial matches belong to patch.
use super::*;

fn line<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = rt::memchr(rest, b'\n')? + 1;
    let (line, tail) = rest.split_at(n);
    *rest = tail;
    Some(line)
}

fn header<'a>(rest: &mut &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    line(rest)?.strip_prefix(prefix)?.strip_suffix(b"\n")
}

fn filename(s: &[u8]) -> Option<&[u8]> {
    let (p, stamp) = s.split_once(|&c| c == b'\t').unwrap_or((s, b""));
    // Epoch timestamps have creation/deletion semantics.
    if !stamp.is_empty() && (!stamp.get(..4)?.iter().all(u8::is_ascii_digit)
        || &stamp[..4] <= b"1970" || stamp.get(4) != Some(&b'-')) { return None; }
    if p.first()?.is_ascii_whitespace() || p.last()?.is_ascii_whitespace() || p.starts_with(b"\"") || p.contains(&b'\\') || p.iter().any(u8::is_ascii_control)
        || p.contains(&b' ') && p.len() == s.len() { return None; }
    Some(p)
}

fn git_mode(s: &[u8]) -> Option<u32> {
    match s { b"100644" => Some(0o644), b"100755" => Some(0o755), _ => None }
}

pub(super) struct Header<'a> {
    pub name: &'a [u8], pub create: bool, pub delete: bool, pub mode: Option<u32>,
}

pub(super) fn parse<'a>(rest: &mut &'a [u8], f: &Flags, root: &Fd) -> Option<Header<'a>> {
    let mut git = None;
    let mut command = None;
    let (mut mode, mut new, mut deleted) = (None, false, false);
    if rest.starts_with(b"diff --git ") {
        let names = header(rest, b"diff --git ")?;
        let space = rt::memmem(names, b" b/")?;
        git = Some((&names[..space], &names[space + 1..]));
        new = rest.starts_with(b"new file mode ");
        deleted = rest.starts_with(b"deleted file mode ");
        if new || deleted {
            mode = Some(git_mode(header(rest, if new { b"new file mode " } else { b"deleted file mode " })?)?);
        }
        if rest.starts_with(b"index ") {
            let mut parts = header(rest, b"index ")?.split(|&b| b == b' ');
            let (a, b) = parts.next()?.split_once(|&c| c == b'.')?;
            for (id, zero) in [(a, new), (b.strip_prefix(b".")?, deleted)] {
                if !(4..=64).contains(&id.len()) || !id.iter().all(u8::is_ascii_hexdigit)
                    || id.iter().all(|&c| c == b'0') != zero { return None; }
            }
            if let Some(m) = parts.next() { if mode.is_some() { return None; } git_mode(m)?; }
            if parts.next().is_some() { return None; }
        }
    } else if rest.starts_with(b"diff -") {
        let (options, args) = header(rest, b"diff -")?.split_once(|&b| b == b' ')?;
        if !options.contains(&b'u') || !options.iter().all(|c| b"Naur".contains(c)) { return None; }
        command = Some(args.split_once(|&b| b == b' ')?);
    }
    let mut name = f.file;
    if git.is_some() || command.is_some() || !rest.starts_with(b"@@ ") {
        let old = filename(header(rest, b"--- ")?)?;
        let to = filename(header(rest, b"+++ ")?)?;
        if command.is_some_and(|pair| pair != (old, to)) { return None; }
        let absent = (old == b"/dev/null", to == b"/dev/null");
        if let Some((a, b)) = git {
            if (new, deleted) != absent || !new && a != old || !deleted && b != to
                || a.strip_prefix(b"a/")? != b.strip_prefix(b"b/")? { return None; }
        } else { (new, deleted) = absent; }
        if new && deleted { return None; }
        for p in [old, to] {
            if p == b"/dev/null" { continue; }
            safe(p)?;
            if f.file.is_some() { continue; }
            let mut p = p;
            if let Some(n) = f.strip {
                for _ in 0..n { p = &p[rt::memchr(p, b'/')? + 1..]; }
            } else { p = path::base(p); }
            if let Some(first) = name.filter(|&first| first != p) {
                if git.is_some() || new || deleted { return None; }
                let candidate = |p| {
                    let parent = directory(root, path::dir(p))?;
                    exists(&parent, path::base(p))
                };
                // Never guess between two existing paths, even if one is shorter.
                match (candidate(first)?, candidate(p)?) {
                    (true, false) => continue,
                    (false, true) => {}
                    _ => return None,
                }
            }
            name = Some(p);
        }
    }
    if f.reverse { core::mem::swap(&mut new, &mut deleted); }
    Some(Header { name: name?, create: new, delete: deleted, mode })
}

fn range(s: &mut &[u8], prefix: &[u8]) -> Option<(usize, usize)> {
    *s = s.strip_prefix(prefix)?;
    let pos = number(s)?;
    let count = if let Some(more) = s.strip_prefix(b",") { *s = more; number(s)? } else { 1 };
    Some((pos.checked_sub(usize::from(count != 0))?, count))
}

const BLOCK: usize = 64 << 10;

// One window irrespective of the file size, with no index entry per line.
struct Source<'a> {
    fd: i32, pos: usize, end: usize, base: usize, buf: &'a mut Vec<u8>,
}
impl Source<'_> {
    fn block(&mut self) -> Option<&[u8]> {
        if self.pos == self.end { return None; }
        if self.pos == self.base + self.buf.len() {
            self.base = self.pos;
            self.buf.resize(BLOCK.min(self.end - self.pos), 0);
            fs::pread(self.fd, self.pos, self.buf).ok()?;
        }
        Some(&self.buf[self.pos - self.base..])
    }
    fn skip(&mut self, mut n: usize) -> Option<()> {
        while n != 0 {
            let s = self.block()?;
            let mut k = s.len().min(n * 32);
            if n > 16 {
                loop {
                    let lines = rt::count(&s[..k], b'\n');
                    if lines < n { n -= lines; break; }
                    k /= 2;
                }
            } else {
                k = 0;
                while n != 0 {
                    let Some(i) = rt::memchr(&s[k..], b'\n') else { k = s.len(); break; };
                    k += i + 1;
                    n -= 1;
                }
            }
            self.pos += k;
        }
        Some(())
    }
    fn expect(&mut self, mut bytes: &[u8]) -> Option<()> {
        while !bytes.is_empty() {
            let s = self.block()?;
            let n = bytes.len().min(s.len());
            bytes = bytes.strip_prefix(&s[..n])?;
            self.pos += n;
        }
        Some(())
    }
}

#[derive(Default)]
pub(super) struct Body {
    bytes: Vec<u8>, copies: Vec<(usize, usize, usize)>, pub len: usize,
}
impl Body {
    // Batch nearby edits. Large, untouched spans go directly between descriptors.
    fn keep(&mut self, src: &Source, start: usize, end: usize) {
        if start == end { return; }
        if end - start < 16 << 10 && start >= src.base && end <= src.base + src.buf.len() {
            self.bytes.extend_from_slice(&src.buf[start - src.base..end - src.base]);
        } else { self.copies.push((self.bytes.len(), start, end)); }
    }

    pub fn write(&self, fd: i32, old: Option<&File>) -> Io<()> {
        let mut at = 0;
        for &(next, start, end) in &self.copies {
            sys::write_all(fd, &self.bytes[at..next])?;
            at = next;
            let src = old.ok_or(5)?.fd.0;
            let mut pos = start;
            // Let copy_file_range share aligned extents where the filesystem supports it.
            if start % 4096 == 0 && end - start >= BLOCK {
                let mut off = start;
                let n = unsafe { rt::call(326, src as usize, &mut off as *mut _ as usize, fd as usize, 0, end - start, 0) };
                if n > 0 { pos += n as usize; }
            }
            pos += fs::send(src, fd, pos, end - pos)?;
            if pos < end {
                let mut buf = vec![0; BLOCK.min(end - pos)];
                while pos < end {
                    let n = buf.len().min(end - pos);
                    fs::pread(src, pos, &mut buf[..n])?;
                    sys::write_all(fd, &buf[..n])?;
                    pos += n;
                }
            }
        }
        sys::write_all(fd, &self.bytes[at..])
    }
}

pub(super) fn apply(rest: &mut &[u8], old: Option<&File>, buf: &mut Vec<u8>, f: &Flags) -> Option<Body> {
    let (mut before, mut after) = (0, 0);
    let (fd, end) = old.map_or((-1, 0), |s| (s.fd.0, s.stat.size as usize));
    buf.clear();
    let mut src = Source { fd, pos: 0, end, base: 0, buf };
    let mut out = Body { len: end, ..Body::default() };
    let emit = !f.dry || f.output.is_some();
    loop {
        let mut h = header(rest, b"@@ ")?;
        let mut a = range(&mut h, b"-")?;
        let mut b = range(&mut h, b" +")?;
        let tail = h.strip_prefix(b" @@")?;
        if !tail.is_empty() && !tail.starts_with(b" ") { return None; }
        if f.reverse { core::mem::swap(&mut a, &mut b); }
        let gap = a.0.checked_sub(before)?;
        if gap != b.0.checked_sub(after)? { return None; }
        let start = src.pos;
        src.skip(gap)?;
        if emit { out.keep(&src, start, src.pos); }
        (before, after) = (a.0 + a.1, b.0 + b.1);
        let (mut prefix, mut suffix, mut change, mut last) = (0, 0, false, false);
        while a.1 + b.1 != 0 {
            let (&tag, mut bytes) = line(rest)?.split_first()?;
            let (old, new) = match tag {
                b' ' => (true, true), b'-' => (!f.reverse, f.reverse), b'+' => (f.reverse, !f.reverse),
                _ => return None,
            };
            if old && new {
                if change { suffix += 1; } else { prefix += 1; }
            } else { suffix = 0; change = true; }
            let marker = rest.starts_with(b"\\");
            if marker {
                *rest = rest.strip_prefix(b"\\ No newline at end of file\n")?;
                bytes = bytes.strip_suffix(b"\n")?;
                if bytes.is_empty() { return None; }
                last = true;
            }
            if old {
                a.1 = a.1.checked_sub(1)?;
                src.expect(bytes)?;
                if marker && (a.1 != 0 || src.pos != end) { return None; }
                out.len -= bytes.len();
            }
            if new {
                b.1 = b.1.checked_sub(1)?;
                if marker && b.1 != 0 { return None; }
                out.len += bytes.len();
                if emit { out.bytes.extend_from_slice(bytes); }
            }
        }
        let more = rest.starts_with(b"@@ ");
        if !change || prefix > suffix && src.pos != end || last && (src.pos != end || more) { return None; }
        if !more { break; }
    }
    if emit { out.keep(&src, src.pos, end); }
    Some(out)
}
