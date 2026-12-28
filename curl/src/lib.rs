#![no_std]
#[macro_use] extern crate alloc;

use bare::{cli, prelude::*, proc::monotonic_ns, rt, sys};
use options::{number, Options};
mod file;
mod http;
mod options;
mod report;

type Arg = &'static [u8];
type Error = (i32, Vec<u8>);
type Result<T = ()> = core::result::Result<T, Error>;

struct Fd(i32);
impl Drop for Fd {
    fn drop(&mut self) {
        if self.0 > 2 { unsafe { sys::close(self.0); } }
    }
}
fn open(path: &[u8], flags: i32) -> Option<Fd> {
    let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), flags | sys::O_CLOEXEC, 0o666) };
    (fd >= 0).then_some(Fd(fd))
}
fn output(path: Option<Arg>) -> Option<Fd> {
    match path {
        None | Some(b"-") => Some(Fd(1)),
        Some(p) => open(p, sys::O_CREAT | sys::O_WRONLY | sys::O_TRUNC),
    }
}
fn same(a: &sys::Stat, b: &sys::Stat) -> bool { (a.dev, a.ino) == (b.dev, b.ino) }

// Inspect the destinations before opening either. Preserve curl's handling of
// aliases, terminals, special devices and delayed write errors.
fn destinations(opt: &Options, input: Option<&sys::Stat>) -> bool {
    let mut previous = None;
    for path in [opt.output, opt.dump] {
        let s = match path {
            None | Some(b"-") => sys::do_fstat(1),
            Some(p) => match sys::do_stat(p, false) {
                Some(s) if s.mode & sys::S_IFMT == sys::S_IFREG || p == b"/dev/null" => Some(s),
                None if sys::errno() == sys::ENOENT => {
                    let parent = p.iter().rposition(|&c| c == b'/').map_or(&b"."[..], |i| &p[..=i]);
                    if p.ends_with(b"/") || !sys::is_dir(parent) { return false; }
                    None
                }
                _ => return false,
            },
        };
        if let Some(s) = s.filter(|s| s.mode & sys::S_IFMT == sys::S_IFREG) {
            if input.is_some_and(|i| same(i, &s)) || path.is_some_and(|v| v != b"-") && previous.as_ref().is_some_and(|p| same(p, &s)) { return false; }
            previous = Some(s);
        }
    }
    opt.output.is_none() || opt.output == Some(b"-") || opt.output != opt.dump
}

#[derive(Default)]
struct Info {
    scheme: Arg, url: Vec<u8>, effective: Vec<u8>,
    code: u32, version: Arg, content_type: Vec<u8>,
    remote_ip: Vec<u8>, remote_port: u16, headers: usize,
    header: usize, request: usize, uploaded: usize, downloaded: u64,
    start: i64, connected: i64, first: i64, end: i64,
}
impl Info {
    fn elapsed(&self) -> i64 { (monotonic_ns() - self.start) / 1_000_000 }
    fn timeout(&self, expected: Option<u64>) -> Error {
        let total = expected.map(|n| format!(" out of {n}")).unwrap_or_default();
        (28, format!("Operation timed out after {} milliseconds with {}{} bytes received", self.elapsed(), self.downloaded, total).into_bytes())
    }
}

struct Transfer<'a> {
    opt: &'a Options, info: Info, body: Option<Fd>, dump: Option<Fd>,
}
fn write_error() -> Error { (23, b"Failed writing received data to disk/application".to_vec()) }
impl Transfer<'_> {
    // Connecting and receiving headers alone must never truncate the body file.
    fn destination(&mut self) -> Option<i32> {
        if self.body.is_none() { self.body = output(self.opt.output); }
        Some(self.body.as_ref()?.0)
    }
    fn emit(&mut self, part: &[u8]) -> Result {
        let fd = self.destination().ok_or_else(|| (23, format!("client returned ERROR on write of {} bytes", part.len()).into_bytes()))?;
        sys::write_all(fd, part).map_err(|_| (23, format!("Failure writing output to destination, passed {} returned 0", part.len()).into_bytes()))
    }
    fn header(&mut self, line: &[u8]) -> Result {
        if let Some(fd) = &self.dump { sys::write_all(fd.0, line).map_err(|_| write_error())?; }
        if self.opt.include || self.opt.head { self.emit(line)?; }
        Ok(())
    }
    fn data(&mut self, part: &[u8]) -> Result {
        if !part.is_empty() {
            self.emit(part)?;
            self.info.downloaded += part.len() as u64;
        }
        Ok(())
    }
}

