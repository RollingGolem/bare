use super::*;
use bare::{cli, rt, sys};

type Arg = &'static [u8];

#[derive(Default)]
struct Options {
    test: bool, quiet: usize, no_sparse: bool, names: Vec<Arg>,
}

impl Options {
    fn parse(args: &[Arg]) -> Option<Self> {
        for key in [b"XZ_DEFAULTS".as_slice(), b"XZ_OPT", b"POSIXLY_CORRECT", b"POSIX_ME_HARDER"] {
            if rt::getenv(key).is_some() { return None; }
        }
        let mut o = Self::default();
        let (mut mode, mut stdout) = match cli::base(args[0]) {
            b"xz" => (b'z', false), b"unxz" => (b'd', false), b"xzcat" => (b'd', true),
            _ => return None,
        };
        let mut options = true;
        let mut words = args[1..].iter().copied();
        while let Some(arg) = words.next() {
            if options && arg == b"--" { options = false; continue; }
            if !options || arg.len() < 2 || arg[0] != b'-' {
                if o.names.len() == 256 { return None; }
                o.names.push(arg);
                continue;
            }
            let flags: Arg = match arg {
                b"--decompress" | b"--uncompress" => b"d", b"--stdout" | b"--to-stdout" => b"c",
                b"--test" => b"t", b"--keep" => b"k", b"--quiet" => b"q", b"--no-warn" => b"Q",
                b"--force" => b"f", b"--no-sparse" => { o.no_sparse = true; continue; }
                b"--no-sync" | b"--format=xz" | b"--format=auto" => continue,
                b"--format" => b"F", b"--threads" => b"T",
                _ if arg.starts_with(b"--threads=") => { threads(&arg[10..])?; continue; }
                _ => &arg[1..],
            };
            for (i, &c) in flags.iter().enumerate() {
                match c {
                    b'd' | b't' => mode = c,
                    b'c' => stdout = true,
                    b'q' => o.quiet += 1,
                    b'k' | b'Q' | b'f' => (),
                    b'F' | b'T' => {
                        let value = if i + 1 == flags.len() { words.next()? } else { &flags[i + 1..] };
                        if c == b'T' { threads(value)?; }
                        else if !matches!(value, b"auto" | b"xz") { return None; }
                        break;
                    }
                    _ => return None,
                }
            }
        }
        if o.names.is_empty() { o.names.push(b"-"); }
        let stdin = o.names == [b"-"];
        o.test = mode == b't';
        if !o.test && (mode != b'd' || !stdout && !stdin) || !stdin && o.names.contains(&b"-".as_slice()) {
            return None;
        }
        Some(o)
    }
}

fn threads(value: &[u8]) -> Option<()> {
    let n = core::str::from_utf8(value).ok()?.parse::<u32>().ok()?;
    (n <= 16384).then_some(())
}

enum Stdin { File(i64), Pipe(Vec<u8>) }
impl Stdin {
    fn commit(self) -> bool {
        match self {
            Self::File(end) => unsafe { sys::lseek(0, end, 0) == end },
            Self::Pipe(data) => fs::consume_stdin(&data).is_ok(),
        }
    }
}

fn run(o: Options) -> Option<i32> {
    let stdout = sys::do_fstat(1)?;
    let flags = unsafe { sys::fcntl(1, 3, 0) };
    if !o.test && (flags < 0 || flags & 3 == 0 || flags & 0o44000 != 0) { return None; }
    let sparse = !o.test && !o.no_sparse && fs::kind(&stdout) == sys::S_IFREG && stdout.size == 0
        && flags & sys::O_APPEND == 0 && unsafe { sys::lseek(1, 0, 1) } == 0;
    let mut stdin = None;
    let mut output = Vec::new();
    let mut left = if o.test { MAX_SIZE } else { RETAIN };
    for name in o.names {
        let file;
        let (fd, start, st) = if name == b"-" {
            let s = sys::do_fstat(0)?;
            if fs::id(&s) == fs::id(&stdout) { return None; }
            if fs::kind(&s) == sys::S_IFIFO {
                let (data, true) = fs::peek_stdin()? else { return None };
                let mut d = Decoder::new(Input::Bytes(&data), 0, data.len(), left, if o.test { 0 } else { left })?;
                d.decode(|_, _| Some(()))?;
                if !o.test { output.push(d.into_bytes()?); }
                stdin = Some(Stdin::Pipe(data));
                break;
            }
            if fs::kind(&s) != sys::S_IFREG { return None; }
            stdin = Some(Stdin::File(s.size));
            (0, usize::try_from(unsafe { sys::lseek(0, 0, 1) }).ok()?, s)
        } else {
            let expected = sys::do_stat(name, false)?;
            if fs::kind(&expected) != sys::S_IFREG { return None; }
            let (f, st) = fs::checked_regular(name, &expected).ok()?;
            file = f;
            (file.0, 0, st)
        };
        if fs::id(&st) == fs::id(&stdout) { return None; }
        let len = usize::try_from(st.size).ok()?.checked_sub(start)?;
        let mut d = Decoder::new(Input::File(fd), start, len, left, if o.test { 0 } else { left })?;
        left -= d.decode(|_, _| Some(()))?;
        if !o.test { output.push(d.into_bytes()?); }
        let after = sys::do_fstat(fd)?;
        if (after.size, after.ctime, after.ctimensec) != (st.size, st.ctime, st.ctimensec) { return None; }
    }
    // No handoffs after this point.
    if stdin.is_some_and(|s| !s.commit()) { return Some(1); }
    for bytes in output {
        if let Err(e) = write(&bytes, sparse) {
            if o.quiet < 2 { cli::say(&[b"(stdout): Write error: ", &sys::strerr(e)]); }
            return Some(1);
        }
    }
    Some(0)
}

fn write(bytes: &[u8], sparse: bool) -> fs::Io<()> {
    if !sparse { return sys::write_all(1, bytes); }
    let mut start = 0;
    let mut pages = bytes.as_chunks::<8192>().0.iter().enumerate().peekable();
    while let Some((i, page)) = pages.next() {
        if !zero(page) { continue; }
        let at = i * 8192;
        sys::write_all(1, &bytes[start..at])?;
        start = at + 8192;
        while pages.next_if(|(_, p)| zero(&p[..])).is_some() { start += 8192; }
        if start == bytes.len() { start -= 1; }
        if unsafe { sys::lseek(1, (start - at) as i64, 1) } < 0 { return Err(sys::errno()); }
    }
    sys::write_all(1, &bytes[start..])
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    Options::parse(args).and_then(run).unwrap_or_else(|| cli::original(args))
}
