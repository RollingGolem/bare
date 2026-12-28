// Runs scripts. Lines that no command can care about are found in bulk and passed over together.
use alloc::borrow::Cow;
use crate::{debug::{self, Trace}, edit::{self, Edit}, parse::*, Opts};
use bare::{cli, fs::{self, Fd, CWD}, locale::{self as loc, decode, Coll}, prelude::*, regex::{Mode, Regex, Syn, Whole}, rt::{self, memchr, memmem}, scan::{Scan, PAD}, sys};

const CHUNK: usize = 128 << 10;
const OUT: usize = 64 << 10;
const BLOCK: usize = 4096;
/// A file that is written to. If the last line was short, a separator is due before the next one.
struct Dest { fd: i32, buf: Vec<u8>, short: bool, eol: u8, edit: Option<Box<Edit>> }
#[cold]
fn write_error(fd: i32, name: &[u8], count: usize, e: i32) -> ! {
    let name: &[u8] = match fd { 1 => b"stdout", 2 => b"stderr", _ => name };
    if count == 0 && e == 9 { cli::die(4, &[b"couldn't close ", name, b": ", &sys::strerr(e)]) }
    if count == 0 { cli::die(4, &[b"couldn't flush ", name, b": ", &sys::strerr(e)]) }
    let items: &[u8] = if count == 1 { b" item to " } else { b" items to " };
    cli::die(4, &[b"couldn't write ", bare::num::digits(count as u64, &mut [0; 20]), items, name, b": ", &sys::strerr(e)])
}
fn close_file(fd: i32, name: &[u8]) {
    if unsafe { sys::close(fd) } < 0 { cli::die(4, &[b"couldn't close ", name, b": ", &sys::strerr(sys::errno())]) }
}
impl Dest {
    fn new(fd: i32, eol: u8) -> Self { Self { fd, buf: vec![], short: false, eol, edit: None } }
    #[cold]
    fn failure(&mut self, e: i32, direct: &[u8]) -> ! {
        // Recover the record crossing stdio's first block only on failure.
        let data = if self.buf.is_empty() { direct } else { &self.buf };
        let count = if data.len() < BLOCK { 0 } else {
            let start = rt::memrchr(&data[..BLOCK], self.eol).map_or(0, |k| k + 1);
            if data.len() == BLOCK && start != 0 { 0 }
            else if start != 0 && data.get(BLOCK) == Some(&self.eol) { 1 }
            else { memchr(&data[start..], self.eol).unwrap_or(data.len() - start).max(1) }
        };
        if count != 0 { self.write_failed(e, count); }
        self.edit.take();
        write_error(self.fd, b"<unknown>", 0, e)
    }
    #[cold]
    fn write_failed(&mut self, e: i32, count: usize) -> ! {
        let name = self.edit.take().map(|edit| edit.path().to_vec());
        write_error(self.fd, name.as_deref().unwrap_or(b"<unknown>"), count, e)
    }
    fn try_put(&mut self, t: &[u8]) -> Result<(), i32> {
        if t.len() >= OUT {
            self.try_flush()?;
            sys::write_all(self.fd, t)
        } else {
            self.buf.extend_from_slice(t);
            if self.buf.len() >= OUT { self.try_flush()?; }
            Ok(())
        }
    }
    fn try_flush(&mut self) -> Result<(), i32> {
        sys::write_all(self.fd, &self.buf)?;
        self.buf.clear();
        Ok(())
    }
    fn put(&mut self, t: &[u8]) { if let Err(e) = self.try_put(t) { self.failure(e, t); } }
    fn flush(&mut self) { if let Err(e) = self.try_flush() { self.failure(e, &[]); } }
    fn list(&mut self, text: &[u8], width: usize) {
        let eol = self.eol;
        self.ready();
        let mut col = 0;
        for &c in text {
            let escaped: &[u8] = match c {
                b'\\' => b"\\\\", 7 => b"\\a", 8 => b"\\b", 9 => b"\\t", 10 => b"\\n",
                11 => b"\\v", 12 => b"\\f", 13 => b"\\r", 32..=126 => &[c],
                _ => &[b'\\', b'0' + (c >> 6), b'0' + (c >> 3 & 7), b'0' + (c & 7)],
            };
            if width != 0 && col + escaped.len() >= width { self.buf.extend([b'\\', eol]); col = 0; }
            col += escaped.len();
            self.buf.extend_from_slice(escaped);
            if self.buf.len() > BLOCK {
                if let Err(e) = self.try_flush() {
                    let n = if self.buf.len() - escaped.len() > BLOCK { 1 } else { escaped.len() };
                    self.write_failed(e, n);
                }
            }
        }
        self.buf.extend([b'$', eol]);
        if self.buf.len() > BLOCK { if let Err(e) = self.try_flush() { self.write_failed(e, 1); } }
    }
    fn text(&mut self, t: &[u8]) {
        if let Some(line) = t.strip_suffix(b"\n") { self.line(line, true); }
    }
    fn ready(&mut self) { if core::mem::take(&mut self.short) { self.buf.push(self.eol); } }
    fn try_line(&mut self, t: &[u8], ended: bool) -> Result<(), i32> {
        self.ready();
        self.try_put(t)?;
        if ended { self.buf.push(self.eol); } else { self.short = true; }
        Ok(())
    }
    fn line(&mut self, t: &[u8], ended: bool) { if let Err(e) = self.try_line(t, ended) { self.failure(e, t); } }
}
enum Later { Command(usize), Line(usize, usize) }
/// How a pass over the script ends.
enum End { Done, Drop, Skip, Quit(i32) }
struct Input { files: Vec<&'static [u8]>, at: usize, fd: i32, regular: bool, buf: Vec<u8>, pos: usize, /** The file has been read to its end. */ eof: bool, name: Cow<'static, [u8]> }
fn read_more(fd: i32, buf: &mut Vec<u8>, want: usize) -> Result<bool, i32> {
    buf.reserve(want + PAD);
    let n = buf.len();
    let r = loop {
        let r = unsafe { rt::call(0, fd as usize, buf.as_mut_ptr() as usize + n, want, 0, 0, 0) };
        if r != -4 { break fs::check(r)?; }
    };
    unsafe { buf.set_len(n + r) };
    Ok(r != 0)
}
#[cold]
fn read_error(outs: &mut [Dest], name: &[u8], e: i32) -> ! {
    let skip = outs[0].edit.take().is_some() as usize;
    for d in &mut outs[skip..] { d.flush(); }
    cli::die(4, &[b"read error on ", name, b": ", &sys::strerr(e)])
}
/// R holds its input open across edits. Only the queued records outlive a refill.
struct Reader { fd: Fd, buf: Vec<u8>, pos: usize, eof: bool, first: bool }
impl Reader {
    fn open(f: &[u8]) -> Option<Self> {
        let fd = if f == b"/dev/stdin" { Fd(0) } else { fs::open(CWD, f, sys::O_RDONLY, 0).ok()? };
        Some(Self { fd, buf: vec![], pos: 0, eof: false, first: true })
    }
    fn rewind(&mut self) {
        if self.fd.0 == 0 { return; }
        if !self.first {
            if unsafe { sys::lseek(self.fd.0, 0, 0) } < 0 { return; }
            self.buf.clear();
            self.eof = false;
            self.first = true;
        }
        self.pos = 0;
    }
    fn line(&mut self, input: &mut Input, out: &mut Vec<u8>, eol: u8) -> Result<(), i32> {
        let fd = self.fd.0;
        let (buf, pos, eof) = if fd == 0 && input.fd == 0 { (&mut input.buf, &mut input.pos, &mut input.eof) }
            else { (&mut self.buf, &mut self.pos, &mut self.eof) };
        loop {
            if let Some(k) = memchr(&buf[*pos..], eol) {
                out.extend_from_slice(&buf[*pos..=*pos + k]);
                *pos += k + 1;
                break;
            }
            out.extend_from_slice(&buf[*pos..]);
            *pos = buf.len();
            if *eof { break; }
            if *pos != 0 { self.first = false; }
            buf.clear();
            *pos = 0;
            *eof = !read_more(fd, buf, BLOCK)?;
        }
        Ok(())
    }
}
/// What can be passed over: until a line number, a regex, or the last line.
struct Leap { scan: Option<Scan>, last: bool, count: bool }
#[derive(Default)]
struct Previous { re: Option<usize>, address: Option<usize>, checked: Vec<bool> }
pub struct Run { o: Opts, s: Script, i: Input, line: usize, space: Vec<u8>, ended: bool, hold: Vec<u8>, hold_ended: bool, spare: Vec<u8>, later: Vec<Later>, queued: Vec<u8>, outs: Vec<Dest>, ins: Vec<Option<Reader>>, status: i32, used: Previous, changed: bool, leap: Option<Leap>, plain: Vec<Option<Vec<u8>>>, trace: Option<Box<Trace>>, trace_error: Option<i32> }

