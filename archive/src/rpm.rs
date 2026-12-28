//! rpm2cpio builds newc entries from the RPM header. Check the payload against
//! that layout before forwarding it, adding ./ to the names in source packages.
use super::*;

const BLOCK: usize = 10240;
const LIMIT: usize = 13 << 20;
const TRAILER: &[u8] = b"TRAILER!!!";

fn input(args: Args) -> Option<Arg> {
    if [b"POSIXLY_CORRECT".as_slice(), b"POSIX_ME_HARDER", b"RPM_CONFIGDIR"].iter().any(|k| rt::getenv(k).is_some()) {
        return None;
    }
    let mut plain = cli::base(args[0]) == b"rpm2cpio";
    let mut cpio = plain;
    let mut args = args[1..].iter().copied();
    let mut path = None;
    while let Some(s) = args.next() {
        match s {
            b"--nocompression" => plain = true,
            b"--format=cpio" => cpio = true,
            b"--format" if args.next()? == b"cpio" => cpio = true,
            b"--" => {
                if path.is_none() { path = args.next(); }
                if args.next().is_some() { return None; }
            }
            _ if path.is_none() && (s == b"-" || !s.starts_with(b"-")) => path = Some(s),
            _ => {
                let mut short = s.strip_prefix(b"-")?;
                if short.is_empty() { return None; }
                while let Some(rest) = short.strip_prefix(b"n") { plain = true; short = rest; }
                match short {
                    b"" => {}
                    b"fcpio" | b"f=cpio" => cpio = true,
                    b"f" if args.next()? == b"cpio" => cpio = true,
                    _ => return None,
                }
            }
        }
    }
    let name = path.unwrap_or(b"-");
    (plain && cpio && !name.contains(&b':') && !name.is_empty()).then_some(name)
}

fn be(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn buffered(input: &mut Reader, len: usize) -> Option<&[u8]> {
    if len > input.end.checked_sub(input.pos)? { return None; }
    input.data.try_reserve_exact(len.saturating_sub(input.data.len())).ok()?;
    input.take(len)
}

// Accept known v4 tags only. librpm type-checks even tags unrelated to files.
fn valid(region: u32, tag: u32, kind: u32, count: usize) -> bool {
    if !(1..=0xfffff).contains(&count) || kind == 6 && count != 1 { return false; }
    if region == 62 {
        return match tag {
            268 | 1002 | 1008 => kind == 7,
            1004 => kind == 7 && count == 16,
            269 | 273 => kind == 6,
            274 => kind == 8,
            275 | 1000 | 1007 => kind == 4 && count == 1,
            _ => false,
        };
    }
    match tag {
        1030 | 1033 => kind == 3,
        1003 | 1006 | 1009 | 1028 | 1034 | 1037 | 1045 | 1048 | 1051..=1053 | 1068 | 1069 |
        1080 | 1095 | 1096 | 1106 | 1112 | 1114 | 1116 | 1140 | 1141 | 1143..=1145 | 5011 |
        5020..=5027 | 5037 | 5048 | 5051 | 5054 | 5057 | 5093 => kind == 4,
        1000..=1002 | 1007 | 1010 | 1011 | 1014 | 1015 | 1020..=1026 | 1044 | 1064 | 1079 |
        1094 | 1122..=1126 | 1132 | 1151 | 1152 | 1155 | 5012 | 5034 | 5062 | 5096 |
        5099..=5101 => kind == 6,
        1085..=1088 | 1153 | 1154 => matches!(kind, 6 | 8),
        1146 => kind == 7,
        100 | 1018 | 1019 | 1035 | 1036 | 1039 | 1040 | 1047 | 1049 | 1050 | 1054 | 1055 |
        1059..=1062 | 1065..=1067 | 1081 | 1082 | 1089..=1092 | 1097 | 1098 | 1113 | 1115 |
        1117 | 1118 | 1142 | 5010 | 5035 | 5036 | 5046 | 5047 | 5049 | 5050 | 5052 | 5053 |
        5055 | 5056 | 5092 | 5097 => kind == 8,
        1004 | 1005 | 1016 => kind == 9,
        _ => false,
    }
}

struct Tag<'a> { id: u32, count: usize, data: &'a [u8] }
struct Header<'a> { tags: Vec<Tag<'a>> }

