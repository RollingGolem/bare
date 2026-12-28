//! Validate the complete request before committing stdin or releasing output.
use super::*;

const RETAIN: usize = 32 << 20;
const UNSUPPORTED_IO: i32 = fs::PATH | 0o40000 | 0o4000; // O_PATH, O_DIRECT, O_NONBLOCK

#[derive(Default)]
struct Options {
    decode: bool, test: bool, stdout: bool, quiet: usize, no_progress: bool, check: bool, names: Vec<Arg>,
}
impl Options {
    fn parse(args: Args, tool: Arg) -> Option<Self> {
        if rt::getenv(b"ZSTD_CLEVEL").is_some() || rt::getenv(b"ZSTD_NBTHREADS").is_some() { return None; }
        let cat = tool == b"zstdcat";
        let mut o = Self { decode: cat || tool == b"unzstd", stdout: cat, quiet: cat as usize, check: true, ..Self::default() };
        let mut force = false;
        let mut compress = false;
        let mut flags = true;
        for &s in &args[1..] {
            if flags && s == b"--" { flags = false; continue; }
            if !flags || s.len() < 2 || s[0] != b'-' {
                if !flags && s == b"-" { return None; }
                o.names.push(s);
                continue;
            }
            let mut short: Arg = match s {
                b"--test" => b"t", b"--decompress" => b"d", b"--stdout" => b"c",
                b"--quiet" => b"q", b"--force" => b"f", b"--keep" => b"k",
                b"--no-progress" => { o.no_progress = true; continue; }
                b"--check" | b"--no-check" => { o.check = s == b"--check"; continue; }
                b"--compress" => b"z",
                b"--no-sparse" | b"--single-thread" | b"--no-asyncio" | b"--asyncio" => continue,
                _ => &s[1..],
            };
            while let Some((&flag, rest)) = short.split_first() {
                short = rest;
                match flag {
                    b'd' | b't' => { o.decode = true; o.test = flag == b't'; }
                    b'c' => o.stdout = true,
                    b'q' => o.quiet += 1,
                    b'z' => compress = true,
                    b'3' | b'T' => {
                        if flag == b'T' { short = short.strip_prefix(b"1")?; }
                        if short.first().is_some_and(u8::is_ascii_digit) { return None; }
                        compress = true;
                    }
                    b'f' => force = true,
                    b'k' => (),
                    _ => return None,
                }
            }
        }
        if o.names.is_empty() { o.names.push(b"-"); }
        let stdin = o.names == [b"-"];
        if !o.decode {
            if tool != b"zstd" || force || o.names.len() != 1 { return None; }
            o.stdout |= stdin;
        } else if compress || !o.test && !o.stdout && !stdin || !stdin && o.names.contains(&b"-".as_slice()) { return None; }
        if (o.test || !o.decode && !o.stdout) && !o.no_progress && o.quiet == 0 && unsafe { sys::isatty(2) } != 0 { return None; }
        Some(o)
    }
    fn report(&self, total: usize) {
        if self.quiet != 0 { return; }
        if let [name] = self.names[..] {
            let label = if name == b"-" { b"/*stdin*\\" } else { name };
            let pad = &b"                    "[label.len().min(20)..];
            let _ = sys::write_all(2, &[label, pad, format!(": {total} bytes \n").as_bytes()].concat());
        } else {
            let _ = sys::write_all(2, format!("{} files decompressed : {total:6} bytes total \n", self.names.len()).as_bytes());
        }
    }
    fn failure(&self, what: &[u8], why: &[u8]) -> i32 {
        if self.quiet < 2 {
            let _ = sys::write_all(2, &[&b"zstd: "[..], what, b": ", why, b" \n"].concat());
        }
        1
    }
}

enum Stdin { File(i64), Pipe(Vec<u8>) }
impl Stdin {
    fn commit(self) -> bool {
        match self {
            Self::File(end) => unsafe { sys::lseek(0, end, 0) == end },
            Self::Pipe(bytes) => fs::consume_stdin(&bytes).is_ok(),
        }
    }
}