impl Run {
    pub fn new(o: Opts, s: Script, files: Vec<&'static [u8]>) -> Run {
        let mut outs = vec![Dest::new(1, o.eol)];
        for f in &s.files {
            let fd = match &f[..] { b"/dev/stdout" => 1, b"/dev/stderr" => 2, f => { let fd = unsafe { sys::open(sys::cstr(f).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC | sys::O_CLOEXEC, 0o666) }; if fd < 0 { cli::die(4, &[b"couldn't open file ", f, b": ", &sys::strerr(sys::errno())]) } fd } };
            outs.push(Dest::new(fd, o.eol));
        }
        let leap = Run::plan(&o, &s);
        let plain = s.res.iter().map(|r| r.plain()).collect();
        let ins = s.inputs.iter().map(|f| Reader::open(f)).collect();
        let files = if files.is_empty() && o.in_place.is_none() { vec![&b"-"[..]] } else { files };
        Run { i: Input { files, at: 0, fd: -1, regular: false, buf: vec![], pos: 0, eof: true, name: Cow::Borrowed(b"-") }, o, s, line: 0, space: vec![], ended: true, hold: vec![], hold_ended: true, spare: vec![], later: vec![], queued: vec![], outs, ins, status: 0, used: Previous::default(), changed: false, leap, plain, trace: None, trace_error: None }
    }
    /// Whether every command waits for certain lines, so that others can be passed over.
    fn plan(o: &Opts, s: &Script) -> Option<Leap> {
        let (mut res, mut last, mut count, mut k) = (vec![], false, false, 0);
        if s.cmds.is_empty() || o.debug || o.unbuffered { return None; }
        if s.cmds.iter().any(|c| matches!(c.a, Some(Addr::Re(None))) || matches!(c.to, Some(To::Re(None))) || matches!(&c.act, Do::Subst(s) if s.re.is_none())) { return None; }
        while k < s.cmds.len() {
            let c = &s.cmds[k];
            match (&c.a, &c.act) {
                _ if c.not => return None,
                (Some(Addr::Line(_) | Addr::Step(..)), _) => count = true,
                (Some(Addr::Last), _) => last = true,
                (Some(Addr::Re(Some(r))), _) => res.push(*r),
                (None, Do::Subst(s)) => res.push(s.re?),
                (None, Do::Label(_)) => {}
                _ => return None,
            }
            if let Do::Open(e) = c.act { k = e; }
            k += 1;
        }
        count |= s.cmds.iter().any(|c| matches!(c.act, Do::Number) || matches!(c.a, Some(Addr::Line(_) | Addr::Step(..))) || matches!(c.to, Some(To::Line(_) | To::Step(..) | To::Plus(_) | To::Multiple(_))));
        let scan = if res.is_empty() { None } else {
            let icase = s.keys[res[0]].icase;
            let keys = res.iter().map(|&r| &s.keys[r]);
            if keys.clone().any(|k| k.multi || k.icase != icase || k.ere != o.ere) { return None; }
            let mode = Mode { utf8: loc::cur(0).utf8, coll: if loc::cur(1).iso { Coll::Iso } else { Coll::Code }, icase };
            let pats: Vec<_> = keys.map(|k| k.bytes.as_slice()).collect();
            Some(Scan::new(Regex::any(&pats, mode, if o.ere { Syn::Sed } else { Syn::Bre }, Whole::No).ok()?, o.eol))
        };
        Some(Leap { scan, last, count })
    }
    pub fn all(mut self) -> i32 {
        if self.o.debug {
            let dest = if self.o.in_place.is_none() { 0 } else {
                self.outs.iter().enumerate().skip(1).find(|(_, d)| d.fd == 1).map(|(i, _)| i).unwrap_or_else(|| {
                    self.outs.push(Dest::new(1, self.o.eol));
                    self.outs.len() - 1
                })
            };
            match Trace::new(&self.s, dest) { Ok(t) => self.trace = Some(t), Err(e) => self.trace_error = Some(e) }
        }
        if self.i.files.is_empty() { cli::die(4, &[b"no input files"]) }
        let check_output = self.o.unbuffered || self.trace_error.is_some() && self.o.in_place.is_none();
        let mut quit = None;
        while quit.is_none() {
            if self.leap.is_some() { self.pass(); }
            if !self.next() { break; }
            if let Some(t) = &self.trace {
                let name: &[u8] = if self.i.fd == 0 { b"STDIN" } else { &self.i.name };
                debug::input(&mut self.outs[t.dest].buf, name, self.line, &self.space);
            }
            self.changed = false;
            let end = self.cycle();
            if self.trace.is_some() && matches!(end, End::Done | End::Drop) { self.annotate(None); }
            if let End::Quit(n) = end { quit = Some(n); }
            else {
                if matches!(end, End::Done) && !self.o.quiet { self.print(); }
                self.flush_later();
            }
            if check_output {
                self.flush_trace();
                for d in &mut self.outs {
                    if let Err(e) = d.try_flush() {
                        if d.buf.len() < BLOCK || d.buf.len() == BLOCK && d.buf.last() == Some(&d.eol) { d.write_failed(e, 0); }
                        d.failure(e, &[]);
                    }
                }
            }
        }
        // The next program goes on where this one stopped.
        if quit.is_some() && self.i.fd == 0 { let rest = self.i.buf.len() - self.i.pos; if rest > 0 { unsafe { sys::lseek(0, -(rest as i64), 1) }; } }
        self.close();
        for d in &mut self.outs { d.flush(); }
        for (d, name) in self.outs[1..].iter().zip(&self.s.files) {
            if d.fd > 2 { close_file(d.fd, name); }
        }
        close_file(1, b"stdout");
        if let Some(e) = self.trace_error { write_error(1, b"stdout", 0, e); }
        if self.status != 0 { self.status } else { quit.unwrap_or(0) }
    }