enum Source { File(file::File), Http(http::Request) }
fn prepare(opt: &Options, info: &mut Info) -> Option<Source> {
    if !report::supported(opt.format) { return None; }
    let (url, mut fragment) = opt.url.split_at(opt.url.iter().position(|&c| c == b'#').unwrap_or(opt.url.len()));
    info.url.extend(url);
    if let Some(data) = opt.data.filter(|_| opt.get) {
        if data.iter().any(|&b| !(33..=126).contains(&b) || b"#[]{}\\".contains(&b)) { return None; }
        match url.iter().position(|&b| b == b'?') {
            None => info.url.push(b'?'),
            Some(i) if i + 1 < url.len() && !url.ends_with(b"&") => info.url.push(b'&'),
            _ => (),
        }
        if fragment == b"#" { fragment = b""; }
        info.url.extend(data);
    }
    let end = info.url.len();
    info.url.extend(fragment);
    let src = &info.url[..end];
    let rest = src.get(5..)?;
    let file = src[..5].eq_ignore_ascii_case(b"file:");
    if !file && !src[..5].eq_ignore_ascii_case(b"http:") { return None; }
    let (host, path) = if let Some(s) = rest.strip_prefix(b"//") {
        s.split_at(s.iter().position(|c| matches!(c, b'/' | b'?')).unwrap_or(s.len()))
    } else if file && rest.starts_with(b"/") { (&b""[..], rest) } else { return None; };
    let name = path.split(|&c| c == b'?').next()?;
    if name.split(|&c| c == b'/').any(|v| matches!(v, b"." | b".."))
        || !opt.globoff && path.iter().chain(fragment).any(|c| b"[]".contains(c)) { return None; }
    let source = if file {
        if !(host.is_empty() || host.eq_ignore_ascii_case(b"localhost") || host == b"127.0.0.1") || name.is_empty() { return None; }
        info.scheme = b"file";
        info.effective = [b"file://".as_slice(), path, fragment].concat();
        Source::File(file::File::prepare(name, opt)?)
    } else {
        let slash = if path.starts_with(b"/") { &b""[..] } else { &b"/"[..] };
        info.scheme = b"http";
        info.effective = [b"http://".as_slice(), host, slash, path, fragment].concat();
        Source::Http(http::Request::prepare(opt, host, &[slash, path].concat())?)
    };
    if opt.get && opt.data.is_some() { info.url.clone_from(&info.effective); }
    Some(source)
}

pub fn main(args: &[Arg]) -> i32 {
    let Some(opt) = Options::parse(args) else { cli::original(args) };
    let mut info = Info { version: b"0", ..Info::default() };
    let Some(source) = prepare(&opt, &mut info) else { cli::original(args) };
    sys::set_signal(sys::SIGPIPE, 1);
    if opt.warn_range {
        let _ = sys::write_all(2, b"Warning: A specified range MUST include at least one dash (-). Appending one \nWarning: for you\n");
    }
    if !opt.silent && !opt.head && opt.method.is_some_and(|m| m.eq_ignore_ascii_case(b"HEAD")) {
        let _ = sys::write_all(2, b"Warning: Setting custom HTTP method to HEAD with -X/--request may not work the \nWarning: way you want. Consider using -I/--head instead.\n");
    }
    let mut tx = Transfer { opt: &opt, info, body: None, dump: None };
    tx.info.start = monotonic_ns();
    let result = (|| {
        if let Some(p) = opt.dump {
            tx.dump = Some(output(Some(p)).ok_or_else(|| {
                if !opt.silent || opt.errors { cli::say(&[b"Failed to open ", p]); }
                write_error()
            })?);
        }
        match source { Source::File(f) => f.run(&mut tx)?, Source::Http(r) => r.run(&mut tx)? }
        if tx.info.code != 304 { tx.destination().ok_or_else(write_error)?; }
        Ok(())
    })();
    tx.info.end = monotonic_ns();
    let (status, mut message) = result.err().unwrap_or_default();
    if status != 0 && (!opt.silent || opt.errors) {
        let _ = sys::write_all(2, &[format!("curl: ({status}) ").as_bytes(), &message, b"\n"].concat());
    }
    if status == 22 && opt.fail_body { message = b"HTTP response code said error".to_vec(); }
    report::write(&tx, status, &message);
    status
}
