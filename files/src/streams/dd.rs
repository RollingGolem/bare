// dd keeps input records, conversion records and output records independent.
use super::*;
mod convert;
mod stats;
use stats::{Level, Stats};

const ASCII: u32 = 1;
const EBCDIC: u32 = 2;
const IBM: u32 = 4;
const BLOCK: u32 = 8;
const UNBLOCK: u32 = 16;
const LCASE: u32 = 32;
const UCASE: u32 = 64;
const SWAB: u32 = 128;
const SPARSE: u32 = 256;
const PAD: u32 = 512;
const EXCL: u32 = 1024;
const NOCREAT: u32 = 2048;
const NOTRUNC: u32 = 4096;
const NOERROR: u32 = 8192;
const DATA: u32 = 16384;
const SYNC: u32 = 32768;
const TRANSLATE: u32 = ASCII | EBCDIC | IBM | LCASE | UCASE;
const TRANSFORM: u32 = TRANSLATE | BLOCK | UNBLOCK | SWAB;

const DIRECT: i32 = 1 << 14;
const DIRECTORY: i32 = 1 << 16;
const DSYNC: i32 = 1 << 12;
const O_SYNC: i32 = 1 << 20 | DSYNC;
const NOCTTY: i32 = 1 << 8;
const NOFOLLOW: i32 = 1 << 17;
const NOATIME: i32 = 1 << 18;
const NOCACHE: i32 = 1 << 24;
const FULL: i32 = 1 << 25;
const COUNT_BYTES: i32 = 1 << 26;
const SKIP_BYTES: i32 = 1 << 27;
const SEEK_BYTES: i32 = 1 << 28;
const OPEN_FLAGS: i32 = NOCACHE - 1;
const S_IFCHR: u32 = 0o020000;
const S_IFBLK: u32 = 0o060000;

#[derive(Default)]
struct Config {
    input: Option<&'static [u8]>, output: Option<&'static [u8]>,
    ibs: usize, obs: usize, cbs: usize, single: bool,
    skip: usize, seek: usize, count: usize, tail: usize,
    conv: u32, iflag: i32, oflag: i32, level: Level,
}

const LONG: &[Long] = &[Long("help", 256, 0), Long("version", 257, 0)];
const HELP: &[u8] = b"Usage: dd [OPERAND]...
Copy input records to output with optional conversion.
  if=FILE of=FILE               default to standard input and output
  bs=N or ibs=N obs=N           block sizes (default 512)
  count=N skip=N seek=N         input limit, input skip, output skip (blocks)
  cbs=N                         record size for block and unblock
  status=none|noxfer|progress   control transfer reports
  conv=LIST   ascii,ebcdic,ibm,block,unblock,lcase,ucase,sparse,swab,sync,
              excl,nocreat,notrunc,noerror,fdatasync,fsync
  iflag=LIST oflag=LIST   append,direct,directory,dsync,sync,nonblock,
              noatime,nocache,noctty,nofollow,fullblock (input only)
N allows products with x and multipliers c, w, b, K, kB, MiB, etc.
End count, skip or seek in B to count bytes. iseek=skip, oseek=seek.
";

fn invalid(what: &[u8], part: &[u8], warn: usize) -> ! {
    warnings(warn);
    say(&[b"invalid ", what, b": ", &quoted(part)]);
    usage1()
}

fn flag(s: &[u8], input: bool, warn: usize) -> i32 {
    match s {
        b"append" => sys::O_APPEND, b"direct" => DIRECT, b"directory" => DIRECTORY,
        b"dsync" if !input => DSYNC, b"sync" | b"dsync" => O_SYNC,
        b"nonblock" => NONBLOCK, b"noatime" => NOATIME, b"nocache" => NOCACHE,
        b"noctty" => NOCTTY, b"nofollow" => NOFOLLOW, b"fullblock" if input => FULL,
        b"count_bytes" => COUNT_BYTES, b"skip_bytes" => SKIP_BYTES, b"seek_bytes" => SEEK_BYTES,
        _ => invalid(if input { b"input flag" } else { b"output flag" }, s, warn),
    }
}