    // ---- input ----
    fn open(&mut self) -> bool {
        while self.i.at < self.i.files.len() {
            let f = self.i.files[self.i.at];
            self.i.at += 1;
            let editing = self.o.in_place.is_some();
            let std = f == b"-" && !editing;
            self.i.name = if self.o.follow && !std {
                self.outs[0].flush();
                edit::follow(f)
            } else { Cow::Borrowed(f) };
            let name = &*self.i.name;
            let opened = if editing {
                Edit::start(name, self.o.copy).map(|edit| {
                    let fd = edit.input.0;
                    self.outs[0].fd = edit.out.0;
                    self.outs[0].short = false;
                    self.outs[0].edit = Some(Box::new(edit));
                    (fd, sys::S_IFREG)
                })
            } else {
                let fd = if std { 0 } else { unsafe { sys::open(sys::cstr(name).as_ptr(), sys::O_RDONLY | sys::O_CLOEXEC, 0) } };
                if fd < 0 { Err(sys::errno()) } else { Ok((fd, sys::do_fstat(fd).map_or(0, |s| s.mode & sys::S_IFMT))) }
            };
            let (fd, kind) = match opened { Ok(f) => f, Err(e) => {
                self.outs[0].flush();
                cli::say(&[b"can't read ", name, b": ", &sys::strerr(e)]);
                self.status = 2;
                continue;
            } };
            if kind == sys::S_IFDIR {
                self.outs[0].flush();
                cli::die(4, &[b"read error on ", name, b": Is a directory"])
            }
            (self.i.fd, self.i.regular, self.i.eof, self.i.pos) = (fd, kind == sys::S_IFREG, false, 0);
            self.i.buf.clear();
            if std {
                if let Some(r) = self.ins.iter_mut().flatten().find(|r| r.fd.0 == 0) {
                    self.i.buf.extend_from_slice(&r.buf[r.pos..]);
                    r.buf.clear();
                    r.pos = 0;
                }
            }
            if self.o.separate {
                self.line = 0;
                self.hold.clear();
                for r in self.ins.iter_mut().flatten() { r.rewind(); }
                for c in &mut self.s.cmds { c.on = matches!(c.a, Some(Addr::Zero)); c.end = usize::MAX; }
            }
            return true;
        }
        false
    }
    fn close(&mut self) {
        let fd = core::mem::replace(&mut self.i.fd, -1);
        self.i.eof = true;
        if self.outs[0].edit.is_some() {
            self.outs[0].flush();
            self.flush_trace();
            let edit = self.outs[0].edit.take().unwrap();
            self.outs[0].fd = 1;
            if let Err(msg) = edit.finish(&self.i.name, self.o.in_place.unwrap()) { cli::die(4, &[&msg]); }
        } else if fd > 0 {
            if unsafe { sys::close(fd) } < 0 {
                let e = sys::errno();
                for d in &mut self.outs { d.flush(); }
                cli::die(4, &[b"couldn't close ", &self.i.name, b": ", &sys::strerr(e)])
            }
        }
    }
    /// Reads more of the file. False at its end.
    fn fill(&mut self) -> bool {
        let i = &mut self.i;
        if i.eof { return false; }
        if i.pos > 0 { let n = i.buf.len(); i.buf.copy_within(i.pos.., 0); i.buf.truncate(n - i.pos); i.pos = 0; }
        // Little at a time only where what's too much can't be given back.
        let want = if self.o.unbuffered && !i.regular { 1 } else { CHUNK - i.buf.len().min(CHUNK / 2) };
        if !i.regular && !self.outs[0].buf.is_empty() { let mut p = sys::Pollfd { fd: i.fd, events: 1, revents: 0 }; if unsafe { sys::poll(&mut p, 1, 0) } == 0 { self.outs[0].flush(); } }
        i.eof = !read_more(i.fd, &mut i.buf, want).unwrap_or_else(|e| read_error(&mut self.outs, &i.name, e));
        !i.eof
    }
    /// Whether the line just read is the last one.
    fn last(&mut self) -> bool {
        loop {
            if self.i.pos < self.i.buf.len() || self.fill() { return false; }
            if self.o.separate { return true; }
            // Only the next file can tell. What has been read of this one is used up.
            self.close();
            if !self.open() { return true; }
        }
    }
    /// The next line, into `spare`.
    fn take(&mut self) -> bool {
        loop {
            let mut from = self.i.pos;
            loop {
                if let Some(k) = memchr(&self.i.buf[from..], self.o.eol) {
                    self.spare.clear();
                    self.spare.extend_from_slice(&self.i.buf[self.i.pos..from + k]);
                    (self.i.pos, self.ended) = (from + k + 1, true);
                    self.line += 1;
                    return true;
                }
                from = self.i.buf.len() - self.i.pos;
                if !self.fill() { break; }
            }
            if self.i.pos < self.i.buf.len() {
                self.spare.clear();
                self.spare.extend_from_slice(&self.i.buf[self.i.pos..]);
                (self.i.pos, self.ended) = (self.i.buf.len(), false);
                self.line += 1;
                return true;
            }
            self.close();
            if !self.open() { return false; }
        }
    }
    fn next(&mut self) -> bool { let r = self.take(); if r { core::mem::swap(&mut self.space, &mut self.spare); } r }
    /// Passes over whole lines that no command waits for.
    fn pass(&mut self) {
        if self.s.cmds.iter().any(|c| c.on) { return; }
        loop {
            // The next line whose number matters.
            let mut stop = usize::MAX;
            for c in &self.s.cmds {
                let n = match c.a {
                    Some(Addr::Line(n)) if n > self.line => n,
                    // A preceding branch may have skipped the start of a range.
                    Some(Addr::Line(_)) if c.to.is_some() && c.end == usize::MAX => return,
                    Some(Addr::Step(f, _)) if f > self.line => f,
                    Some(Addr::Step(f, s)) => self.line.saturating_add(s - (self.line - f) % s),
                    _ => continue,
                };
                stop = stop.min(n);
            }
            let leap = self.leap.as_mut().unwrap();
            if self.i.eof && self.i.pos >= self.i.buf.len() { return; }
            if stop == self.line + 1 { return; }
            // Nothing more to do or to say about this file.
            if stop == usize::MAX && leap.scan.is_none() && !leap.last && self.o.quiet && !(leap.count && !self.o.separate && self.i.at < self.i.files.len()) {
                self.i.buf.clear();
                self.i.pos = 0;
                if self.i.regular { unsafe { sys::lseek(self.i.fd, 0, 2) }; self.i.eof = true; } else { while self.fill() { self.i.buf.clear(); } }
                return;
            }
            let Some(mut end) = rt::memrchr(&self.i.buf[self.i.pos..], self.o.eol).map(|k| self.i.pos + k + 1) else {
                // Let take scan a long record once, starting where each read left off.
                if self.i.buf.len() - self.i.pos >= CHUNK || !self.fill() { return; }
                continue;
            };
            // Whether a line is the last isn't known before there's another.
            if leap.last { end = rt::memrchr(&self.i.buf[self.i.pos..end - 1], self.o.eol).map_or(self.i.pos, |k| self.i.pos + k + 1); }
            let from = self.i.pos;
            if end == from { if self.i.eof || self.i.buf.len() - from > 2 * CHUNK { return; } if leap.last { let n = self.i.buf.len(); if !self.fill() { return; } if self.i.buf.len() == n { return; } continue; } return; }
            let all = end;
            if stop != usize::MAX {
                // As many lines as there are before it.
                let mut left = stop - 1 - self.line;
                let mut at = from;
                while at < end { let e = (at + 4096).min(end); let n = rt::count(&self.i.buf[at..e], self.o.eol); if n >= left { break; } left -= n; at = e; }
                while at < end && left > 0 { at += memchr(&self.i.buf[at..end], self.o.eol).unwrap() + 1; left -= 1; }
                end = at;
            }
            if let Some(s) = &mut leap.scan { if end > from { if let Some((a, _)) = s.find(&self.i.buf[..end], from) { end = a; } } }
            if leap.count { self.line += rt::count(&self.i.buf[from..end], self.o.eol); }
            if !self.o.quiet && end > from {
                let d = &mut self.outs[0];
                d.ready();
                d.put(&self.i.buf[from..end]);
            }
            self.i.pos = end;
            if end < all { return; }
            // Everything here was passed over.
            if !self.fill() { return; }
        }
    }

