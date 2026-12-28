#![deny(unsafe_code)]
// The RFC 4648 encodings share one bit stream. Z85 has 32-bit words and base58 one integer per file.
use super::*;
use Code::*;

#[derive(Clone, Copy, PartialEq)]
enum Code { Base64, Url, Base58, Base32, Hex32, Hex, Msb, Lsb, Z85 }
const CODES: &[Code] = &[Base64, Url, Base58, Base32, Hex32, Hex, Msb, Lsb, Z85];
const INVALID: u8 = 255;
const PAD: u8 = 254;
const SKIP: u8 = 253;
const BLOCK: usize = 30 * 1024;

impl Code {
    fn alphabet(self) -> &'static [u8] {
        match self {
            Base64 => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
            Url => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
            Base58 => b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz",
            Base32 => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567",
            Hex32 => b"0123456789ABCDEFGHIJKLMNOPQRSTUV",
            Hex => b"0123456789ABCDEF",
            Msb | Lsb => b"01",
            Z85 => b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?&<>()[]{}@%$#",
        }
    }
    fn bits(self) -> usize { match self { Base64 | Url => 6, Base32 | Hex32 => 5, Hex => 4, Msb | Lsb => 1, _ => 0 } }
    /// Raw bytes and digits per group.
    fn group(self) -> (usize, usize) { match self { Base64 | Url => (3, 4), Base32 | Hex32 => (5, 8), Hex => (1, 2), Msb | Lsb => (1, 8), Z85 => (4, 5), Base58 => unreachable!() } }
    fn table(self, ignore: bool) -> [u8; 256] {
        let mut t = [if ignore { SKIP } else { INVALID }; 256];
        for (i, &c) in self.alphabet().iter().enumerate() { t[c as usize] = i as u8; }
        t[b'\n' as usize] = SKIP;
        if self.bits() >= 5 { t[b'=' as usize] = PAD; }
        if self == Hex { for c in b'a'..=b'f' { t[c as usize] = c - b'a' + 10; } }
        // The GNU hex decoder translates to ordinary base32, leaving W-Z unchanged.
        if self == Hex32 && !ignore { for c in b'W'..=b'Z' { t[c as usize] = c - b'A'; } }
        if self == Z85 { t[0] = INVALID; }
        t
    }
}

fn wrap_size(arg: &[u8]) -> usize {
    let s = trim_space(arg);
    let digits = s.strip_prefix(b"+").or_else(|| s.strip_prefix(b"-")).unwrap_or(s);
    let n = digits.iter().try_fold(0usize, |n, &d| d.is_ascii_digit().then(|| n.saturating_mul(10).saturating_add((d - b'0') as usize)));
    match n {
        Some(n) if !digits.is_empty() && (n == 0 || !s.starts_with(b"-")) => if n > isize::MAX as usize { 0 } else { n },
        _ => die(1, &[b"invalid wrap size: ", &quoted(arg)]),
    }
}