fn conversion(s: &[u8], warn: usize) -> u32 {
    match s {
        b"ascii" => ASCII | UNBLOCK, b"ebcdic" => EBCDIC | BLOCK, b"ibm" => IBM | BLOCK,
        b"block" => BLOCK, b"unblock" => UNBLOCK, b"lcase" => LCASE, b"ucase" => UCASE,
        b"swab" => SWAB, b"sparse" => SPARSE, b"sync" => PAD, b"excl" => EXCL, b"nocreat" => NOCREAT,
        b"notrunc" => NOTRUNC, b"noerror" => NOERROR, b"fdatasync" => DATA, b"fsync" => SYNC,
        _ => invalid(b"conversion", s, warn),
    }
}

fn multiplier(word: &[u8]) -> Result<usize, bool> {
    let s = trim_space(word);
    let s = s.strip_prefix(b"+").unwrap_or(s);
    let k = s.iter().take_while(|b| b.is_ascii_digit()).count();
    let rest = &s[k..];
    if k == 0 && (s.len() != word.len() || rest.is_empty() || rest == b"B") { return Err(false); }
    let n = if k == 0 { 1 } else { s[..k].iter().fold(0usize, |n, &b| n.saturating_mul(10).saturating_add((b - b'0') as usize)) };
    let (mul, len) = match rest {
        b"" | b"B" => (1, rest.len()),
        [c @ (b'c' | b'w' | b'b'), tail @ ..] => (match c { b'w' => 2, b'b' => 512, _ => 1 }, 1 + tail.starts_with(b"B") as usize),
        [p, tail @ ..] if b"kKMGTPEZYRQ".contains(p) => {
            let len = match tail { [b'i', b'B', ..] => 3, [b'B' | b'D', ..] => 2, _ => 1 };
            (unit(&rest[..len]).unwrap(), len)
        }
        _ => (1, 0),
    };
    let n = n.saturating_mul(mul);
    if len == rest.len() { Ok(n) } else { Err(n > isize::MAX as usize) }
}

fn warnings(count: usize) -> bool {
    (0..count).any(|_| warning(&[b"warning: ", &quoted(b"0x"), b" is a zero multiplier; use ", &quoted(b"00x"), b" if that is intended"]))
}

fn quantity(s: &[u8], size: bool, warn: &mut usize) -> usize {
    let invalid = |warnings_so_far, large: bool| -> ! {
        warnings(warnings_so_far);
        die(1, &[b"invalid number: ", &named(s), if large { b": Value too large for defined data type" } else { b"" }])
    };
    let mut total = 1usize;
    let mut parts = s.split(|&b| b == b'x').peekable();
    let mut zeros = 0;
    while let Some(p) = parts.next() {
        let n = multiplier(p).unwrap_or_else(|large| invalid(*warn, large));
        if p == b"0" && parts.peek().is_some() { zeros += 1; }
        total = total.saturating_mul(n);
    }
    *warn += zeros;
    if total > isize::MAX as usize || size && total == 0 {
        invalid(*warn, total != 0);
    }
    total
}

