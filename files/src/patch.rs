//! Preflight the entire patch before consuming stdin, publishing files or reporting progress.
use bare::{cli, fs::{self, Fd, Io, CWD}, path, prelude::*, quote::{quote, Style}, rt, sys::{self, Stat}};

mod diff;
mod write;

type Arg = &'static [u8];
const LIMIT: usize = 32 << 20;

#[derive(Default)]
struct Flags {
    file: Option<Arg>, input: Option<Arg>, output: Option<Arg>, dir: Option<Arg>,
    strip: Option<usize>, silent: bool, dry: bool, reverse: bool,
}

fn number(rest: &mut &[u8]) -> Option<usize> {
    let mut n = 0u32;
    if !rest.first()?.is_ascii_digit() { return None; }
    while let Some((&c, tail)) = rest.split_first() {
        if !c.is_ascii_digit() { break; }
        n = n.checked_mul(10)?.checked_add((c - b'0') as u32)?;
        *rest = tail;
    }
    Some(n as usize)
}

impl Flags {
    fn parse(args: &[Arg]) -> Option<Self> {
        let mut f = Self::default();
        let mut args = args[1..].iter().copied();
        let mut options = true;
        while let Some(word) = args.next() {
            if options && word == b"--" { options = false; continue; }
            if !options || !word.starts_with(b"-") || word.len() < 2 {
                if f.file.is_none() && word != b"-" { f.file = Some(word); }
                else if f.file.is_none() || f.input.replace(word).is_some() { return None; }
                continue;
            }
            let mut attached = None;
            let flags: Arg = if let Some(long) = word.strip_prefix(b"--") {
                let mut parts = long.splitn(2, |&c| c == b'=');
                let name = parts.next()?;
                attached = parts.next();
                match name {
                    b"input" => b"i", b"output" => b"o", b"strip" => b"p", b"directory" => b"d",
                    b"fuzz" => b"F", b"reject-file" => b"r",
                    _ if attached.is_some() => return None,
                    b"dry-run" => { f.dry = true; continue; }
                    b"silent" | b"quiet" => b"s", b"reverse" => b"R",
                    b"batch" | b"force" | b"forward" | b"unified" | b"binary" | b"no-backup-if-mismatch" => continue,
                    _ => return None,
                }
            } else { &word[1..] };
            for (i, &c) in flags.iter().enumerate() {
                match c {
                    b's' => f.silent = true,
                    b'R' if !f.reverse => f.reverse = true,
                    b'u' | b'f' | b't' | b'N' => {}
                    b'p' | b'i' | b'o' | b'd' | b'F' | b'r' => {
                        let mut a = if i + 1 < flags.len() { &flags[i + 1..] } else { attached.or_else(|| args.next())? };
                        match c {
                            b'i' if f.input.is_none() => f.input = Some(a),
                            b'o' if f.output.is_none() => f.output = Some(a),
                            b'd' if f.dir.is_none() => f.dir = Some(a),
                            b'r' if a == b"-" => {}
                            b'p' | b'F' => {
                                let n = number(&mut a)?;
                                if !a.is_empty() || n > 4096 { return None; }
                                if c == b'p' && f.strip.replace(n).is_some() { return None; }
                            }
                            _ => return None,
                        }
                        break;
                    }
                    _ => return None,
                }
            }
        }
        Some(f)
    }

    fn message(&self, name: &[u8], buf: &mut Vec<u8>) {
        if self.silent { return; }
        buf.extend(if self.dry { b"checking file " } else { b"patching file " });
        quote(self.output.unwrap_or(name), Style::Shell, buf);
        if self.output.is_some_and(|p| p != name) { buf.extend(b" (read from "); buf.extend(name); buf.push(b')'); }
        buf.push(b'\n');
    }
}

fn safe(p: &[u8]) -> Option<()> {
    if p.len() >= 4096 || p.split(|&c| c == b'/').any(|part| matches!(part, b"" | b"..") || part.len() > 255)
        || path::base(p) == b"." { return None; }
    Some(())
}