pub(super) fn run(args: Args, tool: Arg) -> Option<i32> {
    let o = Options::parse(args, tool)?;
    if !o.decode { return create(&o); }
    let stdout = sys::do_fstat(1)?;
    let mut input = None;
    let mut output = Vec::new();
    let mut total = 0;
    for &name in &o.names {
        let file;
        let (fd, start, st) = if name == b"-" {
            let st = sys::do_fstat(0)?;
            if fs::kind(&st) == sys::S_IFIFO {
                let (data, true) = fs::peek_stdin()? else { return None };
                let bytes = zstd::from_slice(&data, RETAIN)?;
                input = Some(Stdin::Pipe(data));
                total = bytes.len();
                if !o.test { output.push(bytes); }
                break;
            }
            if fs::kind(&st) != sys::S_IFREG { return None; }
            input = Some(Stdin::File(st.size));
            (0, usize::try_from(unsafe { sys::lseek(0, 0, 1) }).ok()?, st)
        } else {
            let expected = sys::do_stat(name, false)?;
            if fs::kind(&expected) != sys::S_IFREG { return None; }
            let (f, st) = fs::checked_regular(name, &expected).ok()?;
            file = f;
            (file.0, 0, st)
        };
        if fs::id(&st) == fs::id(&stdout) { return None; }
        let len = usize::try_from(st.size).ok()?.checked_sub(start)?;
        let mut head = [0; 14];
        let header = &mut head[..len.min(14)];
        fs::pread(fd, start, header).ok()?;
        if o.test {
            total += zstd::Decoder::new(start, len, header, 0)?.decode(fd, |_, _| Some(()))?;
        } else {
            let bytes = zstd::from_file(fd, start, len, header, RETAIN - total)?;
            total += bytes.len();
            output.push(bytes);
        }
        let now = sys::do_fstat(fd)?;
        if (st.size, st.ctime, st.ctimensec) != (now.size, now.ctime, now.ctimensec) { return None; }
    }
    if input.is_some_and(|s| !s.commit()) { return Some(1); }
    if o.test { o.report(total); }
    for bytes in output {
        if let Err(e) = sys::write_all(1, &bytes) { return Some(write_error(&o, bytes.len(), e)); }
    }
    Some(0)
}

fn write_error(o: &Options, n: usize, e: i32) -> i32 {
    let why = sys::strerr(e);
    if n >= 4096 {
        o.failure(b"error 70 : Write error : cannot write block ", &why);
        70
    } else if o.decode || o.stdout { o.failure(b"/*stdout*\\", &why) }
    else { o.failure(&[o.names[0], b".zst"].concat(), &why) }
}

fn stream(o: &Options, fd: i32, size: Option<usize>, dst: i32) -> i32 {
    let mut status = None;
    let result = zstd::encode(size, o.check,
        |pos, buf| unsafe { read(fd, pos, buf.as_mut_ptr(), buf.len()) },
        |buf| sys::write_all(dst, buf).inspect_err(|&e| status = Some(write_error(o, buf.len(), e))));
    match result {
        Ok(()) => 0,
        Err(e) => status.unwrap_or_else(|| o.failure(o.names[0], &sys::strerr(e))),
    }
}

fn compressed(name: &[u8], size: usize, packed: usize) {
    fn fixed(out: &mut Vec<u8>, value: f64, places: usize) {
        use bare::num::{self, Ld, ZERO};
        let bits = value.to_bits();
        let value = Ld { m: bits << 11 | 1 << 63, e: (bits >> 52) as i32 - 1086, ..ZERO };
        num::format(&value, num::Flags::default(), 6, Some(places), b'f', out);
    }
    fn bytes(out: &mut Vec<u8>, n: usize) {
        if n < 1024 { number(out, n, 6); out.extend(b" B"); return; }
        let i = n.ilog2() as usize / 10;
        let v = n as f64 / (1usize << (10 * i)) as f64;
        fixed(out, v, if v == 1.0 { 3 } else if v < 10.0 { 2 } else if v < 100.0 { 1 } else { 0 });
        out.extend([b' ', b" KMGTPE"[i], b'i', b'B']);
    }
    let mut out = name.to_vec();
    out.resize(20.max(name.len()), b' ');
    out.extend(b" :");
    if size != 0 { fixed(&mut out, packed as f64 / size as f64 * 100.0, 2); out.extend(b"% "); }
    out.extend(b"  ("); bytes(&mut out, size);
    out.extend(b" => "); bytes(&mut out, packed);
    out.extend(b", "); out.extend(name); out.extend(b".zst) \n");
    let _ = sys::write_all(2, &out);
}