    // ---- output ----
    fn annotate(&mut self, command: Option<usize>) {
        let Some(t) = &mut self.trace else { return };
        let buf = &mut self.outs[t.dest].buf;
        if let Some(k) = command {
            buf.extend(b"COMMAND: ");
            t.show(k, &self.s.cmds[k].act, buf);
        } else { buf.extend(b"END-OF-CYCLE:\n"); }
        if buf.len() >= OUT { self.flush_trace(); }
    }
    fn flush_trace(&mut self) {
        let Some(t) = &self.trace else { return };
        let d = &mut self.outs[t.dest];
        if let Err(e) = d.try_flush() {
            if t.dest == 0 { d.failure(e, &[]); }
            // Report a separate stdout error after closing the in-place edit.
            d.buf.clear();
            self.trace_error = Some(e);
            self.trace = None;
        }
    }
    fn print(&mut self) { self.outs[0].line(&self.space, self.ended); }
    fn say(&mut self, t: &[u8]) { let d = &mut self.outs[0]; d.ready(); d.put(t); }
    fn write_file(&mut self, k: usize, first: bool) {
        let eol = self.o.eol;
        let n = if first { memchr(&self.space, eol) } else { None };
        let (main, files) = self.outs.split_first_mut().unwrap();
        let d = &mut files[k];
        // w /dev/stdout shares the stream, but tracks its own missing line end.
        let shared = d.fd == main.fd;
        if shared { core::mem::swap(&mut main.buf, &mut d.buf); }
        let text = &self.space[..n.unwrap_or(self.space.len())];
        let before = d.buf.len() + d.short as usize;
        let mut rc = d.try_line(text, n.is_some() || self.ended);
        // A failed w must stop an in-place edit before the replacement is installed.
        if rc.is_ok() && (self.o.unbuffered || d.fd == 2 || d.buf.len() > BLOCK || before == 0 && text.len() >= BLOCK) {
            rc = d.try_flush();
        }
        if let Err(e) = rc {
            main.edit.take();
            let count = if before + text.len() > BLOCK || before == 0 && text.len() >= BLOCK { text.len() }
                else if d.buf.len() > BLOCK { 1 } else { 0 };
            write_error(d.fd, &self.s.files[k], count, e);
        }
        if shared { core::mem::swap(&mut main.buf, &mut d.buf); }
    }
    fn flush_later(&mut self) {
        if self.later.is_empty() { return; }
        self.outs[0].ready();
        for item in self.later.drain(..) {
            match item {
                Later::Command(k) => match &self.s.cmds[k].act {
                    Do::Append(t) => self.outs[0].put(t),
                    Do::Read(f, _) => Self::read_file(f, &mut self.outs, &mut self.spare),
                    _ => unreachable!(),
                }
                Later::Line(a, b) => self.outs[0].put(&self.queued[a..b]),
            }
        }
        self.queued.clear();
    }
    fn read_file(f: &[u8], outs: &mut [Dest], buf: &mut Vec<u8>) {
        let Ok(fd) = fs::open(CWD, f, sys::O_RDONLY, 0) else { return };
        loop {
            buf.clear();
            if !read_more(fd.0, buf, OUT).unwrap_or_else(|e| read_error(outs, f, e)) { break; }
            outs[0].put(buf);
        }
    }
    /// What a shell command prints.
    fn shell(&mut self, c: &[u8]) -> Vec<u8> {
        self.flush_trace();
        for d in &mut self.outs { d.flush(); }
        let mut o = vec![];
        let mut p = [0i32; 2];
        unsafe {
            if sys::pipe2(p.as_mut_ptr(), 0) < 0 { return o; }
            let pid = sys::fork();
            if pid == 0 { sys::dup2(p[1], 1); sys::close(p[0]); sys::close(p[1]); let c = sys::cstr(c); sys::execve(b"/bin/sh\0".as_ptr(), [b"sh\0".as_ptr(), b"-c\0".as_ptr(), c.as_ptr(), core::ptr::null()].as_ptr(), rt::ENVP); sys::_exit(127); }
            sys::close(p[1]);
            let _ = sys::read_all(p[0], &mut o);
            sys::close(p[0]);
            sys::waitpid(pid, core::ptr::null_mut(), 0);
        }
        o
    }