// Absolute names are allowed only in the command line.
fn directory(root: &Fd, p: &[u8]) -> Option<Fd> {
    if let Some(p) = p.strip_prefix(b"/") {
        let slash = fs::open(CWD, b"/", fs::DIRECTORY | fs::PATH, 0).ok()?;
        if p.is_empty() { Some(slash) } else { slash.source_dir(p, fs::PATH).ok() }
    } else { root.source_dir(p, fs::PATH).ok() }
}

fn exists(parent: &Fd, leaf: &[u8]) -> Option<bool> {
    match sys::stat_at(parent.0, &sys::cstr(leaf), false) {
        Err(sys::ENOENT) => Some(false),
        Ok(s) if fs::kind(&s) == sys::S_IFREG => Some(true),
        _ => None,
    }
}

struct File { fd: Fd, stat: Stat }
impl File {
    fn open(fd: Fd) -> Option<Self> {
        let stat = fd.stat().ok()?;
        if fs::kind(&stat) != sys::S_IFREG || stat.size as usize > LIMIT { return None; }
        if stat.size == 0 && unsafe { rt::call(17, fd.0 as usize, &mut 0u8 as *mut _ as usize, 1, 0, 0, 0) } != 0 { return None; }
        Some(Self { fd, stat })
    }
    fn stable(&self) -> Option<()> {
        let now = self.fd.stat().ok()?;
        let version = |s: &Stat| (s.size, s.ctime, s.ctimensec);
        (version(&now) == version(&self.stat)).then_some(())
    }
}

struct Input { file: Option<File>, stdin: bool, bytes: Vec<u8> }
impl Input {
    fn read(root: &Fd, path: Option<Arg>) -> Option<Self> {
        let stdin = path.is_none_or(|p| p == b"-");
        let fd = if stdin {
            if fs::kind(&sys::do_fstat(0)?) == sys::S_IFIFO {
                return Some(Self { file: None, stdin, bytes: fs::peek_closed_stdin()? });
            }
            if unsafe { sys::lseek(0, 0, 1) } != 0 { return None; }
            Fd(sys::dup_high(0))
        } else {
            let path = path?;
            safe(path.strip_prefix(b"/").unwrap_or(path))?;
            let parent = directory(root, path::dir(path))?;
            fs::regular(parent.0, path::base(path), true).ok()?
        };
        let file = File::open(fd)?;
        let mut bytes = vec![0; file.stat.size as usize];
        fs::pread(file.fd.0, 0, &mut bytes).ok()?;
        Some(Self { file: Some(file), stdin, bytes })
    }

    fn consume(&self) -> Io<()> {
        if !self.stdin { return Ok(()); }
        if self.file.is_none() { return fs::consume_stdin(&self.bytes); }
        if unsafe { sys::lseek(0, self.bytes.len() as i64, 0) } < 0 { return Err(sys::errno()); }
        Ok(())
    }
}

struct Patched<'a> {
    name: &'a [u8], parent: Fd, old: Option<File>, mode: Option<u32>, result: diff::Body,
}