pub(super) fn run(args: &[&'static [u8]]) -> i32 {
    let mut o = Options::new(args, b"", b"", LONG, usage1);
    if let Some((c, _)) = o.next() { return match c { 256 => help(HELP), 257 => about(), _ => o.invalid(c) }; }
    let mut cfg = Config { ibs: 512, obs: 512, count: usize::MAX, ..Config::default() };
    let (mut bs, mut warn) = (0, 0);
    let (mut count_bytes, mut skip_bytes, mut seek_bytes) = (false, false, false);
    for &arg in &o.free {
        let unknown = || -> ! { warnings(warn); say(&[b"unrecognized operand ", &named(arg)]); usage1() };
        let Some(k) = rt::memchr(arg, b'=') else { unknown() };
        let (name, val) = (&arg[..k], &arg[k + 1..]);
        let words = val.split(|&b| b == b',');
        match name {
            b"if" => cfg.input = Some(val),
            b"of" => cfg.output = Some(val),
            b"bs" => bs = quantity(val, true, &mut warn),
            b"ibs" => cfg.ibs = quantity(val, true, &mut warn),
            b"obs" => cfg.obs = quantity(val, true, &mut warn),
            b"cbs" => cfg.cbs = quantity(val, true, &mut warn),
            b"skip" | b"iseek" => { cfg.skip = quantity(val, false, &mut warn); skip_bytes = val.contains(&b'B'); }
            b"seek" | b"oseek" => { cfg.seek = quantity(val, false, &mut warn); seek_bytes = val.contains(&b'B'); }
            b"count" => { cfg.count = quantity(val, false, &mut warn); count_bytes = val.contains(&b'B'); }
            b"conv" => for w in words { cfg.conv |= conversion(w, warn); }
            b"iflag" => for w in words { cfg.iflag |= flag(w, true, warn); }
            b"oflag" => for w in words { cfg.oflag |= flag(w, false, warn); }
            b"status" => for w in words {
                cfg.level = match w { b"none" => Level::None, b"noxfer" => Level::Records, b"progress" => Level::Progress, _ => invalid(b"status level", w, warn) };
            }
            _ => unknown(),
        }
    }
    if bs != 0 { cfg.ibs = bs; cfg.obs = bs; }
    cfg.single = bs != 0 && cfg.conv & TRANSFORM == 0;
    if cfg.cbs == 0 { cfg.conv &= !(BLOCK | UNBLOCK); }
    let conflict = |msg: &[u8]| -> ! { warnings(warn); die(1, &[b"cannot combine ", msg]) };
    if (cfg.conv & (ASCII | EBCDIC | IBM)).count_ones() > 1 { conflict(b"any two of {ascii,ebcdic,ibm}"); }
    for (pair, msg) in [(BLOCK | UNBLOCK, &b"block and unblock"[..]), (LCASE | UCASE, b"lcase and ucase"), (EXCL | NOCREAT, b"excl and nocreat")] {
        if cfg.conv & pair == pair { conflict(msg); }
    }
    for f in [cfg.iflag, cfg.oflag] {
        if f & (DIRECT | NOCACHE) == DIRECT | NOCACHE { conflict(b"direct and nocache"); }
    }
    if cfg.count != usize::MAX && (count_bytes || cfg.iflag & COUNT_BYTES != 0) { cfg.tail = cfg.count % cfg.ibs; cfg.count /= cfg.ibs; }
    if !skip_bytes && cfg.iflag & SKIP_BYTES == 0 { cfg.skip = cfg.skip.saturating_mul(cfg.ibs); }
    if !seek_bytes && cfg.oflag & SEEK_BYTES == 0 { cfg.seek = cfg.seek.saturating_mul(cfg.obs); }
    if cfg.ibs.max(cfg.obs) > 1 << 30 || cfg.seek.max(cfg.skip) > isize::MAX as usize { cli::original(args); }
    // Storage devices, recovery from media errors and seeking on named pipes need GNU's device handling.
    for (fd, path, flags) in [(0, cfg.input, cfg.iflag), (1, cfg.output, cfg.oflag)] {
        let info = if let Some(name) = path { sys::do_stat(name, true) } else { sys::do_fstat(fd) };
        if let Some(s) = info {
            let kind = s.mode & sys::S_IFMT;
            let inherited = if path.is_none() { unsafe { sys::fcntl(fd, 3, 0) } } else { 0 };
            if inherited & !flags & DIRECT != 0 { cli::original(args); }
            if kind == S_IFBLK || kind == S_IFCHR && path.is_some() && !matches!(s.rdev, 0x103 | 0x105 | 0x107..=0x109) { cli::original(args); }
            if fd == 0 && cfg.conv & NOERROR != 0 && (kind == sys::S_IFDIR || kind == S_IFCHR && !matches!(s.rdev, 0x103 | 0x105)
                || (flags | inherited) & (NONBLOCK | DIRECT) != 0) { cli::original(args); }
            if fd == 1 && cfg.seek != 0 && path.is_some() && kind == sys::S_IFIFO { cli::original(args); }
        }
    }
    let failed = warnings(warn);
    cfg.execute() | failed as i32
}

impl Config {
    fn name(&self, fd: i32) -> &[u8] {
        if fd == 0 { self.input.unwrap_or(b"standard input") } else { self.output.unwrap_or(b"standard output") }
    }
    fn report(&self, fd: i32, action: &[u8], e: i32) { say(&[action, &named(self.name(fd)), b": ", &sys::strerr(e)]); }

    fn setup(&self, fd: i32, path: Option<&[u8]>, flags: i32, stats: &mut Stats) {
        if let Some(file) = path {
            let name = sys::cstr(file);
            let mut flags = flags & OPEN_FLAGS;
            if fd == 1 {
                if self.conv & NOCREAT == 0 { flags |= sys::O_CREAT; }
                if self.conv & EXCL != 0 { flags |= sys::O_EXCL; }
                // A byte seek below one whole output block still opens with O_TRUNC.
                if self.seek < self.obs && self.conv & NOTRUNC == 0 { flags |= sys::O_TRUNC; }
                flags |= if self.seek < self.obs { sys::O_WRONLY } else { sys::O_RDWR };
            }
            let mut open = |flags| loop {
                stats.check();
                let f = unsafe { sys::open(name.as_ptr(), flags, 0o666) };
                if f >= 0 || sys::errno() != sys::EINTR { break f; }
            };
            let mut new = open(flags);
            if new < 0 && flags & sys::O_RDWR != 0 { new = open(flags & !sys::O_RDWR | sys::O_WRONLY); }
            if new < 0 || new != fd && unsafe { sys::dup2(new, fd) } < 0 { self.report(fd, b"failed to open ", sys::errno()); cli::exit(1); }
            if new != fd { unsafe { sys::close(new); } }
        } else if flags & OPEN_FLAGS != 0 {
            let old = unsafe { sys::fcntl(fd, 3, 0) };
            let flags = old | (flags & OPEN_FLAGS);
            if old < 0 { self.report(fd, b"setting flags for ", sys::errno()); cli::exit(1); }
            if flags & DIRECTORY != 0 && !sys::do_fstat(fd).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFDIR) {
                self.report(fd, b"setting flags for ", 20); cli::exit(1);
            }
            if flags != old && unsafe { sys::fcntl(fd, 4, flags) } < 0 { self.report(fd, b"setting flags for ", sys::errno()); cli::exit(1); }
        }
    }

    fn execute(&self) -> i32 {
        let mut stats = Stats::new(self.level);
        self.setup(0, self.input, self.iflag, &mut stats);
        self.setup(1, self.output, self.oflag, &mut stats);
        if self.seek >= self.obs && self.output.is_some() && self.conv & NOTRUNC == 0 {
            if let Err(e) = truncate(self.seek) {
                if sys::do_fstat(1).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFREG) { self.report(1, b"failed to truncate ", e); return 1; }
            }
        }
        let warn = self.level != Level::None && self.single && ((1..usize::MAX).contains(&self.count) || self.skip >= self.ibs);
        stats.start();
        let mut copy = Transfer { cfg: self, stats, hole: false, direct: self.oflag & DIRECT != 0,
            bytes_in: 0, previous: warn.then_some(0), failed_block: false };
        let mut status = copy.transfer().is_err() as i32;
        if !copy.finish() { if copy.failed_block { return 1; } status = 1; }
        copy.stats.report();
        status | copy.stats.write_error as i32
    }
}

