// Classify ordinary files before committing any output. Streams, custom magic and
// inconclusive matches need the original invocation with its input intact.
use bare::{cli::{self, Long}, locale, path, prelude::*, rt, sys};

struct Bytes<'a>(&'a mut Vec<u8>);
impl core::fmt::Write for Bytes<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result { self.0.extend(s.as_bytes()); Ok(()) }
}
macro_rules! put { ($d:expr, $($arg:tt)*) => { { use core::fmt::Write; let _ = write!(Bytes($d), $($arg)*); } }; }

mod archive;
mod elf;
mod images;
mod media;
mod prefix;
mod structured;
mod text;

const LONG: &[Long] = &[
    Long("help", 256, 0), Long("version", 118, 0), Long("magic-file", 109, 1),
    Long("uncompress", 122, 0), Long("uncompress-noreport", 90, 0), Long("brief", 98, 0),
    Long("checking-printout", 99, 0), Long("exclude", 101, 1), Long("exclude-quiet", 257, 1),
    Long("files-from", 102, 1), Long("separator", 70, 1), Long("mime", 105, 0),
    Long("apple", 258, 0), Long("extension", 259, 0), Long("mime-type", 260, 0),
    Long("mime-encoding", 261, 0), Long("keep-going", 107, 0), Long("list", 108, 0),
    Long("dereference", 76, 0), Long("no-dereference", 104, 0), Long("no-buffer", 110, 0),
    Long("no-pad", 78, 0), Long("print0", 48, 0), Long("preserve-date", 112, 0),
    Long("parameter", 80, 1), Long("raw", 114, 0), Long("special-files", 115, 0),
    Long("no-sandbox", 83, 0), Long("compile", 67, 0), Long("debug", 100, 0),
];
#[cold]
fn usage() -> ! {
    let _ = sys::write_all(2, b"Usage: file [-bcCdEhikLlNnprsSvzZ0] [--apple] [--extension] [--mime-encoding]
            [--mime-type] [-e <testname>] [-F <separator>]  [-f <namefile>]
            [-m <magicfiles>] [-P <parameter=value>] [--exclude-quiet]
            <file> ...
       file -C [-m <magicfiles>]
       file [--help]
");
    cli::exit(1)
}

const HUMAN: u8 = 0;
const TYPE: u8 = 1;
const ENCODING: u8 = 2;
const MIME: u8 = TYPE | ENCODING;
const EXT: u8 = 4;
const APPLE: u8 = 8;
const BYTES: usize = 7 << 20;
const SAMPLE: usize = 65536;
const STAGE: usize = 4 << 20;
#[derive(Default)]
struct Opt {
    format: u8, brief: usize, nul: usize, separator: &'static [u8],
    follow: bool, raw: bool, error: bool, nopad: bool, flush: bool, special: bool,
    keep: bool, unzip: bool, no_compress: bool, no_text: bool, no_encoding: bool,
    no_soft: bool, no_elf: bool, no_json: bool, no_csv: bool, no_tar: bool, no_simh: bool,
    bytes: usize, encoding: usize,
}
impl Opt {
    fn exclude(&mut self, name: &[u8]) -> bool {
        match name {
            b"apptype" | b"tokens" | b"cdf" => (), b"simh" => self.no_simh = true,
            b"compress" => self.no_compress = true, b"ascii" | b"text" => self.no_text = true,
            b"encoding" => self.no_encoding = true, b"soft" => self.no_soft = true,
            b"elf" => self.no_elf = true, b"json" => self.no_json = true,
            b"csv" => self.no_csv = true, b"tar" => self.no_tar = true,
            _ => return false,
        }
        true
    }
    fn parameter(&mut self, s: &[u8]) -> Option<()> {
        let eq = rt::memchr(s, b'=')?;
        let n: usize = core::str::from_utf8(&s[eq + 1..]).ok()?.parse().ok()?;
        match &s[..eq] {
            b"bytes" if n <= BYTES => self.bytes = n,
            b"encoding" if n > 0 && n <= SAMPLE => self.encoding = n,
            _ => return None,
        }
        Some(())
    }
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}

const TAKES: &[u8] = b"efFmP";

// getopt prints errors immediately, and file processes -f during parsing.
// Keep earlier errors and lists together with any later actions on handoff.
fn ordered(args: &[&[u8]]) -> Option<()> {
    let mut later = false;
    for &arg in args[1..].iter().rev().filter(|a| a.len() > 1 && a[0] == b'-') {
        if let Some(s) = arg.strip_prefix(b"--") {
            if later && !s.is_empty() {
                let name = s.split(|&c| c == b'=').next()?;
                let l = LONG.iter().find(|l| l.0.as_bytes() == name)?;
                if l.1 == b'f' as u32 || l.2 == 0 && name.len() != s.len() { return None; }
            }
        } else {
            for (i, &c) in arg.iter().enumerate().skip(1) {
                if c == b'f' && later { return None; }
                if TAKES.contains(&c) { break; }
                if c != b'E' && !LONG.iter().any(|l| l.1 == c as u32) &&
                    (later || !arg[i + 1..].iter().all(|c| b"b0iEnNrhLksSzZ".contains(c))) { return None; }
            }
        }
        later = true;
    }
    Some(())
}

fn run(args: &[&'static [u8]]) -> Option<i32> {
    if rt::getenv(b"MAGIC").is_some() { return None; }
    ordered(args)?;
    if let Some(home) = rt::getenv(b"HOME") {
        if [b"/.magic".as_slice(), b"/.magic.mgc"].iter().any(|p| sys::do_stat(&[home, p].concat(), true).is_some()) { return None; }
    }
    if sys::do_stat(b"/etc/magic.mgc", true).is_some() { return None; }
    if let Some(s) = sys::do_stat(b"/etc/magic", true) {
        if s.mode & sys::S_IFMT != sys::S_IFREG || !(0..=4096).contains(&s.size) { return None; }
        let mut b = Vec::new();
        Input::open(b"/etc/magic", s).ok()?.read(0, s.size as usize, &mut b)?;
        if b.split(|&c| c == b'\n').any(|l| !l.trim_ascii().is_empty() && !l.starts_with(b"#")) { return None; }
    }
    let mut parser = cli::Options::new(args, TAKES, b"", LONG, usage);
    let mut o = Opt { follow: parser.strict, separator: b":", bytes: BYTES, encoding: SAMPLE, ..Opt::default() };
    let mut list_path = None;
    let mut bad = false;
    while let Some((c, v)) = parser.next() {
        let v = v.unwrap_or_default();
        match c {
            257 => { o.exclude(v); }
            258 => o.format |= APPLE, 259 => o.format |= EXT,
            260 => o.format |= TYPE, 261 => o.format |= ENCODING,
            256 => return None,
            _ => match c as u8 {
                b'b' => o.brief += 1, b'0' => o.nul += 1, b'F' => o.separator = v,
                b'i' => o.format |= MIME, b'E' => o.error = true, b'k' => o.keep = true,
                b'L' => o.follow = true, b'h' => o.follow = false,
                b'n' => o.flush = true, b'N' => o.nopad = true, b'r' => o.raw = true,
                b's' => o.special = true, b'z' | b'Z' => o.unzip = true, b'S' => (),
                b'e' => bad |= !o.exclude(v), b'P' => o.parameter(v)?,
                b'f' if v != b"-" => list_path = Some(v),
                b'f' | b'v' | b'm' | b'c' | b'C' | b'p' | b'l' | b'd' => return None,
                _ => parser.invalid(c),
            }
        }
    }
    if bad && list_path.is_some() { return None; }
    if bad || list_path.is_none() && parser.free.is_empty() { usage(); }
    if !matches!(o.format, HUMAN | TYPE | ENCODING | MIME | EXT | APPLE) || parser.free.contains(&b"-".as_slice()) { return None; }
    let mut batch = Batch::default();
    if let Some(p) = list_path {
        let Some(s) = sys::do_stat(p, true) else {
            let e = sys::errno();
            if !matches!(e, 2 | 13 | 20 | 36 | 40) { return None; }
            let _ = sys::write_all(2, &[&b"file: Cannot open `"[..], p, b"' (", &sys::strerr(e), b")\n"].concat());
            return Some(1);
        };
        if s.mode & sys::S_IFMT != sys::S_IFREG || s.size < 0 || s.size > 1 << 20 { return None; }
        let mut list = Vec::new();
        Input::open(p, s).ok()?.read(0, s.size as usize, &mut list)?;
        if !list.is_empty() {
            if list.contains(&0) { return None; }
            let names: Vec<_> = list.strip_suffix(b"\n").unwrap_or(&list).split(|&c| c == b'\n').take(16385).collect();
            if names.len() > 16384 || names.contains(&b"-".as_slice()) { return None; }
            batch.group(&o, &names, true)?;
        }
    }
    if o.brief == 2 && parser.free.len() > 1 { o.brief = 0; }
    if batch.status == 0 { batch.group(&o, &parser.free, false)?; }
    let mut pos = 0;
    for end in batch.lines.into_iter().chain(core::iter::once(batch.out.len())) {
        if sys::write_all(1, &batch.out[pos..end]).is_err() { return Some(1); }
        pos = end;
    }
    Some(batch.status)
}

#[derive(Default)]
struct Batch {
    out: Vec<u8>, lines: Vec<usize>, status: i32, buf: Vec<u8>, desc: Vec<u8>,
}
impl Batch {
    fn group(&mut self, o: &Opt, names: &[&[u8]], list: bool) -> Option<()> {
        let width = if o.brief != 0 { 0 } else { names.iter().map(|n| display(n, o.raw, None)).max().unwrap_or(0) };
        for &p in names {
            if self.out.len() > STAGE || p.len() > 4096 { return None; }
            if width > 0 && !(list && o.flush && p.is_empty()) {
                let w = display(p, o.raw, Some(&mut self.out));
                if o.nul != 0 { self.out.push(0); }
                if o.nul < 2 {
                    self.out.extend(o.separator);
                    let pad = if o.nopad || list && o.flush { 0 } else { width - w };
                    self.out.resize(self.out.len() + pad + 1, b' ');
                }
            }
            self.desc.clear();
            let err = describe(p, o, &mut self.buf, &mut self.desc)?;
            if err { self.status = 1; self.out.extend(b"ERROR: "); }
            if err || o.raw || self.desc.iter().all(|&c| matches!(c, 32..=126)) { self.out.extend(&self.desc); }
            else { escape(&self.desc, &mut self.out); }
            self.out.push(if o.nul > 1 { 0 } else { b'\n' });
            if o.flush { self.lines.push(self.out.len()); }
        }
        Some(())
    }
}

fn octal(c: u8, out: &mut Vec<u8>) { out.extend([b'\\', b'0' + (c >> 6), b'0' + (c >> 3 & 7), b'0' + (c & 7)]); }
fn display(mut name: &[u8], raw: bool, mut out: Option<&mut Vec<u8>>) -> usize {
    if name.iter().all(|&c| matches!(c, 32..=126)) {
        if let Some(b) = out { b.extend(name); }
        return name.len();
    }
    let utf8 = locale::cur(0).utf8;
    let mut width = 0;
    while !name.is_empty() {
        let (ch, n) = locale::decode(name, 0, utf8);
        let invalid = n == 1 && name[0] >= 128;
        let print = !invalid && locale::is(8, ch);
        width += if invalid || !raw && !print { 4 } else { locale::width(ch).max(1) };
        if let Some(b) = &mut out {
            if print || raw { b.extend(&name[..n]); } else { octal(ch as u8, b); }
        }
        name = &name[n..];
    }
    width
}
fn escape(mut s: &[u8], out: &mut Vec<u8>) {
    let utf8 = locale::cur(0).utf8 && core::str::from_utf8(s).is_ok();
    while !s.is_empty() {
        let (ch, n) = locale::decode(s, 0, utf8);
        if (utf8 || ch < 128) && locale::is(8, ch) { out.extend(&s[..n]); }
        else { for &c in &s[..n] { octal(c, out); } }
        s = &s[n..];
    }
}

struct Input { fd: i32, size: usize, mode: u32 }
impl Drop for Input { fn drop(&mut self) { unsafe { sys::close(self.fd); } } }
impl Input {
    fn open(p: &[u8], s: sys::Stat) -> Result<Input, i32> {
        let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), sys::O_CLOEXEC | 0o4000 | 0o400, 0) }; // nonblocking, no controlling tty
        if fd < 0 { return Err(sys::errno()); }
        let file = Input { fd, size: s.size as usize, mode: s.mode };
        let t = sys::do_fstat(fd).ok_or(0)?;
        if t.mode & sys::S_IFMT != sys::S_IFREG || (s.dev, s.ino, s.size, s.mode) != (t.dev, t.ino, t.size, t.mode) { return Err(0); }
        // Kernel interfaces can report a regular file with no allocated blocks.
        // Only sample an empty or sparse file on a known storage filesystem.
        if t.blocks == 0 {
            let mut fs = [0u64; 15];
            if unsafe { rt::call(138, fd as usize, fs.as_mut_ptr() as usize, 0, 0, 0, 0) } != 0 ||
                !matches!(fs[0], 0xef53 | 0x9123683e | 0x58465342 | 0x01021994 | 0x794c7630 | 0x858458f6 | 0xf2f52010) { return Err(0); }
        }
        Ok(file)
    }
    fn read(&self, off: usize, n: usize, buf: &mut Vec<u8>) -> Option<()> {
        buf.clear();
        self.append(off, n, buf)
    }
    fn append(&self, off: usize, n: usize, buf: &mut Vec<u8>) -> Option<()> {
        if n > BYTES || off.checked_add(n)? > self.size { return None; }
        let len = buf.len();
        buf.reserve(n);
        // pread64 never advances a shared descriptor. Expose only initialized bytes.
        let r = unsafe { rt::call(17, self.fd as usize, buf.as_mut_ptr().add(len) as usize, n, off, 0, 0) };
        if r != n as isize { return None; }
        unsafe { buf.set_len(len + n); }
        Some(())
    }
}

