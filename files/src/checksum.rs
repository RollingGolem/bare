// GNU cksum and the commands it subsumes.
use crate::*;
use bare::cli::{Long, Options, Out};

mod check;
mod hash;
mod sha;
mod md5;
mod blake;
mod sha3;
mod crc;

#[derive(Clone, Copy, PartialEq)]
enum Kind { Bsd, Sysv, Crc, Crc32b, Md5, Sha1, Sha224, Sha256, Sha384, Sha512, Sha2, Sha3, Blake, Sm3 }
use Kind::*;

const KINDS: &[Kind] = &[Bsd, Sysv, Crc, Crc32b, Md5, Sha1, Sha224, Sha256, Sha384, Sha512, Sha2, Sha3, Blake, Sm3];
impl Kind {
    fn name(self) -> &'static [u8] {
        match self {
            Bsd => b"BSD", Sysv => b"SYSV", Crc => b"CRC", Crc32b => b"CRC32B", Md5 => b"MD5", Sha1 => b"SHA1",
            Sha224 => b"SHA224", Sha256 => b"SHA256", Sha384 => b"SHA384", Sha512 => b"SHA512",
            Sha2 => b"SHA2", Sha3 => b"SHA3", Blake => b"BLAKE2b", Sm3 => b"SM3",
        }
    }
    fn size(self) -> usize { match self { Bsd | Sysv => 2, Crc | Crc32b => 4, Md5 => 16, Sha1 => 20, Sha224 => 28, Sha256 | Sm3 => 32, Sha384 => 48, _ => 64 } }
    fn legacy(self) -> bool { matches!(self, Bsd | Sysv | Crc | Crc32b) }
    fn digest(self, n: usize) -> Option<Digest> {
        let kind = match self {
            Sha2 => match n { 28 => Sha224, 32 => Sha256, 48 => Sha384, 64 => Sha512, _ => return None },
            Sha3 if matches!(n, 28 | 32 | 48 | 64) => Sha3,
            Blake if (1..=64).contains(&n) => Blake,
            _ if self.size() == n => self,
            _ => return None,
        };
        Some(Digest { kind, n })
    }
}
#[derive(Clone, Copy)]
struct Digest { kind: Kind, n: usize }

macro_rules! options {
    ($($more:expr),*) => { &[
        Long("length", b'l' as u32, 1), Long("check", b'c' as u32, 0), Long("ignore-missing", 256, 0),
        Long("quiet", 257, 0), Long("status", 258, 0), Long("warn", b'w' as u32, 0), Long("strict", 259, 0),
        Long("tag", 260, 0), Long("zero", b'z' as u32, 0), $($more,)*
        Long("binary", b'b' as u32, 0), Long("text", b't' as u32, 0), Long("help", 265, 0), Long("version", 266, 0),
    ] }
}
const COMMON: &[Long] = options!();
const CKSUM: &[Long] = options!(Long("algorithm", b'a' as u32, 1), Long("base64", 261, 0), Long("debug", 262, 0), Long("raw", 263, 0), Long("untagged", 264, 0));
const SUM: &[Long] = &[Long("sysv", b's' as u32, 0), Long("help", 265, 0), Long("version", 266, 0)];