fn run(args: &[Arg]) -> Option<Io<()>> {
    let f = Flags::parse(args)?;
    if [b"POSIXLY_CORRECT".as_slice(), b"QUOTING_STYLE", b"PATCH_GET", b"PATCH_VERSION_CONTROL", b"VERSION_CONTROL"]
        .iter().any(|k| rt::getenv(k).is_some()) || (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) < 0 }) { return None; }
    if let Some(dir) = rt::getenv(b"TMPDIR").or_else(|| rt::getenv(b"TMP")).or_else(|| rt::getenv(b"TEMP")) {
        if !sys::is_dir(dir) || unsafe { sys::access(sys::cstr(dir).as_ptr(), 3) } != 0 { return None; }
    }
    let root = if let Some(d) = f.dir { directory(&Fd(CWD), d)? } else { Fd(CWD) };
    let input = Input::read(&root, f.input)?;
    let mut text = input.bytes.as_slice();
    if text.is_empty() || rt::memchr(text, 0).is_some() || rt::memchr(text, b'\r').is_some() { return None; }
    let stdout = f.output == Some(b"-");
    let inplace = f.output.is_none() && !f.dry;
    let mut streams = [None; 2];
    for (i, used) in [stdout || !f.silent, stdout && !f.silent].into_iter().enumerate() {
        if !used { continue; }
        let s = sys::do_fstat(i as i32 + 1)?;
        if s.rdev == 0x107 { return None; } // /dev/full
        if s.rdev == 0x103 { continue; } // /dev/null
        if input.file.as_ref().is_some_and(|p| fs::id(&p.stat) == fs::id(&s)) { return None; }
        streams[i] = Some(fs::id(&s));
    }
    let (mut files, mut src, mut log) = (Vec::new(), Vec::new(), Vec::new());
    let mut budget = LIMIT;
    while !text.is_empty() {
        if files.len() >= 128 || !files.is_empty() && f.file.is_some() { return None; }
        let h = diff::parse(&mut text, &f, &root)?;
        let name = h.name;
        safe(name.strip_prefix(b"/").unwrap_or(name))?;
        let parent = directory(&root, path::dir(name))?;
        let leaf = path::base(name);
        let add = !f.reverse && !h.delete && text.starts_with(b"@@ -0,0 +1");
        let old = if (h.create || add) && !exists(&parent, leaf)? {
            None
        } else {
            if h.create { return None; }
            let file = File::open(fs::regular(parent.0, leaf, true).ok()?)?;
            let id = fs::id(&file.stat);
            if streams.contains(&Some(id)) || input.file.as_ref().is_some_and(|p| fs::id(&p.stat) == id) { return None; }
            if f.output.is_none() && unsafe { sys::faccessat(file.fd.0, c"".as_ptr().cast(), 2, 0x1200) } != 0 { return None; }
            budget = budget.checked_sub(file.stat.size as usize)?;
            Some(file)
        };
        let result = diff::apply(&mut text, old.as_ref(), &mut src, &f)?;
        if h.delete && (inplace || result.len != 0) { return None; }
        f.message(name, &mut log);
        files.push(Patched { name, parent, old, mode: h.mode, result });
    }
    if files.len() > 1 {
        if streams[1].is_some() && streams[0] == streams[1] { return None; }
        let mut names = Vec::with_capacity(files.len());
        for file in &files {
            let key = match &file.old {
                Some(old) => (fs::id(&old.stat), &b""[..]),
                None => (fs::id(&file.parent.stat().ok()?), path::base(file.name)),
            };
            names.insert(names.binary_search(&key).err()?, key);
        }
    }
    let mut staged = Vec::new();
    let out_parent;
    if inplace || f.output.is_some() && !stdout {
        if fs::privileged() { return None; }
        if let Some(path) = f.output {
            safe(path.strip_prefix(b"/").unwrap_or(path))?;
            out_parent = directory(&root, path::dir(path))?;
            staged.push(write::stage(&out_parent, path::base(path), &files, true)?);
        } else {
            for file in &files {
                staged.push(write::stage(&file.parent, path::base(file.name), core::slice::from_ref(file), false)?);
            }
        }
        for tmp in &staged { tmp.fill()?; }
    }
    if let Some(p) = &input.file { p.stable()?; }
    for file in &files {
        if let Some(old) = &file.old { old.stable()?; }
    }
    Some((|| {
        input.consume()?;
        sys::write_all(if stdout { 2 } else { 1 }, &log)?;
        if stdout { for f in &files { f.result.write(1, f.old.as_ref())?; } }
        for tmp in staged { tmp.publish()?; }
        Ok(())
    })())
}

pub fn main(args: &[Arg]) -> i32 {
    match run(args) {
        None => cli::original(args),
        Some(Ok(())) => 0,
        Some(Err(e)) => { cli::say(&[b"**** ", &sys::strerr(e)]); 2 }
    }
}