struct Kind(&'static str, &'static str, &'static str);
fn kind(mime: &'static str) -> Kind { Kind(mime, "???", "UNKNUNKN") }
#[inline(never)]
fn starts(s: &[u8], patterns: &[&[u8]]) -> bool { patterns.iter().any(|p| s.starts_with(p)) }

fn render(o: &Opt, d: &mut Vec<u8>, k: Kind, enc: &str) {
    if o.format == HUMAN { return; }
    d.clear();
    if o.format & TYPE != 0 { d.extend(k.0.as_bytes()); }
    if o.format == MIME { d.extend(b"; charset="); }
    if o.format & ENCODING != 0 { d.extend(enc.as_bytes()); }
    if o.format == EXT { d.extend(k.1.as_bytes()); }
    if o.format == APPLE { d.extend(k.2.as_bytes()); }
}

fn describe(p: &[u8], o: &Opt, buf: &mut Vec<u8>, d: &mut Vec<u8>) -> Option<bool> {
    let Some(s) = sys::do_stat(p, o.follow) else {
        let e = sys::errno();
        if !matches!(e, 2 | 13 | 20 | 36 | 40) { return None; }
        d.extend(if o.error { b"cannot stat `" } else { b"cannot open `" });
        d.extend(p); d.extend(b"' ("); d.extend(sys::strerr(e)); d.push(b')');
        return Some(o.error);
    };
    let f = s.mode & sys::S_IFMT;
    let silent = matches!(o.format, EXT | APPLE);
    if o.format == HUMAN && s.mode & 0o7000 != 0 {
        for (bit, label) in [(0o4000, "setuid"), (0o2000, "setgid"), (0o1000, "sticky")] {
            if s.mode & bit != 0 { d.extend(label.as_bytes()); d.extend(b", "); }
        }
    }
    if f == sys::S_IFREG && (s.size != 0 || o.special) && !d.is_empty() { d.truncate(d.len() - 2); d.push(b' '); }
    let mime = match f {
        0o120000 => {
            let target = path::readlink(p).ok()?;
            if let Some(t) = sys::do_stat(p, true) {
                if silent {
                    if t.mode & sys::S_IFMT != sys::S_IFREG { return None; }
                    return describe(p, &Opt { follow: true, ..*o }, buf, d);
                }
            } else {
                let e = sys::errno();
                if o.format & TYPE != 0 { d.extend(b"inode/symlink"); return Some(false); }
                if o.format == ENCODING { d.extend(b"(null)"); return Some(true); }
                d.extend(b"broken symbolic link to "); d.extend(target);
                if o.error { d.extend(b" ("); d.extend(sys::strerr(e)); d.push(b')'); }
                return Some(o.error);
            }
            d.extend(b"symbolic link to "); d.extend(target);
            "inode/symlink"
        }
        sys::S_IFDIR if silent => {
            if unsafe { sys::access(sys::cstr(p).as_ptr(), 4) } != 0 { return None; }
            d.extend(b"cannot read `"); d.extend(p); d.extend(b"' (Is a directory)");
            return Some(true);
        }
        sys::S_IFDIR => { d.extend(b"directory"); "inode/directory" }
        sys::S_IFIFO if !silent && !o.special => { d.extend(b"fifo (named pipe)"); "inode/fifo" }
        0o140000 if !silent => { d.extend(b"socket"); "inode/socket" }
        0o020000 | 0o060000 if !silent && !o.special => {
            let dev = s.rdev;
            let major = (dev >> 8 & 0xfff) | (dev >> 32 & 0xfffff000);
            let minor = (dev & 255) | (dev >> 12 & 0xffffff00);
            let chr = f == 0o020000;
            put!(d, "{} special ({major}/{minor})", if chr { "character" } else { "block" });
            if chr { "inode/chardevice" } else { "inode/blockdevice" }
        }
        sys::S_IFREG if s.size == 0 && !o.special => { d.extend(b"empty"); "inode/x-empty" }
        sys::S_IFREG if s.size >= 0 => {
            match Input::open(p, s) {
                Ok(file) if d.is_empty() => identify(&file, o, buf, d)?,
                Ok(file) => {
                    let mut body = Vec::new();
                    identify(&file, o, buf, &mut body)?;
                    if [b"ASCII text".as_slice(), b"ISO-8859 text", b"Non-ISO extended-ASCII text", b"Unicode text, UTF-8", b"Unicode text, UTF-16"]
                        .iter().any(|p| body.starts_with(p)) { d.extend(b", "); }
                    d.extend(body);
                }
                Err(13) => {
                    let path = sys::cstr(p);
                    if unsafe { sys::access(path.as_ptr(), 2) } == 0 { d.extend(b"writable, "); }
                    if unsafe { sys::access(path.as_ptr(), 1) } == 0 { d.extend(b"executable, "); }
                    d.extend(b"regular file, no read permission");
                }
                Err(_) => return None,
            }
            return Some(false);
        }
        _ => return None,
    };
    render(o, d, kind(mime), "binary");
    Some(false)
}

fn identify(file: &Input, o: &Opt, buf: &mut Vec<u8>, d: &mut Vec<u8>) -> Option<()> {
    let size = file.size.min(o.bytes);
    if size < 2 {
        let mime = if size == 0 { d.extend(b"empty"); "application/x-empty" }
            else { d.extend(b"very short file (no magic)"); "application/octet-stream" };
        render(o, d, kind(mime), "binary");
        return Some(());
    }
    file.read(0, size.min(4096), buf)?;
    if o.unzip && !o.no_compress && archive::compressed(buf) { return None; }
    if !o.no_soft && buf.starts_with(b"\x7fELF") {
        if !o.keep && buf.len() == size && buf[4..].iter().all(|&c| c == 0) {
            d.extend(b"ELF");
            if size >= 5 { d.extend(b" invalid class"); }
            if size >= 6 { d.extend(b" invalid byte order"); }
            if size >= 8 { d.extend(b" (SYSV)"); }
            if size >= 6 && !o.no_elf { d.extend(b", unknown class 0"); }
            let enc = if o.no_encoding || size > 4 { "binary" } else { "ebcdic" };
            render(o, d, kind(if o.no_text { "application/octet-stream" } else { "text/plain" }), enc);
            return Some(());
        }
        let k = elf::identify(file, o, buf, d)?;
        render(o, d, k, "binary");
        return Some(());
    }
    if size > buf.len() {
        let json = !o.no_json && matches!(buf.trim_ascii_start().first(), Some(b'{' | b'[') | None);
        let n = if json { size } else { size.min(SAMPLE) };
        file.append(buf.len(), n - buf.len(), buf)?;
    }
    let enc = text::encoding(&buf[..buf.len().min(o.encoding)])?;
    let charset = if o.no_encoding { "binary" } else { enc.mime };
    if o.format == ENCODING {
        if o.keep { return None; }
        d.extend(charset.as_bytes());
        return Some(());
    }
    if size > buf.len() && buf[0] == 0 && rt::count(buf, 0) == buf.len() {
        let mut off = buf.len();
        while off < size {
            file.read(off, SAMPLE.min(size - off), buf)?;
            if rt::count(buf, 0) != buf.len() { return None; }
            off += buf.len();
        }
        d.extend(b"data");
        render(o, d, kind("application/octet-stream"), charset);
        return Some(());
    }
    if o.encoding < SAMPLE && o.encoding < buf.len() && !o.no_soft && enc.is_text() &&
        buf[o.encoding..].iter().any(|&c| c < 32 && !c.is_ascii_whitespace()) { return None; }
    let k = if let Some(k) = structured::identify(file, buf, size, o, enc, d)? { k }
        else if o.no_soft { text::plain(buf, size, o, enc, d)? }
        else { media::identify(file, buf, size, o, enc, d)? };
    render(o, d, k, charset);
    Some(())
}

fn bytes<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> { b.get(at..)?.get(..N)?.try_into().ok() }
fn le16(b: &[u8], at: usize) -> Option<usize> { Some(u16::from_le_bytes(bytes(b, at)?) as usize) }
fn le32(b: &[u8], at: usize) -> Option<usize> { Some(u32::from_le_bytes(bytes(b, at)?) as usize) }
fn be16(b: &[u8], at: usize) -> Option<usize> { Some(u16::from_be_bytes(bytes(b, at)?) as usize) }
fn be32(b: &[u8], at: usize) -> Option<usize> { Some(u32::from_be_bytes(bytes(b, at)?) as usize) }