impl<'a> Header<'a> {
    fn read(input: &'a mut Reader, region: u32) -> Option<Self> {
        let intro = input.take(16)?;
        let n = be(intro, 8) as usize;
        let size = be(intro, 12) as usize;
        let max = if region == 62 { 32 } else { 256 };
        if &intro[..8] != b"\x8e\xad\xe8\x01\0\0\0\0" || !(2..=max).contains(&n) ||
            !(16..=2 << 20).contains(&size) { return None; }
        let index = n * 16;
        let bytes = buffered(input, index + size)?;
        let trailer = bytes.len() - 16;
        for (at, offset) in [(0, size as u32 - 16), (trailer, (index as u32).wrapping_neg())] {
            if be(bytes, at) != region || be(bytes, at + 4) != 7 || be(bytes, at + 8) != offset ||
                be(bytes, at + 12) != 16 { return None; }
        }
        let mut tags = Vec::with_capacity(n - 1);
        let (mut prev, mut next) = (region, index);
        for entry in bytes[16..index].chunks_exact(16) {
            let (id, kind) = (be(entry, 0), be(entry, 4));
            let start = index + be(entry, 8) as usize;
            let count = be(entry, 12) as usize;
            let align = match kind { 3 => 2, 4 => 4, _ => 1 };
            if id <= prev || start != next.next_multiple_of(align) || !valid(region, id, kind, count) { return None; }
            if matches!(kind, 6 | 8 | 9) {
                next = start;
                for _ in 0..count { next += rt::memchr(bytes.get(next..trailer)?, 0)? + 1; }
            } else {
                next = start + count * align;
                if next > trailer { return None; }
            }
            tags.push(Tag { id, count, data: &bytes[start..next] });
            prev = id;
        }
        (next == trailer).then_some(Self { tags })
    }
    fn tag(&self, id: u32) -> Option<&Tag<'a>> {
        self.tags.binary_search_by_key(&id, |t| t.id).ok().map(|i| &self.tags[i])
    }
    fn get(&self, id: u32) -> Option<&[u8]> { Some(self.tag(id)?.data) }
    fn number(&self, id: u32) -> Option<usize> { Some(u32::from_be_bytes(self.get(id)?.try_into().ok()?) as usize) }
    fn strings(&self, id: u32) -> Option<impl Iterator<Item = &[u8]>> {
        Some(self.get(id)?.strip_suffix(&[0])?.split(|&b| b == 0))
    }
}

enum Payload<'a> { Plain(Vec<u8>), Deflate(&'a [u8]) }

#[derive(Default)]
struct File<'a> {
    dir: &'a [u8], name: &'a [u8], link: &'a [u8],
    ino: usize, mode: u32, mtime: u32, size: u32, next: usize,
}