fn truncate(end: usize) -> Result<(), i32> {
    let r = unsafe { rt::call(77, 1, end, 0, 0, 0, 0) };
    if r < 0 { Err(-r as i32) } else { Ok(()) }
}

// Keep nocache's working set bounded. At EOF an empty length includes the rest of the file.
const CACHE_CHUNK: usize = 256 << 10;
fn discard(fd: i32, total: usize, pending: usize, size: usize) -> Result<(), i32> {
    let end = unsafe { sys::lseek(fd, 0, 1) };
    if end < 0 { return Err(sys::errno()); }
    let start = if size == 0 && total < CACHE_CHUNK { 0 } else { (end as usize).saturating_sub(pending) };
    let r = unsafe { rt::call(221, fd as usize, start, size, 4, 0, 0) }; // POSIX_FADV_DONTNEED
    if r < 0 { Err(-r as i32) } else { Ok(()) }
}
fn release(fd: i32, total: usize, added: usize) {
    let pending = added + (total - added) % CACHE_CHUNK;
    if pending >= CACHE_CHUNK { let _ = discard(fd, total, pending, pending - pending % CACHE_CHUNK); }
}

struct Transfer<'a> {
    cfg: &'a Config, stats: Stats, hole: bool, direct: bool, bytes_in: usize, previous: Option<usize>,
    failed_block: bool,
}

fn aligned(mem: &mut [u8], n: usize) -> &mut [u8] {
    let start = if mem.len() == n { 0 } else { mem.as_ptr().align_offset(4096) };
    &mut mem[start..start + n]
}