    // ---- commands ----
    #[cold]
    fn error(&mut self, msg: &[u8]) -> ! {
        let skip = self.outs[0].edit.take().is_some() as usize;
        for d in &mut self.outs[skip..] { d.flush(); }
        self.s.runtime_error(msg)
    }
    fn hits(&mut self, r: Option<usize>, address: usize) -> bool {
        if r.is_some() { self.used.re = r; self.used.address = Some(address); }
        let Some(r) = self.used.re else { self.error(b"no previous regular expression") };
        if let Some(p) = &self.plain[r] { return memmem(&self.space, p).is_some(); }
        self.s.res[r].find(&self.space, 0).is_some()
    }
    fn applies(&mut self, k: usize) -> bool {
        let c = &self.s.cmds[k];
        let Some(a) = c.a else { return true };
        let l = self.line;
        let to = c.to;
        if !c.on {
            let first = match a {
                Addr::Line(n) if to.is_some() => n <= l && c.end == usize::MAX,
                Addr::Line(n) => n == l, Addr::Step(f, s) => l >= f && (l - f) % s == 0,
                Addr::Last => self.last(), Addr::Re(r) => self.hits(r, 2*k), Addr::Zero => false,
            };
            if !first { return false; }
            let end = match to {
                None => return true,
                Some(To::Line(n)) => {
                    let c = &mut self.s.cmds[k];
                    c.on = n > l;
                    c.end = n;
                    return l <= n || !matches!(a, Addr::Line(f) if f < l);
                }
                Some(To::Step(f, s)) if l >= f && (l - f) % s == 0 => l,
                Some(To::Plus(n)) => l.saturating_add(n),
                Some(To::Multiple(0)) => l,
                Some(To::Multiple(m)) => l.saturating_add(m - l % m),
                Some(To::Last) if self.last() => l,
                _ => usize::MAX,
            };
            let c = &mut self.s.cmds[k];
            c.on = end > l;
            c.end = end;
            return true;
        }
        let end = match to {
            Some(To::Line(_) | To::Plus(_) | To::Multiple(_)) => {
                let e = c.end;
                if l >= e { self.s.cmds[k].on = false; }
                return l <= e || !matches!(to, Some(To::Line(_)));
            }
            Some(To::Step(f, s)) => l >= f && (l - f) % s == 0,
            Some(To::Last) => self.last(), Some(To::Re(r)) => self.hits(r, 2*k+1), None => true,
        };
        if end { self.s.cmds[k].on = false; self.s.cmds[k].end = l; }
        true
    }
    fn cycle(&mut self) -> End {
        let eol = self.o.eol;
        let mut k = 0;
        while k < self.s.cmds.len() {
            if self.trace.is_some() { self.annotate(Some(k)); }
            let c = &self.s.cmds[k];
            let no = c.not;
            if (c.a.is_none() || self.applies(k)) == no {
                k = match self.s.cmds[k].act { Do::Open(e) => e, _ => k + 1 };
                continue;
            }
            match &self.s.cmds[k].act {
                Do::Open(_) | Do::Close | Do::Label(_) => {}
                Do::Append(_) | Do::Read(_, false) => self.later.push(Later::Command(k)),
                Do::Insert(t) => { self.outs[0].text(t); }
                Do::Change(t) => { let c = &self.s.cmds[k]; if !c.on || c.not { self.outs[0].text(t); } return End::Drop; }
                Do::Branch(t) => { k = *t; continue; }
                Do::Test(t) => if core::mem::take(&mut self.changed) { k = *t; continue; },
                Do::TestNot(t) => if !core::mem::take(&mut self.changed) { k = *t; continue; },
                Do::Delete => return End::Drop,
                Do::DeleteFirst => {
                    let Some(n) = memchr(&self.space, eol) else { return End::Skip };
                    self.space.drain(..n + 1);
                    if let Some(t) = &self.trace { debug::pattern(&mut self.outs[t.dest].buf, &self.space); }
                    k = 0; continue;
                }
                Do::Eval(c) => { let c = c.clone(); if c.is_empty() { let t = core::mem::take(&mut self.space); self.space = self.shell(&t); if self.space.last() == Some(&eol) { self.space.pop(); } } else { let t = self.shell(&c); self.say(&t); if let Some(d) = &mut self.trace { d.evaluated(k); } } }
                Do::Name => { self.outs[0].line(&self.i.name, true); }
                Do::Get => { self.space.clear(); self.space.extend_from_slice(&self.hold); self.ended = self.hold_ended; }
                Do::GetAdd => { self.space.push(eol); self.space.extend_from_slice(&self.hold); self.ended = self.hold_ended; }
                Do::Hold => { self.hold.clear(); self.hold.extend_from_slice(&self.space); self.hold_ended = self.ended; }
                Do::HoldAdd => { self.hold.push(eol); self.hold.extend_from_slice(&self.space); self.hold_ended = self.ended; }
                Do::Swap => { core::mem::swap(&mut self.space, &mut self.hold); core::mem::swap(&mut self.ended, &mut self.hold_ended); }
                Do::List(n) => self.outs[0].list(&self.space, n.unwrap_or(self.o.wrap)),
                Do::Next => {
                    if !self.o.quiet { self.print(); }
                    if self.last() { return End::Drop; }
                    self.flush_later();
                    if !self.next() { return End::Drop; }
                    self.changed = false;
                }
                Do::NextAdd => {
                    if self.last() { if self.o.posix { return End::Drop; } return End::Done; }
                    self.flush_later();
                    if !self.take() { return End::Drop; }
                    self.changed = false;
                    self.space.push(eol);
                    self.space.extend_from_slice(&self.spare);
                }
                Do::Print => self.print(),
                Do::PrintFirst => { let n = memchr(&self.space, eol).unwrap_or(self.space.len()); self.outs[0].line(&self.space[..n], n < self.space.len() || self.ended); }
                Do::Quit(n) => {
                    let n = n.unwrap_or(0) as i32;
                    if !self.o.quiet { self.print(); }
                    self.outs[0].ready();
                    self.flush_later();
                    return End::Quit(n);
                }
                Do::QuitNow(n) => return End::Quit(n.unwrap_or(0) as i32),
                Do::Read(f, true) => Self::read_file(f, &mut self.outs, &mut self.spare),
                Do::ReadLine(i) => {
                    if let Some(r) = &mut self.ins[*i] {
                        let a = self.queued.len();
                        if let Err(e) = r.line(&mut self.i, &mut self.queued, eol) { read_error(&mut self.outs, &self.s.inputs[*i], e); }
                        if self.queued.len() > a { self.later.push(Later::Line(a, self.queued.len())); }
                    }
                }
                Do::Subst(_) => self.subst(k),
                Do::Write(f) => self.write_file(*f, false),
                Do::WriteFirst(f) => self.write_file(*f, true),
                Do::Map(m) => {
                    if let Some(b) = &m.bytes { for c in &mut self.space { *c = b[*c as usize]; } } else {
                        let utf8 = loc::cur(0).utf8;
                        let (mut o, mut i) = (Vec::with_capacity(self.space.len()), 0);
                        while i < self.space.len() { let (c, n) = decode(&self.space, i, utf8); match m.from.iter().position(|x| *x == c) { Some(p) => o.extend_from_slice(&m.to[p]), None => o.extend_from_slice(&self.space[i..i + n]) } i += n; }
                        self.space = o;
                    }
                }
                Do::Zap => self.space.clear(),
                Do::Number => { self.outs[0].line(bare::num::digits(self.line as u64, &mut [0; 20]), true); }
            }
            if let Some(t) = &self.trace {
                let buf = &mut self.outs[t.dest].buf;
                match self.s.cmds[k].act {
                    Do::Get | Do::Hold | Do::HoldAdd => debug::hold(buf, &self.hold),
                    Do::Swap => { debug::pattern(buf, &self.space); debug::hold(buf, &self.hold); }
                    Do::GetAdd | Do::Subst(_) | Do::Map(_) | Do::Zap | Do::Next | Do::NextAdd => debug::pattern(buf, &self.space),
                    _ => {}
                }
            }
            k += 1;
        }
        End::Done
    }
    fn subst(&mut self, k: usize) {
        let Do::Subst(s) = &self.s.cmds[k].act else { return };
        if s.re.is_some() { self.used.re = s.re; self.used.address = None; }
        let Some(r) = self.used.re else { self.error(b"no previous regular expression") };
        // GNU checks each address's capture count only when first reused by s//.
        if let Some(i) = self.used.address.take() {
            if self.used.checked.is_empty() { self.used.checked.resize(2 * self.s.cmds.len(), false); }
            if !core::mem::replace(&mut self.used.checked[i], true) && !self.o.posix && s.groups > self.s.res[r].ngroup {
                self.error(s.invalid().as_bytes())
            }
        }
        let t = &self.space;
        let re = &mut self.s.res[r];
        let out = &mut self.spare;
        out.clear();
        let (mut from, mut n, mut did, utf8) = (0, 0, false, loc::cur(0).utf8);
        // Where the text before the next match starts.
        let mut kept = 0;
        let mut after = None;
        let groups = s.groups != 0 || self.trace.is_some();
        while from <= t.len() {
            let caps;
            let (a, b) = if let (Some(p), false) = (&self.plain[r], groups) { let Some(i) = memmem(&t[from..], p) else { break }; caps = None; (from + i, from + i + p.len()) }
                else if groups {
                    caps = re.exec_at(t, from);
                    let Some(c) = &caps else { break };
                    if from == 0 { if let Some(d) = &self.trace { debug::registers(&mut self.outs[d.dest].buf, t, c); } }
                    c[0].unwrap()
                }
                else { caps = None; match re.find(t, from) { Some(m) => m, None => break } };
            // Nothing right after a match isn't another match.
            let empty = a == b && after == Some(a);
            after = Some(b);
            if !empty {
                n += 1;
                if n >= s.nth.max(1) {
                    out.extend_from_slice(&t[kept..a]);
                    match &s.fixed { Some(f) => out.extend_from_slice(f), None => fill(out, &s.parts, t, (a, b), caps.as_ref(), utf8) }
                    kept = b;
                    did = true;
                    if !s.global { break; }
                }
            }
            from = b;
            if a == b { if b >= t.len() { break; } from += 1; }
        }
        if !did { return; }
        out.extend_from_slice(&t[kept..]);
        self.changed = true;
        let (print, eval, file) = (s.print, s.eval, s.file);
        core::mem::swap(&mut self.space, &mut self.spare);
        if print == 1 && eval { self.print(); }
        if eval { let c = core::mem::take(&mut self.space); self.space = self.shell(&c); if self.space.last() == Some(&self.o.eol) { self.space.pop(); } }
        if print > 0 && !(print == 1 && eval) { self.print(); }
        if let Some(f) = file { self.write_file(f, false); }
    }
}
/// Appends a replacement with the groups filled in and the case changed.
fn fill(o: &mut Vec<u8>, parts: &[Part], t: &[u8], whole: (usize, usize), caps: Option<&bare::regex::Caps>, utf8: bool) {
    let (mut all, mut one) = (0u8, 0u8);
    for p in parts {
        let s = match p {
            Part::Text(s) => &s[..],
            Part::Group(0) => &t[whole.0..whole.1],
            Part::Group(n) => match caps.and_then(|c| *c.get(*n)?) { Some((a, b)) => &t[a..b], None => b"" },
            Part::Case(c) => { match c { b'l' | b'u' => one = *c, b'E' => (all, one) = (0, 0), _ => (all, one) = (*c, 0) } continue; }
        };
        if all == 0 && one == 0 { o.extend_from_slice(s); continue; }
        let mut i = 0;
        while i < s.len() {
            let (c, n) = decode(s, i, utf8);
            let how = if one != 0 { core::mem::take(&mut one) } else { all };
            if !utf8 && c >= 128 && how != 0 { o.push(255); } else if (0xDC80..0xDD00).contains(&c) || how == 0 { o.extend_from_slice(&s[i..i + n]); } else { let c = if matches!(how, b'u' | b'U') { loc::upper(c) } else { loc::lower(c) }; if utf8 { loc::push_utf8(o, c); } else { o.push(c as u8); } }
            i += n;
        }
    }
}