impl<'a> File<'a> {
    fn newc(&self, count: u32, size: u32, prefix: &[u8]) -> Vec<u8> {
        let namesize = prefix.len() + self.dir.len() + self.name.len() + 1;
        let len = (110 + namesize).next_multiple_of(4);
        let mut buf = Vec::with_capacity(len);
        buf.extend_from_slice(b"070701");
        for field in [self.ino as u32, self.mode, 0, 0, count, self.mtime, size, 0, 0, 0, 0, namesize as u32, 0] {
            hex(&mut buf, field);
        }
        buf.extend_from_slice(prefix);
        buf.extend_from_slice(self.dir);
        buf.extend_from_slice(self.name);
        buf.resize(len, 0);
        buf
    }
    fn list(h: &'a Header, source: bool) -> Option<Vec<Self>> {
        let n = h.tag(1117)?.count;
        if n > 32768 || h.tag(1118)?.count > n || h.tags.iter().any(|t|
            matches!(t.id, 1028 | 1030 | 1033..=1037 | 1039 | 1040 | 1045 | 1095..=1097 |
                1116 | 1140 | 1141 | 1143 | 1144 | 5010) && t.count != n) { return None; }
        for id in [1039, 1040] {
            if !h.strings(id)?.all(|user| user == b"root") { return None; }
        }
        let dirs: Vec<_> = h.strings(1118)?.collect();
        let (idx, modes, flags) = (h.get(1116)?, h.get(1030)?, h.get(1037)?);
        let (devs, inos, sizes, times) = (h.get(1095)?, h.get(1096)?, h.get(1028)?, h.get(1034)?);
        let mut files: Vec<Self> = Vec::with_capacity(n);
        let mut budget = 2usize << 20;
        for (i, (name, link)) in h.strings(1117)?.zip(h.strings(1036)?).enumerate() {
            let dir = *dirs.get(be(idx, i * 4) as usize)?;
            if source {
                if !dir.is_empty() || name == TRAILER { return None; }
            } else if !dir.starts_with(b"/") || !dir.ends_with(b"/") || dir.starts_with(b"//") { return None; }
            if matches!(name, b"" | b"." | b"..") || name.contains(&b'/') || dir.len() + name.len() + 3 > 4096 {
                return None;
            }
            budget = budget.checked_sub(dir.len() + name.len())?;
            if let Some(f) = files.last() {
                if !f.dir.iter().chain(f.name).lt(dir.iter().chain(name)) { return None; }
            }
            let mode = u16::from_be_bytes([modes[i * 2], modes[i * 2 + 1]]) as u32;
            let ino = be(inos, 4 * i) as usize;
            let size = be(sizes, 4 * i);
            if ino == 0 || ino > n || be(devs, i * 4) != 1 { return None; }
            match mode & sys::S_IFMT {
                sys::S_IFREG | sys::S_IFDIR | sys::S_IFIFO if link.is_empty() => {}
                fs::SYM if !link.is_empty() && size as usize == link.len() => {}
                _ => return None,
            }
            let ino = if be(flags, 4 * i) & 64 == 0 { ino } else { 0 }; // %ghost
            files.push(Self { dir, name, link, ino, mode, mtime: be(times, i * 4), size, next: 0 });
        }
        Some(files)
    }
}

#[derive(Default)]
struct Archive {
    checks: Vec<(usize, Vec<u8>)>,
    len: usize,
    // Source packages store bare names. Only those headers need replacing.
    replacements: Vec<(usize, usize, Vec<u8>)>,
    // Which libarchive operation would flush each full block on a write error.
    headers: Vec<bool>,
}