fn zero(b: &[u8]) -> bool {
    #[target_feature(enable = "avx2")]
    unsafe fn all_zero(chunks: &[[u8; 128]]) -> bool {
        use core::arch::x86_64::*;
        chunks.iter().all(|c| {
            let load = |i| _mm256_loadu_si256(c.as_ptr().add(i).cast());
            let x = _mm256_or_si256(_mm256_or_si256(load(0), load(32)), _mm256_or_si256(load(64), load(96)));
            _mm256_testz_si256(x, x) != 0
        })
    }
    let (chunks, tail) = b.as_chunks::<128>();
    let zero = if rt::has(1) { unsafe { all_zero(chunks) } } else { chunks.iter().all(|v| *v == [0; 128]) };
    zero && tail.iter().all(|&x| x == 0)
}

impl Transfer<'_> {
    fn input(&mut self, data: &mut [u8]) -> Result<usize, i32> {
        let cfg = self.cfg;
        let mut used = 0;
        while used < data.len() {
            self.stats.check();
            let n = unsafe { sys::read(0, data.as_mut_ptr().add(used), data.len() - used) };
            if n == 0 { break; }
            if n < 0 {
                if sys::errno() == sys::EINTR { continue; }
                if let Some(last) = &mut self.previous { *last = 0; }
                return Err(sys::errno());
            }
            used += n as usize;
            if cfg.iflag & FULL == 0 {
                if let Some(last) = self.previous {
                    if last > 0 && last < data.len() {
                        self.stats.write_error |= warning(&[b"warning: partial read (", last.to_string().as_bytes(),
                            if last == 1 { b" byte" } else { b" bytes" }, b"); suggest iflag=fullblock"]);
                        self.previous = None;
                    } else { self.previous = Some(if used < cfg.ibs { used } else { 0 }); }
                }
                break;
            }
        }
        Ok(used)
    }

    fn skip(&mut self, buf: &mut [u8]) -> Result<(), ()> {
        let cfg = self.cfg;
        let offset = unsafe { sys::lseek(0, cfg.skip as i64, 1) };
        let short = if offset >= 0 {
            sys::do_fstat(0).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFREG && s.size > 0 && offset > s.size)
        } else {
            let (mut left, mut done) = (cfg.skip, 0);
            while left != 0 {
                let take = left.min(cfg.ibs);
                match self.input(&mut buf[..take]) {
                    Ok(0) => break,
                    Ok(n) => done += n,
                    Err(e) => {
                        cfg.report(0, b"error reading ", e);
                        if cfg.conv & NOERROR != 0 { self.stats.report(); }
                        return Err(());
                    }
                }
                left -= take;
            }
            done != cfg.skip
        };
        if short && cfg.level != Level::None { self.stats.write_error |= warning(&[&prefix(cfg.name(0)), b": cannot skip to specified offset"]); }
        Ok(())
    }

    fn transfer(&mut self) -> Result<(), ()> {
        let cfg = self.cfg;
        let extra = if (cfg.iflag | cfg.oflag) & DIRECT != 0 { 4095 } else { 0 };
        let mut input = vec![0; cfg.ibs + extra];
        let buf = aligned(&mut input, cfg.ibs);
        if cfg.skip > 0 { self.skip(buf)?; }
        if cfg.seek > 0 && unsafe { sys::lseek(1, cfg.seek as i64, 1) } < 0 {
            let e = sys::errno();
            say(&[&prefix(cfg.name(1)), b": cannot seek: ", &sys::strerr(e)]);
            return Err(());
        }
        if cfg.count == 0 && cfg.tail == 0 { return Ok(()); }
        let mut output = if cfg.single { vec![] } else { vec![0; cfg.obs + extra] };
        let mut cv = convert::Converter::new(cfg, if cfg.single { &mut [] } else { aligned(&mut output, cfg.obs) });
        let mut result = Ok(());
        let mut count = cfg.count;
        loop {
            self.stats.tick();
            let take = if count != 0 { cfg.ibs } else { cfg.tail };
            if take == 0 { break; }
            let n = match self.input(&mut buf[..take]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    if cfg.conv & NOERROR == 0 { cfg.report(0, b"error reading ", e); result = Err(()); break; }
                    if cfg.level != Level::None { cfg.report(0, b"error reading ", e); self.stats.report(); }
                    if unsafe { sys::lseek(0, take as i64, 1) } < 0 && sys::errno() != 29 { result = Err(()); break; }
                    if cfg.conv & PAD == 0 { continue; }
                    0
                }
            };
            self.stats.read[(n < cfg.ibs) as usize] += 1;
            self.bytes_in += n;
            if cfg.iflag & NOCACHE != 0 { release(0, self.bytes_in, n); }
            let size = if n < cfg.ibs && cfg.conv & PAD != 0 {
                buf[n..].fill(if cfg.conv & (BLOCK | UNBLOCK) != 0 { b' ' } else { 0 });
                cfg.ibs
            } else { n };
            if cfg.single { self.output(&buf[..size])?; }
            else { cv.feed(self, &mut buf[..size])?; }
            if count == 0 { break; }
            count -= 1;
        }
        if !cfg.single { cv.finish(self)?; }
        result
    }

    fn output(&mut self, b: &[u8]) -> Result<(), ()> {
        let cfg = self.cfg;
        self.hole = cfg.conv & SPARSE != 0 && zero(b) && unsafe { sys::lseek(1, b.len() as i64, 1) } >= 0;
        if !self.hole {
            if self.direct && b.len() < cfg.obs {
                let f = unsafe { sys::fcntl(1, 3, 0) };
                if f < 0 || unsafe { sys::fcntl(1, 4, f & !DIRECT) } < 0 {
                    let e = sys::errno();
                    say(&[b"failed to turn off O_DIRECT: ", &sys::strerr(e)]);
                }
                let _ = discard(1, 0, 0, 0);
                self.direct = false;
            }
            let mut done = 0;
            while done < b.len() {
                self.stats.check();
                let n = unsafe { sys::write(1, b.as_ptr().add(done), b.len() - done) };
                if n <= 0 {
                    let e = if n == 0 { 28 } else { sys::errno() };
                    if e == sys::EINTR { continue; }
                    if done != 0 { self.stats.written[1] += 1; self.stats.bytes += done; }
                    self.failed_block = !cfg.single && b.len() == cfg.obs;
                    cfg.report(1, if self.failed_block { b"writing to " } else { b"error writing " }, e);
                    return Err(());
                }
                done += n as usize;
            }
        }
        self.stats.bytes += b.len();
        if cfg.oflag & NOCACHE != 0 { release(1, self.stats.bytes, b.len()); }
        self.stats.written[(b.len() < cfg.obs) as usize] += 1;
        Ok(())
    }

    fn finish(&mut self) -> bool {
        let cfg = self.cfg;
        let mut ok = true;
        if self.hole {
            let end = unsafe { sys::lseek(1, 0, 1) };
            if sys::do_fstat(1).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFREG && s.size < end) {
                if let Err(e) = truncate(end as usize) { cfg.report(1, b"failed to truncate ", e); ok = false; }
            }
        }
        let partial = cfg.oflag & DIRECT != 0 && !self.direct;
        let mut sync = cfg.conv & SYNC != 0 || partial;
        if cfg.conv & DATA != 0 {
            if let Err(e) = flush_fd(1, FDATASYNC) {
                if e != 22 && e != 38 { cfg.report(1, b"fdatasync failed for ", e); ok = false; }
                sync = true;
            }
        }
        if sync {
            if let Err(e) = flush_fd(1, FSYNC) { cfg.report(1, b"fsync failed for ", e); ok = false; }
        }
        let discard_all = cfg.count == 0 && cfg.tail == 0;
        let eof = self.stats.read.iter().sum::<usize>() < cfg.count + usize::from(cfg.tail != 0);
        for (fd, flags, n) in [(0, cfg.iflag, self.bytes_in), (1, cfg.oflag, self.stats.bytes)] {
            let pending = n % CACHE_CHUNK;
            let all = eof || discard_all || fd == 1 && partial;
            if flags & NOCACHE != 0 && (pending > 0 || all) || fd == 1 && partial {
                if let Err(e) = discard(fd, n, pending, if all { 0 } else { pending }) {
                    if discard_all { cfg.report(fd, b"failed to discard cache for: ", e); ok = false; }
                }
            }
            if unsafe { sys::close(fd) } < 0 {
                cfg.report(fd, if fd == 0 { b"closing input file " } else { b"closing output file " }, sys::errno());
                cli::exit(1);
            }
        }
        ok
    }
}