pub(super) fn run(args: &[&'static [u8]]) -> i32 {
    const DECODE: Long = Long("decode", b'd' as u32, 0);
    const WRAP: Long = Long("wrap", b'w' as u32, 1);
    const IGNORE: Long = Long("ignore-garbage", b'i' as u32, 0);
    const COMMON: &[Long] = &[DECODE, WRAP, IGNORE, Long("help", 256, 0), Long("version", 257, 0)];
    const ALL: &[Long] = &[DECODE, WRAP, IGNORE, Long("base64", 258, 0), Long("base64url", 259, 0), Long("base58", 260, 0),
        Long("base32", 261, 0), Long("base32hex", 262, 0), Long("base16", 263, 0), Long("base2msbf", 264, 0), Long("base2lsbf", 265, 0),
        Long("z85", 266, 0), Long("help", 256, 0), Long("version", 257, 0)];
    let name = cli::base(args[0]);
    let mut code = match name { b"base64" => Some(Base64), b"base32" => Some(Base32), _ => None };
    let mut o = Options::new(args, b"w", b"", if code.is_none() { ALL } else { COMMON }, usage1);
    let (mut decoding, mut ignore, mut width) = (false, false, 76);
    while let Some((c, v)) = o.next() {
        match c {
            256 => {
                write(&[&b"Usage: "[..], name, b" [OPTION]... [FILE]\nEncode FILE or standard input (-) to standard output.\n"].concat());
                if name == b"basenc" { write(b"Choose --base64, --base64url, --base58, --base32, --base32hex, --base16, --base2msbf, --base2lsbf or --z85.\n"); }
                return help(b"  -d, --decode          decode instead\n  -i, --ignore-garbage  skip non-alphabet bytes while decoding\n  -w, --wrap=COLS       line length (default 76, 0 for no line breaks)\n");
            }
            257 => return about(),
            258..=266 => code = Some(CODES[c as usize - 258]),
            _ if c == b'd' as u32 => decoding = true,
            _ if c == b'i' as u32 => ignore = true,
            _ if c == b'w' as u32 => width = wrap_size(v.unwrap()),
            _ => o.invalid(c),
        }
    }
    let Some(code) = code else { say(&[b"missing encoding type"]); usage1(); };
    if let Some(f) = o.free.get(1) { say(&[b"extra operand ", &quoted(f)]); usage1(); }
    let file = o.free.first().copied().unwrap_or(b"-");
    let fd = open(file).unwrap_or_else(|e| die(1, &[&prefix(file), b": ", &sys::strerr(e)]));
    if code == Base58 { base58::run(fd, decoding, ignore, width); }
    else if decoding { decode(fd, code, ignore, name); }
    else { encode(fd, code, width); }
    if sys::close(fd) < 0 {
        let e = sys::errno();
        if file == b"-" { die(1, &[b"closing standard input: ", &sys::strerr(e)]); }
        die(1, &[&prefix(file), b": ", &sys::strerr(e)]);
    }
    0
}

/// Fill even on short pipe reads. An unfinished digit group can precede the new input.
fn fill(fd: i32, v: &mut Vec<u8>, size: usize) -> Result<bool, i32> {
    let end = v.len() + size;
    while v.len() != end {
        if sys::read_more(fd, v, end - v.len())? == 0 { return Ok(true); }
    }
    Ok(false)
}

struct Lines { width: usize, col: usize, buf: Vec<u8> }
impl Lines {
    fn new(width: usize) -> Self { Self { width, col: 0, buf: vec![] } }
    fn put(&mut self, mut s: &[u8], end: Result<bool, i32>) {
        let emit = |b: &[u8]| { if let Err(e) = end { read_error(b, e); } write(b); };
        if self.width == 0 { return emit(s); }
        let out = &mut self.buf;
        out.clear();
        out.reserve(s.len() + s.len() / self.width + 2);
        while !s.is_empty() {
            if self.col == self.width { out.push(b'\n'); self.col = 0; }
            let n = s.len().min(self.width - self.col);
            out.extend_from_slice(&s[..n]);
            self.col += n;
            s = &s[n..];
        }
        if end != Ok(false) && self.col > 0 { out.push(b'\n'); }
        emit(out);
    }
}

fn encode(fd: i32, code: Code, width: usize) {
    let (raw, digits) = code.group();
    let bits = code.bits();
    let alphabet = code.alphabet();
    let mut lines = Lines::new(width);
    let (mut input, mut output) = (vec![], vec![]);
    loop {
        input.clear();
        let end = fill(fd, &mut input, BLOCK);
        if code == Z85 && input.len() % 4 != 0 { die(1, &[b"invalid input (length must be multiple of 4 characters)"]); }
        output.resize(input.len().div_ceil(raw) * digits, 0);
        let mut i = 0;
        #[expect(unsafe_code, reason = "AVX-512 dispatch after CPU and OS checks")]
        if bits > 0 && rt::has(2) && input.len() >= 64 { i = unsafe { wide::encode(&input, &mut output, code) }; }
        for (src, dst) in input[i..].chunks(raw).zip(output[i / raw * digits..].chunks_mut(digits)) {
            if code == Z85 {
                let mut n = u32::from_be_bytes(src.try_into().unwrap());
                for d in dst.iter_mut().rev() { *d = alphabet[(n % 85) as usize]; n /= 85; }
            } else {
                let mut n = 0u32;
                let mut left = 0;
                let mut k = 0;
                for &b in src {
                    n = n << 8 | (if code == Lsb { b.reverse_bits() } else { b }) as u32;
                    left += 8;
                    while left >= bits { left -= bits; dst[k] = alphabet[(n >> left) as usize & (alphabet.len() - 1)]; k += 1; }
                }
                if left > 0 { dst[k] = alphabet[(n << (bits - left)) as usize & (alphabet.len() - 1)]; k += 1; }
                dst[k..].fill(b'=');
            }
        }
        lines.put(&output, end);
        if end != Ok(false) { break; }
    }
}

/// Translate and drop newlines (and junk with -i) in place. Non-ASCII bytes all have the same mapping.
fn translate(b: &mut [u8], t: &[u8; 256]) -> usize {
    let (mut i, mut j) = (0, 0);
    #[expect(unsafe_code, reason = "AVX-512 dispatch after CPU and OS checks")]
    if rt::has(2) && b.len() >= 64 { (i, j) = unsafe { wide::translate(b, t) }; }
    while i < b.len() {
        let d = t[b[i] as usize];
        if d != SKIP { b[j] = d; j += 1; }
        i += 1;
    }
    j
}

fn decode(fd: i32, code: Code, ignore: bool, name: &[u8]) {
    let (raw, digits) = code.group();
    let t = code.table(ignore);
    let url = code == Url && !ignore;
    // Match read-ahead on malformed input. basenc sizes its reads for 4200 output bytes.
    let size = match name { b"base64" => 4096, b"base32" => 8192, _ => 4200 / raw * digits };
    let mut input = Vec::with_capacity(size + digits);
    // Reuse the decoded buffer, including a final full vector store.
    let mut output = vec![0; 4096 + (size + digits).div_ceil(digits) * raw + 32];
    let mut used = 0;
    loop {
        let start = input.len();
        let end = fill(fd, &mut input, size).unwrap_or_else(|e| read_error(&output[..used], e));
        let new = &mut input[start..];
        // A + or / invalidates the entire URL block.
        if url && (rt::memchr(new, b'+').is_some() || rt::memchr(new, b'/').is_some()) { failure(&output[..used], true, &[b"invalid input"]); }
        let n = start + translate(new, &t);
        let ready = if end { n } else { n - n % digits };
        let s = &input[..ready];
        let pending = used;
        #[expect(unsafe_code, reason = "AVX-512 dispatch after CPU and OS checks")]
        let i = if code == Z85 { decode85(s, &mut output[pending..]) }
            else if rt::has(2) && s.len() >= 64 { unsafe { wide::decode(s, &mut output[pending..], code) } }
            else { 0 };
        used += i / digits * raw;
        for group in s[i..].chunks(digits) {
            let (count, ok) = unpack(code, group, &mut output[used..used + raw]);
            used += count;
            if !ok {
                let buffered = used < 4096 || used == 4096 && (pending > 0 || count > 0 && group.len() < digits);
                failure(&output[..used], buffered, &[b"invalid input"]);
            }
        }
        if end || used >= 4096 { write(&output[..used]); used = 0; }
        if end { break; }
        input.copy_within(ready..n, 0);
        input.truncate(n - ready);
    }
}

#[cold]
fn read_error(prefix: &[u8], e: i32) -> ! {
    failure(prefix, prefix.len() < 4096, &[b"read error: ", &sys::strerr(e)])
}

// A buffered prefix is flushed after GNU's diagnostic. A full write can fail first.
#[cold]
fn failure(prefix: &[u8], buffered: bool, message: &[&[u8]]) -> ! {
    if !buffered { write(prefix); die(1, message); }
    say(message);
    if let Err(e) = sys::write_all(1, prefix) {
        if e == 9 && sys::fcntl(1, 3, 0) < 0 { die(1, &[b"write error: ", &sys::strerr(e)]); }
        die(1, &[b"write error"]);
    }
    cli::exit(1)
}

fn decode85(input: &[u8], out: &mut [u8]) -> usize {
    let mut used = 0;
    for (s, d) in input.chunks_exact(5).zip(out.chunks_exact_mut(4)) {
        let [a, b, c, d3, e] = <[u8; 5]>::try_from(s).unwrap();
        if (a | b | c | d3 | e) & 128 != 0 { break; }
        let n = a as u64 * 85u64.pow(4) + b as u64 * 85u64.pow(3) + c as u64 * 85*85 + d3 as u64 * 85 + e as u64;
        if n > u32::MAX as u64 { break; }
        d.copy_from_slice(&(n as u32).to_be_bytes());
        used += 5;
    }
    used
}

/// Output whole bytes even when a later digit in this group is bad.
fn unpack(code: Code, s: &[u8], dst: &mut [u8]) -> (usize, bool) {
    if code == Z85 { return (0, false); }
    let bits = code.bits();
    if bits == 5 && s.len() < 8 && s.last() == Some(&PAD) { return (0, false); }
    let (mut n, mut left, mut used) = (0u32, 0, 0);
    for (i, &d) in s.iter().enumerate() {
        if d >= PAD {
            if d != PAD || i == 0 || s.len() != code.group().1 || !s[i..].iter().all(|&x| x == PAD) { return (used, false); }
            break;
        }
        n = n << bits | d as u32;
        left += bits;
        if left >= 8 {
            left -= 8;
            let b = (n >> left) as u8;
            dst[used] = if code == Lsb { b.reverse_bits() } else { b };
            used += 1;
        }
    }
    (used, left < bits && n & ((1 << left) - 1) == 0)
}

mod base58;
mod wide;