impl Archive {
    fn plan(h: &Header, source: bool, size: usize) -> Option<Self> {
        let mut files = File::list(h, source)?;
        // RPM writes singletons first, then each hard-link group with data last.
        let mut links = vec![(0u32, files.len()); files.len() + 1];
        for (i, f) in files.iter_mut().enumerate().rev() {
            if f.ino == 0 { continue; }
            let (count, first) = &mut links[f.ino];
            *count += 1;
            f.next = core::mem::replace(first, i);
        }
        let mut archive = Self::default();
        let (mut at, mut extra) = (0, 0);
        for hard in [false, true] {
            for (i, first) in files.iter().enumerate() {
                let (count, mut j) = links[first.ino];
                if j != i || hard != (count > 1) { continue; }
                while let Some(f) = files.get(j) {
                    let kind = f.mode & sys::S_IFMT;
                    if hard && kind != sys::S_IFREG { return None; }
                    let length = if matches!(kind, sys::S_IFREG | fs::SYM) && f.next == files.len() { f.size } else { 0 };
                    let buf = f.newc(count, length, if source { b"" } else { b"." });
                    let body = at + buf.len();
                    if body > size { return None; }
                    archive.checks.push((at, buf));
                    if source {
                        let buf = f.newc(count, length, b"./");
                        extra += buf.len() - (body - at);
                        archive.replacements.push((at, body, buf));
                    }
                    let end = body + length as usize;
                    at = end.next_multiple_of(4);
                    if at > size { return None; }
                    if !f.link.is_empty() { archive.checks.push((body, f.link.to_vec())); }
                    if end != at { archive.checks.push((end, vec![0; at - end])); }
                    let header_end = if kind == fs::SYM { at } else { body };
                    archive.headers.resize((header_end + extra) / BLOCK, true);
                    if kind == sys::S_IFREG { archive.headers.resize((end + extra) / BLOCK, false); }
                    j = f.next;
                }
            }
        }
        let trailer = File { name: TRAILER, ..File::default() };
        let buf = trailer.newc(1, 0, b"");
        if at + buf.len() != size { return None; }
        archive.checks.push((at, buf));
        archive.len = (size + extra).next_multiple_of(BLOCK);
        Some(archive)
    }
    fn read<'a>(&self, input: &'a mut Reader, size: usize, gzip: bool) -> Option<Payload<'a>> {
        let mut checks = self.checks.iter().peekable();
        let mut at = 0;
        let mut check = |chunk: &[u8]| {
            let end = at + chunk.len();
            if end > size { return None; }
            while let Some(&(start, expect)) = checks.peek() {
                if *start >= end { break; }
                let a = at.max(*start);
                let b = end.min(start + expect.len());
                if chunk[a - at..b - at] != expect[a - start..b - start] { return None; }
                if b < start + expect.len() { break; }
                checks.next();
            }
            at = end;
            Some(())
        };
        let (fd, start, end) = (input.fd, input.pos, input.end);
        if !gzip {
            let mut decoder = zstd::Decoder::new(start, end - start, input.take(18)?, size)?;
            if decoder.decode(fd, |_, bytes| check(bytes))? != size { return None; }
            return Some(Payload::Plain(decoder.into_bytes()?));
        }
        // Keep the compressed source for a checked replay without a second file read.
        if &input.take(10)?[..4] != b"\x1f\x8b\x08\0" { return None; }
        let len = end - input.pos;
        buffered(input, len)?;
        input.seek(start + 10, end);
        let (n, crc) = input.decode(true, size, &mut check)?;
        let footer = input.take(8)?;
        if n != size || long(footer, 0) != crc || long(footer, 4) as usize != n || input.pos != end { return None; }
        input.seek(start + 10, end);
        Some(Payload::Deflate(input.take(len)?))
    }
    #[cold]
    fn error(&self, written: usize, errno: i32) {
        const MSG: &[u8] = b"Error writing archive: Write error\n";
        match self.headers.get(written / BLOCK) {
            Some(true) => { let _ = sys::write_all(2, format!("Error writing archive: Write error ({errno})\n").as_bytes()); }
            Some(false) => { let _ = sys::write_all(2, MSG); }
            None => {}
        }
        let _ = sys::write_all(2, MSG);
    }
    fn write(&self, data: Payload, size: usize) -> i32 {
        let mut written = 0;
        let mut write = |mut b: &[u8]| {
            while !b.is_empty() {
                let n = unsafe { sys::write(1, b.as_ptr(), b.len()) };
                if n <= 0 {
                    let e = if n == 0 { 5 } else { sys::errno() };
                    if e == sys::EINTR { continue; }
                    self.error(written, e);
                    return false;
                }
                written += n as usize;
                b = &b[n as usize..];
            }
            true
        };
        // cpio can close the pipe as soon as it reads TRAILER!!!. Flush the
        // final record with its padding in the same write as libarchive.
        let mut tail = [0; BLOCK];
        let mut left = self.len - BLOCK;
        let mut used = 0;
        let mut put = |b: &[u8]| {
            let (prefix, end) = b.split_at(left.min(b.len()));
            if !write(prefix) { return false; }
            left -= prefix.len();
            tail[used..used + end.len()].copy_from_slice(end);
            used += end.len();
            true
        };
        let mut at = 0;
        let mut edits = self.replacements.as_slice();
        let mut emit = |chunk: &[u8]| {
            let end = at + chunk.len();
            let mut pos = at;
            while let Some((start, body, header)) = edits.first() {
                if *start >= end { break; }
                if *start >= at && (!put(&chunk[pos - at..start - at]) || !put(header)) { return None; }
                pos = end.min(*body);
                if *body > end { break; }
                edits = &edits[1..];
            }
            if !put(&chunk[pos - at..]) { return None; }
            at = end;
            Some(())
        };
        let ok = match data {
            Payload::Plain(bytes) => emit(&bytes),
            Payload::Deflate(mut bytes) => zip::raw(&mut bytes, size, &mut emit),
        };
        (ok.is_none() || !write(&tail)) as i32
    }
}