#[derive(Default, PartialEq)]
enum Report { #[default] All, Quiet, Status, Warn }
#[derive(Default)]
struct Flags {
    check: bool, ignore: bool, strict: bool, report: Report, zero: bool, tag: bool, binary: bool,
    base64: bool, raw: bool, debug: bool, cksum: bool, auto: bool,
}

fn help(tool: &[u8]) {
    cli::write(&[b"Usage: ", cli::name(), b" [OPTION]... [FILE]...\nRead each FILE, or standard input for - or no FILE.\n"].concat());
    if tool == b"sum" {
        cli::write(b"  -r                  BSD sum, 1024-byte blocks (default)\n  -s, --sysv          System V sum, 512-byte blocks\n");
        return;
    }
    if tool == b"cksum" {
        cli::write(b"  -a, --algorithm=TYPE   crc (default), crc32b, bsd, sysv, md5, sha1, sha2,\n                         sha224, sha256, sha384, sha512, sha3, blake2b, sm3\n      --raw              output only the digest bytes for one file\n      --base64           use base64 instead of hex\n      --untagged         omit the algorithm name\n      --debug            report hardware support\n");
    }
    if matches!(tool, b"b2sum" | b"cksum") {
        cli::write(b"  -l, --length=BITS      BLAKE2b (8 to 512 in steps of 8), SHA2 or SHA3 (224, 256, 384, 512)\n");
    }
    cli::write(b"  -b, --binary        mark files as binary\n  -t, --text          mark files as text\n      --tag           include the algorithm name (default for cksum)\n  -z, --zero          end with NUL and leave names unescaped\n  -c, --check         verify the files listed in each FILE\n      --ignore-missing  skip missing files\n      --quiet         omit successful checks\n      --status        report the result by exit status\n      --strict        fail for malformed lines\n  -w, --warn          identify malformed lines\n");
}

fn quoted(s: &[u8]) -> Vec<u8> { let mut v = vec![]; quote(s, Style::Locale, &mut v); v }
fn algorithm(s: &[u8]) -> Kind {
    if let Some(k) = KINDS.iter().find(|k| k.name().iter().map(u8::to_ascii_lowercase).eq(s.iter().copied())) { return *k; }
    say(&[b"invalid argument ", &quoted(s), b" for ", &cli::quote(b"--algorithm")]);
    let mut m = b"Valid arguments are:\n".to_vec();
    for k in KINDS { m.extend(b"  - "); m.extend(cli::quote(&k.name().to_ascii_lowercase())); m.push(b'\n'); }
    let _ = sys::write_all(2, &m);
    usage1()
}
fn length(s: &[u8]) -> u64 {
    let mut d = s;
    while matches!(d, [b' ' | 9..=13, ..]) { d = &d[1..]; }
    let neg = d.starts_with(b"-");
    if neg || d.starts_with(b"+") { d = &d[1..]; }
    if d.is_empty() || !d.iter().all(u8::is_ascii_digit) { die(1, &[b"invalid length: ", &quoted(s)]); }
    let bits = d.iter().fold(0u64, |a, c| a.saturating_mul(10).saturating_add((c - b'0') as u64));
    if neg && bits != 0 { die(1, &[b"invalid length: ", &quoted(s), b": ", &sys::strerr(75)]); }
    bits
}
fn choose(k: Kind, requested: Option<(&[u8], u64)>, check: bool) -> Digest {
    let mut n = k.size();
    if let Some((s, bits)) = requested {
        match k {
            Sha2 | Sha3 if !matches!(bits, 224 | 256 | 384 | 512) => {
                say(&[b"invalid length: ", &quoted(s)]);
                die(1, &[b"digest length for ", &cli::quote(k.name()), b" must be 224, 256, 384, or 512"]);
            }
            Blake if bits > 512 || bits % 8 != 0 => {
                say(&[b"invalid length: ", &quoted(s)]);
                if bits > 512 { die(1, &[b"maximum digest length for ", &cli::quote(k.name()), b" is 512 bits"]); }
                die(1, &[b"length is not a multiple of 8"]);
            }
            _ if bits == 0 => {}
            Sha2 | Sha3 | Blake => n = bits as usize / 8,
            _ => die(1, &[b"--length is only supported with --algorithm blake2b, sha2, or sha3"]),
        }
    } else if !check && matches!(k, Sha2 | Sha3) {
        die(1, &[b"--algorithm=", &k.name().to_ascii_lowercase(), b" requires specifying --length 224, 256, 384, or 512"]);
    }
    if check { Digest { kind: k, n } } else { k.digest(n).unwrap() }
}

fn invalid(m: &[u8]) -> ! { say(&[m]); usage1() }
pub fn main(args: &[&'static [u8]]) -> i32 {
    let tool = cli::base(args[0]);
    let mut k = match tool {
        b"sum" => Bsd, b"cksum" => Crc, b"md5sum" => Md5, b"b2sum" => Blake, b"sha1sum" => Sha1,
        b"sha224sum" => Sha224, b"sha256sum" => Sha256, b"sha384sum" => Sha384, b"sha512sum" => Sha512,
        _ => return 1,
    };
    let (needs, long): (&[u8], _) = match k { Bsd => (b"", SUM), Crc => (b"al", CKSUM), Blake => (b"l", COMMON), _ => (b"", &COMMON[1..]) };
    let mut o = Options::new(args, needs, b"", long, usage1);
    let mut f = Flags { cksum: k == Crc, auto: k == Crc, ..Flags::default() };
    let (mut requested, mut tag, mut binary) = (None, None, None);
    while let Some((c, a)) = o.next() {
        match c {
            265 => { help(tool); return 0; }
            266 => return about(),
            _ if tool == b"sum" => k = match c as u8 { b's' => Sysv, b'r' => Bsd, _ => o.invalid(c) },
            256 => f.ignore = true, 257 => f.report = Report::Quiet, 258 => f.report = Report::Status, 259 => f.strict = true,
            260 => tag = Some(true), 261 => f.base64 = true, 262 => f.debug = true, 263 => f.raw = true, 264 => tag = Some(false),
            _ => match c as u8 {
                b'a' if f.cksum => { k = algorithm(a.unwrap()); f.auto = false; }
                b'l' if a.is_some() => { let s = a.unwrap(); requested = Some((s, length(s))); }
                b'b' | b't' => binary = Some(c as u8 == b'b'), b'c' => f.check = true, b'w' => f.report = Report::Warn,
                b'z' => f.zero = true, _ => o.invalid(c),
            }
        }
    }
    let digest = choose(k, requested, f.check);
    if f.check && !f.auto && k.legacy() { die(1, &[b"--check is not supported with --algorithm={bsd,sysv,crc,crc32b}"]); }
    if f.base64 && f.raw { invalid(b"--base64 and --raw are mutually exclusive"); }
    f.binary = binary.unwrap_or(false);
    f.tag = tag.unwrap_or(f.cksum);
    if f.check {
        if f.zero { invalid(b"the --zero option is not supported when verifying checksums"); }
        if tag == Some(true) { invalid(b"the --tag option is meaningless when verifying checksums"); }
        if binary.is_some() { invalid(b"the --binary and --text options are meaningless when verifying checksums"); }
    } else {
        let opt: &[u8] = match f.report {
            _ if f.ignore => b"ignore-missing", Report::Quiet => b"quiet", Report::Status => b"status", Report::Warn => b"warn",
            _ if f.strict => b"strict", _ => b"",
        };
        if !opt.is_empty() { say(&[b"the --", opt, b" option is meaningful only when verifying checksums"]); usage1(); }
        if f.tag && binary == Some(false) { invalid(if f.cksum { b"--text mode is only supported with --untagged" } else { b"--tag does not support --text mode" }); }
    }
    if f.raw && o.free.len() > 1 { die(1, &[b"the --raw option is not supported with multiple files"]); }
    cli::set_name(tool);
    let named = !o.free.is_empty();
    if !named { o.free.push(b"-"); }
    let mut run = Run { input: hash::Input::new(f.debug, k), f, out: Out::new(), stdin: false, write_error: None };
    let mut ok = true;
    let mut fmt = check::Format { kind: k, reversed: None };
    for file in o.free {
        ok &= if run.f.check { run.verify(file, &mut fmt) } else { run.print(file, named, digest) };
    }
    if run.stdin && unsafe { sys::close(0) } < 0 {
        let e = sys::errno();
        run.flush_pending();
        say(&[b"standard input: ", &sys::strerr(e)]);
        ok = false;
    }
    run.out.flush();
    if let Some(e) = run.write_error {
        if e == 9 { die(1, &[b"write error: ", &sys::strerr(e)]); }
        die(1, &[b"write error"]);
    }
    !ok as i32
}

struct Run { f: Flags, input: hash::Input, out: Out, stdin: bool, write_error: Option<i32> }
impl Run {
    fn open(&mut self, name: &[u8]) -> Result<i32, i32> {
        if name == b"-" { self.stdin = true; return Ok(0); }
        let fd = open(name)?;
        if fd >= 3 { return Ok(fd); }
        // A named file must never take the place of a closed standard stream.
        unsafe {
            let n = sys::fcntl(fd, sys::F_DUPFD_CLOEXEC, 3);
            let e = sys::errno();
            sys::close(fd);
            if n < 0 { Err(e) } else { Ok(n) }
        }
    }
    // Diagnostics flush pending output. Legacy sums defer the write error to exit.
    fn flush_pending(&mut self) {
        if let Err(e) = sys::write_all(1, &self.out.buf) { self.write_error = Some(e); }
        self.out.buf.clear();
    }
    fn file(&mut self, name: &[u8], d: Digest) -> Result<hash::Value, i32> {
        let fd = self.open(name)?;
        if self.f.debug && matches!(d.kind, Crc | Crc32b) {
            self.flush_pending();
            self.input.crc.debug(d.kind == Crc32b);
            if d.kind == Crc { self.f.debug = false; }
        }
        let result = self.input.hash(fd, d);
        if fd != 0 && unsafe { sys::close(fd) } < 0 && result.is_ok() { return Err(sys::errno()); }
        result
    }
    fn error(&mut self, file: &[u8], e: i32) { self.flush_pending(); say(&[&prefix(file), b": ", &sys::strerr(e)]); }
    fn print(&mut self, file: &[u8], named: bool, d: Digest) -> bool {
        let v = match self.file(file, d) {
            Ok(v) => v,
            Err(e) => {
                if !d.kind.legacy() && self.write_error.is_some() { self.write_error = Some(e); }
                self.error(file, e);
                return false;
            }
        };
        let bytes = &v.bytes[..d.n];
        if self.f.raw { self.out.put(bytes); return true; }
        if d.kind.legacy() {
            let n = bytes.iter().fold(0u32, |a, b| a << 8 | *b as u32);
            let counts = match d.kind {
                Bsd => format!("{:05} {:5}", n, v.len.div_ceil(1024)),
                Sysv => format!("{} {}", n, v.len.div_ceil(512)),
                _ => format!("{} {}", n, v.len),
            };
            self.out.put(counts.as_bytes());
            if named { self.out.put(b" "); self.out.put(file); }
        } else {
            let escape = !self.f.zero && file.iter().any(|c| matches!(c, b'\n' | b'\r' | b'\\'));
            if escape { self.out.put(b"\\"); }
            let mut buf = [0; 128];
            let code = encode(bytes, self.f.base64, &mut buf);
            if self.f.tag {
                self.out.put(d.kind.name());
                if d.kind == Sha3 || d.kind == Blake && d.n != 64 { self.out.put(format!("-{}", d.n * 8).as_bytes()); }
                self.out.put(b" (");
            } else {
                self.out.put(code);
                self.out.put(if self.f.binary { b" *" } else { b"  " });
            }
            if escape {
                for &c in file { match c {
                    b'\n' => self.out.put(b"\\n"), b'\r' => self.out.put(b"\\r"), b'\\' => self.out.put(b"\\\\"), _ => self.out.buf.push(c),
                } }
            } else { self.out.put(file); }
            if self.f.tag { self.out.put(b") = "); self.out.put(code); }
        }
        self.out.put(if self.f.zero { b"\0" } else { b"\n" });
        if d.kind.legacy() {
            if !self.f.zero { self.flush_pending(); }
        } else {
            if !self.f.zero { self.out.flush(); }
            if let Some(e) = self.write_error { die(1, &[b"write error: ", &sys::strerr(e)]); }
        }
        true
    }
}

fn encode<'a>(b: &[u8], base64: bool, out: &'a mut [u8; 128]) -> &'a [u8] {
    if !base64 {
        let hex = b"0123456789abcdef";
        for (&c, pair) in b.iter().zip(out.as_chunks_mut::<2>().0) { pair[0] = hex[c as usize >> 4]; pair[1] = hex[c as usize & 15]; }
        return &out[..2 * b.len()];
    }
    let digits = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for (input, code) in b.chunks(3).zip(out.as_chunks_mut::<4>().0) {
        let x = u32::from_be_bytes([0, input[0], *input.get(1).unwrap_or(&0), *input.get(2).unwrap_or(&0)]) as usize;
        code[0] = digits[x >> 18];
        code[1] = digits[x >> 12 & 63];
        code[2] = if input.len() >= 2 { digits[x >> 6 & 63] } else { b'=' };
        code[3] = if input.len() == 3 { digits[x & 63] } else { b'=' };
    }
    &out[..4 * b.len().div_ceil(3)]
}

/// GNU sort -R hashes each key after a 16-byte seed.
pub(crate) fn md5_pair(seed: &[u8; 16], key: &[u8]) -> [u8; 16] {
    let mut state = md5::INIT;
    let mut tail = [0; 128];
    tail[..16].copy_from_slice(seed);
    let first = key.len().min(48);
    tail[16..16 + first].copy_from_slice(&key[..first]);
    if first == 48 {
        md5::blocks(&mut state, &tail[..64]);
        let rest = &key[48..];
        let full = rest.len() & !63;
        md5::blocks(&mut state, &rest[..full]);
        tail[..rest.len() - full].copy_from_slice(&rest[full..]);
    }
    md5::finish(&mut state, &mut tail, key.len() as u64 + 16)
}
