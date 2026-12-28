//! Validate the complete request before committing stdin or releasing output.
use super::*;

const RETAIN: usize = 32 << 20;

#[derive(Default)]
struct Options {
    test: bool, stdout: bool, quiet: usize, no_progress: bool, names: Vec<Arg>,
}
impl Options {
    fn parse(args: Args, tool: Arg) -> Option<Self> {
        if rt::getenv(b"ZSTD_CLEVEL").is_some() || rt::getenv(b"ZSTD_NBTHREADS").is_some() { return None; }
        let cat = tool == b"zstdcat";
        let mut o = Self { stdout: cat, quiet: cat as usize, ..Self::default() };
        let mut decode = cat || tool == b"unzstd";
        let mut flags = true;
        for &s in &args[1..] {
            if flags && s == b"--" { flags = false; continue; }
            if !flags || s.len() < 2 || s[0] != b'-' {
                o.names.push(s);
                continue;
            }
            let short: Arg = match s {
                b"--test" => b"t", b"--decompress" => b"d", b"--stdout" => b"c",
                b"--quiet" => b"q", b"--force" => b"f", b"--keep" => b"k",
                b"--no-progress" => { o.no_progress = true; continue; }
                b"--check" | b"--no-check" | b"--no-sparse" | b"--single-thread" | b"--no-asyncio" | b"--asyncio" => continue,
                _ => &s[1..],
            };
            for &flag in short {
                match flag {
                    b'd' | b't' => { decode = true; o.test = flag == b't'; }
                    b'c' => o.stdout = true,
                    b'q' => o.quiet += 1,
                    b'f' | b'k' => (),
                    _ => return None,
                }
            }
        }
        if o.names.is_empty() { o.names.push(b"-"); }
        let stdin = o.names == [b"-"];
        if !decode || !o.test && !o.stdout && !stdin || !stdin && o.names.contains(&b"-".as_slice()) { return None; }
        if o.test && !o.no_progress && o.quiet == 0 && unsafe { sys::isatty(2) } != 0 { return None; }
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
        if let Err(e) = sys::write_all(1, &bytes) {
            let small = bytes.len() < 4096;
            if o.quiet < 2 {
                let what: Arg = if small { b"/*stdout*\\: " } else { b"error 70 : Write error : cannot write block : " };
                let _ = sys::write_all(2, &[&b"zstd: "[..], what, &sys::strerr(e), b" \n"].concat());
            }
            return Some(if small { 1 } else { 70 });
        }
    }
    Some(0)
}