pub(super) fn run(args: Args) -> Option<i32> {
    let name = input(args)?;
    let out = sys::do_fstat(1)?;
    let flags = unsafe { sys::fcntl(1, 3, 0) }; // F_GETFL
    if flags & 0o44000 != 0 || flags & 3 == 0 { return None; } // nonblocking, direct or read-only
    if !matches!(fs::kind(&out), sys::S_IFREG | sys::S_IFIFO) &&
        !(fs::kind(&out) == 0o020000 && out.rdev == 0x103) { return None; }
    let stdin = name == b"-";
    let (file, start) = if stdin {
        // A broken pipe can leave the original partway through a shared input.
        if fs::kind(&out) == sys::S_IFIFO || fs::kind(&sys::do_fstat(0)?) != sys::S_IFREG { return None; }
        let pos = unsafe { sys::lseek(0, 0, 1) };
        if pos < 0 { return None; }
        (Fd(unsafe { sys::fcntl(0, sys::F_DUPFD_CLOEXEC, 3) }), pos as usize)
    } else { (fs::regular(fs::CWD, name, false).ok()?, 0) };
    let fd = file.0;
    let st = file.stat().ok()?;
    if fd < 3 || fs::kind(&st) != sys::S_IFREG || st.size < 0 || fs::id(&st) == fs::id(&out) { return None; }
    let end = st.size as usize;
    let mut input = Reader::new(fd);
    input.seek(start, end);
    let lead = input.take(96)?;
    if &lead[..7] != b"\xed\xab\xee\xdb\x03\0\0" || lead[7] > 1 || lead[78..80] != [0, 5] { return None; }
    let source = lead[7] == 1;
    let signature = Header::read(&mut input, 62)?;
    let size = signature.number(1007)?;
    let packed = signature.number(1000)?;
    drop(signature);
    let pos = start + (input.pos - start).next_multiple_of(8);
    if size > LIMIT || pos + packed != end || packed > LIMIT + (2 << 20) { return None; }
    input.seek(pos, end);
    let header = Header::read(&mut input, 63)?;
    if header.get(1124)? != b"cpio\0" { return None; }
    let gzip = match header.get(1125)? { b"zstd\0" => false, b"gzip\0" => true, _ => return None };
    let archive = Archive::plan(&header, source, size)?;
    let data = archive.read(&mut input, size, gzip)?;
    if stdin {
        if fs::kind(&out) == sys::S_IFREG {
            let mut limit = [0; 2];
            let at = if flags & sys::O_APPEND != 0 { out.size } else { unsafe { sys::lseek(1, 0, 1) } };
            if at < 0 || unsafe { sys::getrlimit(1, &mut limit) } < 0 || at as u64 + archive.len as u64 > limit[0] { return None; }
        }
        if unsafe { sys::lseek(0, st.size, 0) } < 0 { return None; }
    }
    Some(archive.write(data, size))
}