fn create(o: &Options) -> Option<i32> {
    let name = o.names[0];
    let stdout = if o.stdout {
        let flags = unsafe { sys::fcntl(1, 3, 0) };
        if flags & UNSUPPORTED_IO != 0 || !matches!(flags & 3, sys::O_WRONLY | sys::O_RDWR)
            || unsafe { sys::isatty(1) } != 0 { return None; }
        Some(sys::do_fstat(1)?)
    } else { None };
    if name == b"-" {
        let st = sys::do_fstat(0)?;
        let flags = unsafe { sys::fcntl(0, 3, 0) };
        if !matches!(fs::kind(&st), sys::S_IFREG | sys::S_IFIFO) || fs::id(&st) == fs::id(&stdout?)
            || flags & UNSUPPORTED_IO != 0 || !matches!(flags & 3, sys::O_RDONLY | sys::O_RDWR) { return None; }
        return Some(stream(o, 0, None, 1));
    }

    let base = cli::base(name);
    if base.is_empty() || name.len() >= if o.stdout { 4096 } else { 4092 } { return None; }
    let dir = output::directory(fs::CWD, bare::path::dir(name)).ok()?;
    if dir.0 < 3 { return None; }
    let file = fs::regular(dir.0, base, true).ok()?;
    let st = file.stat().ok()?;
    if fs::kind(&st) != sys::S_IFREG || stdout.is_some_and(|s| fs::id(&s) == fs::id(&st)) { return None; }
    let n = usize::try_from(st.size).ok()?;
    let output = if o.stdout { None } else {
        if base.len() > 251 || st.nlink != 1 || st.mode & 0o7000 != 0 ||
            st.uid != unsafe { sys::geteuid() } || st.gid != unsafe { sys::getegid() } { return None; }
        let dest = [base, b".zst"].concat();
        if !matches!(sys::stat_at(dir.0, &sys::cstr(&dest), false), Err(sys::ENOENT)) { return None; }
        dir.plain()?;
        let temp = output::temporary(dir.0, 0o600).ok()?;
        if temp.stat().ok()?.gid != st.gid { return None; }
        Some((temp, dest))
    };
    // A virtual file may advertise a size unrelated to its contents.
    if st.blocks == 0 {
        let mut b = 0;
        if unsafe { read(file.0, n.saturating_sub(1), &mut b, 1) }.ok()? != (n != 0) as usize { return None; }
    }
    let Some((temp, dest)) = output else { return Some(stream(o, file.0, Some(n), 1)); };
    let status = stream(o, file.0, Some(n), temp.0);
    if status != 0 { return Some(status); }
    let same = |s: sys::Stat| (fs::id(&s), s.size, s.ctime, s.ctimensec);
    if sys::stat_at(dir.0, &sys::cstr(base), false).map(same) != Ok(same(st)) {
        return Some(o.failure(name, b"input changed during compression"));
    }
    let times = [sys::Timespec { sec: 0, nsec: 0x3ffffffe }, sys::Timespec { sec: st.mtime, nsec: st.mtimensec }];
    let packed = if o.quiet == 0 { temp.stat().ok().map(|s| s.size as usize) } else { None };
    if let Err(e) = output::metadata(&temp, Some(st.mode & 0o777), times).and_then(|_| output::publish(temp, dir.0, &dest)) {
        return Some(o.failure(&[name, b".zst"].concat(), &sys::strerr(e)));
    }
    if let Some(packed) = packed { compressed(name, n, packed); }
    Some(0)
}
