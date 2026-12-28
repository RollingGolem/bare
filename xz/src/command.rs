use super::*;
use bare::{cli, rt, sys};

type Arg = &'static [u8];
const PAGE: usize = 8192;
struct Piece { bytes: Vec<u8>, last: bool }

#[derive(Default)]
struct Options {
    test: bool, threads: usize, quiet: usize, sparse: bool, names: Vec<Arg>,
}

impl Options {
    fn parse(args: &[Arg]) -> Option<Self> {
        for key in [b"XZ_DEFAULTS".as_slice(), b"XZ_OPT", b"POSIXLY_CORRECT", b"POSIX_ME_HARDER"] {
            if rt::getenv(key).is_some() { return None; }
        }
        let mut o = Self { sparse: true, ..Self::default() };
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
                b"--force" => b"f", b"--no-sparse" => { o.sparse = false; continue; }
                b"--no-sync" | b"--format=xz" | b"--format=auto" => continue,
                b"--format" => b"F", b"--threads" => b"T",
                _ if arg.starts_with(b"--threads=") => { o.threads = threads(&arg[10..])?; continue; }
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
                        if c == b'T' { o.threads = threads(value)?; }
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

    fn read(&self, input: Input, start: usize, len: usize, limit: usize,
        blocks_left: &mut usize, output: &mut Vec<Piece>) -> Option<usize> {
        let retain = if self.test { 0 } else { limit };
        let mut d = Decoder::new(input, start, len, limit, retain)?;
        *blocks_left = blocks_left.checked_sub(d.blocks.len())?;
        let size = d.size;
        let mut workers = if self.threads == 0 { 8 } else { self.threads.min(8) };
        if size > RETAIN {
            let largest = d.blocks.iter().map(|b| b.size).max()?;
            workers = workers.min(RETAIN / largest);
        }
        // Sparse writes must keep xz's 8 KiB page boundaries across jobs.
        if self.sparse && d.blocks.iter().rev().skip(1).any(|b| b.size % PAGE != 0) { workers = 1; }
        if workers < 2 || d.blocks.len() < 2 || size < 512 << 10 {
            d.decode(|_, _| Some(()))?;
            if !self.test { output.push(Piece { bytes: d.into_bytes()?, last: true }); }
            return Some(size);
        }

        // Independent XZ blocks need no shared dictionary. Join before committing any bytes.
        let width = d.blocks.len().div_ceil(workers);
        let mut jobs = Vec::new();
        while d.blocks.len() > width {
            let mut blocks = Vec::new();
            blocks.try_reserve_exact(width).ok()?;
            blocks.extend(d.blocks.drain(d.blocks.len() - width..));
            let size = blocks.iter().map(|b| b.size).sum();
            d.size -= size;
            let src = Reader::new(input, start, start + len);
            jobs.push(Decoder { src, blocks, size, retain: d.retain, data: Vec::new(), verified: false });
        }
        jobs.push(d);
        bare::thread::each(&mut jobs, 1, &|job| { let _ = job.decode(|_, _| Some(())); });
        let mut left = size;
        for job in jobs.into_iter().rev() {
            if !job.verified { return None; }
            left -= job.size;
            if !self.test { output.push(Piece { bytes: job.into_bytes()?, last: left == 0 }); }
        }
        Some(size)
    }
}

fn threads(value: &[u8]) -> Option<usize> {
    let n = core::str::from_utf8(value).ok()?.parse::<u32>().ok()?;
    (n <= 16384).then_some(n as usize)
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

fn run(mut o: Options) -> Option<i32> {
    let stdout = sys::do_fstat(1)?;
    let flags = unsafe { sys::fcntl(1, 3, 0) };
    if !o.test && (flags < 0 || flags & 3 == 0 || flags & 0o44000 != 0) { return None; }
    if !o.test && matches!(fs::kind(&stdout), sys::S_IFIFO | 0o140000) {
        // xz unblocks SIGPIPE. Leave inherited signal masks to the original.
        let mut mask = 0u64;
        let err = unsafe { rt::call(14, 0, 0, &mut mask as *mut _ as usize, 8, 0, 0) };
        if err != 0 || mask & (1 << (sys::SIGPIPE - 1)) != 0 { return None; }
    }
    o.sparse &= if !o.test && fs::kind(&stdout) == sys::S_IFREG {
        if o.sparse && flags & sys::O_APPEND != 0 { return None; }
        let offset = unsafe { sys::lseek(1, 0, 1) };
        if offset < stdout.size { return None; }
        offset == stdout.size
    } else { false };
    let mut stdin = None;
    let mut output = Vec::new();
    let mut left = if o.test { MAX_SIZE } else { RETAIN };
    let mut packed = MAX_INPUT;
    let mut blocks_left = MAX_BLOCKS;
    for &name in &o.names {
        let file;
        let (fd, start, st) = if name == b"-" {
            let s = sys::do_fstat(0)?;
            if fs::id(&s) == fs::id(&stdout) { return None; }
            if fs::kind(&s) == sys::S_IFIFO {
                let (data, true) = fs::peek_stdin()? else { return None };
                o.read(Input::Bytes(&data), 0, data.len(), left, &mut blocks_left, &mut output)?;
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
        packed = packed.checked_sub(len)?;
        left -= o.read(Input::File(fd), start, len, left, &mut blocks_left, &mut output)?;
        if fd == 0 && unsafe { sys::lseek(0, 0, 1) } != start as i64 { return None; }
        let after = sys::do_fstat(fd)?;
        if (after.size, after.ctime, after.ctimensec) != (st.size, st.ctime, st.ctimensec) { return None; }
    }
    if o.sparse && (sys::do_fstat(1)?.size != stdout.size || unsafe { sys::lseek(1, 0, 1) } != stdout.size) { return None; }
    // No handoffs after this point.
    if stdin.is_some_and(|s| !s.commit()) { return Some(1); }
    for Piece { bytes, last } in output {
        if let Err(e) = write(&bytes, o.sparse, last) {
            if e == 32 && sys::get_signal(sys::SIGPIPE) == 1 { return Some(0); }
            if o.quiet < 2 { cli::say(&[b"(stdout): Write error: ", &sys::strerr(e)]); }
            return Some(1);
        }
    }
    Some(0)
}

fn write(bytes: &[u8], sparse: bool, last: bool) -> fs::Io<()> {
    if !sparse { return sys::write_all(1, bytes); }
    let mut start = 0;
    let mut pages = bytes.as_chunks::<PAGE>().0.iter().enumerate().peekable();
    while let Some((i, page)) = pages.next() {
        if !zero(page) { continue; }
        let at = i * PAGE;
        sys::write_all(1, &bytes[start..at])?;
        start = at + PAGE;
        while pages.next_if(|(_, p)| zero(&p[..])).is_some() { start += PAGE; }
        if last && start == bytes.len() { start -= 1; }
        if unsafe { sys::lseek(1, (start - at) as i64, 1) } < 0 { return Err(sys::errno()); }
    }
    sys::write_all(1, &bytes[start..])
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    Options::parse(args).and_then(run).unwrap_or_else(|| cli::original(args))
}
