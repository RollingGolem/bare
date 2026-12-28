use super::*;
use lines::Lines;
use bare::proc;

const ROOM: usize = 128 << 10;

struct Output<'a> { fd: i32, name: &'a [u8], temp: bool, bytes: u64, buf: Vec<u8> }
impl<'a> Output<'a> {
    fn new(path: Option<&'a [u8]>) -> Self {
        let fd = if let Some(p) = path {
            let fd = unsafe { sys::open(sys::cstr(p).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_CLOEXEC, 0o666) };
            if fd < 0 { error(b"open failed", p, sys::errno()); }
            fd
        } else { 1 };
        Self { fd, name: path.unwrap_or(b"standard output"), temp: false, bytes: 0, buf: Vec::with_capacity(ROOM) }
    }
    // Validate -o early but retain its contents until every input alias has been consumed.
    fn truncate(&self, named: bool) {
        if named && sys::do_fstat(self.fd).is_some_and(|s| s.mode & sys::S_IFMT == sys::S_IFREG) {
            let r = unsafe { rt::call(77, self.fd as usize, 0, 0, 0, 0, 0) };
            if r < 0 { error(b"cannot truncate", self.name, -r as i32); }
        }
    }
    fn fail(&self, why: &[u8], e: i32) -> ! {
        if self.temp { error(if e == 32 { b"close failed" } else { why }, self.name, e); }
        say(&[why, b": ", &prefix(self.name), b": ", &sys::strerr(e)]);
        cli::write_error(if e == 9 { e } else { 0 })
    }
    fn flush(&mut self) {
        if self.buf.is_empty() { return; }
        if let Err(e) = sys::write_all(self.fd, &self.buf) { self.fail(if self.buf.len() < 4096 { b"fflush failed" } else { b"write failed" }, e); }
        self.bytes += self.buf.len() as u64;
        self.buf.clear();
    }
    fn put(&mut self, s: &[u8], debug: bool, o: &Sort) {
        if debug && !self.temp { o.annotate(s, &mut self.buf); }
        else if s.len() >= ROOM {
            self.flush();
            if let Err(e) = sys::write_all(self.fd, s) { self.fail(b"write failed", e); }
            self.bytes += s.len() as u64;
        } else { self.buf.extend_from_slice(s); }
        if self.buf.len() >= ROOM { self.flush(); }
    }
    fn finish(mut self) {
        self.flush();
        if unsafe { sys::close(self.fd) } < 0 { self.fail(b"close failed", sys::errno()); }
    }
}

/// A child reads our pipe for compression or writes to it for decompression.
fn filter(program: Arg, fd: i32, decompress: bool) -> Result<(i32, i32), i32> {
    let mut pipe = [-1; 2];
    if unsafe { sys::pipe2(pipe.as_mut_ptr(), sys::O_CLOEXEC) } < 0 { return Err(sys::errno()); }
    let cmd = sys::cstr(program);
    let argv = [cmd.as_ptr(), if decompress { b"-d\0".as_ptr() } else { core::ptr::null() }, core::ptr::null()];
    let io = if decompress { [fd, pipe[1]] } else { [pipe[0], fd] };
    let pid = proc::start(&argv, unsafe { rt::ENVP }, -1, io);
    close(pipe[decompress as usize]);
    let ours = pipe[!decompress as usize];
    if pid.is_err() { close(ours); }
    pid.map(|pid| (pid, ours))
}
fn wait(program: Arg, pid: i32) {
    if proc::wait(pid).1 != 0 { die(2, &[&named(program), b" [-d] terminated abnormally"]); }
}

/// Plain runs in a pass share one anonymous file per directory. pread gives each run its own cursor.
enum Input<'a> { File(&'a [u8]), Run(i32, u64, u64), Compressed(i32, Arg) }
impl Drop for Input<'_> { fn drop(&mut self) { if let Self::Compressed(fd, _) = self { close(*fd); } } }
struct Temps<'a> { dirs: &'a [Arg], files: Vec<(i32, u64)>, next: usize, compress: Option<Arg> }
impl<'a> Temps<'a> {
    fn new(o: &'a Sort, compress: Option<Arg>) -> Self { Self { dirs: &o.dirs, files: vec![], next: 0, compress } }
    fn file(dir: &[u8]) -> i32 {
        let path = if dir.is_empty() { &b"/"[..] } else { dir };
        let flags = sys::O_RDWR | sys::O_CLOEXEC;
        let mut fd = unsafe { sys::open(sys::cstr(path).as_ptr(), flags | (1 << 22) | (1 << 16), 0o600) }; // O_TMPFILE
        if fd < 0 && matches!(sys::errno(), 22 | 95 | 21) {
            for _ in 0..32 {
                let mut id = 0u64;
                if unsafe { sys::getrandom(&mut id as *mut u64 as *mut u8, 8, 0) } != 8 { break; }
                let tmp = [path, format!("/sort{:016x}\0", id).as_bytes()].concat();
                fd = unsafe { sys::open(tmp.as_ptr(), flags | sys::O_CREAT | sys::O_EXCL, 0o600) };
                if fd >= 0 {
                    let r = unsafe { rt::call(87, tmp.as_ptr() as usize, 0, 0, 0, 0, 0) };
                    if r < 0 { error(b"cannot remove", &tmp[..tmp.len() - 1], -r as i32); }
                    break;
                }
                if sys::errno() != 17 { break; }
            }
        }
        if fd < 0 { die(2, &[b"cannot create temporary file in ", &named(dir), b": ", &sys::strerr(sys::errno())]); }
        fd
    }
    fn run(&mut self, write: impl FnOnce(&mut Output)) -> Input<'static> {
        let i = self.next;
        self.next = (i + 1) % self.dirs.len();
        if let Some(program) = self.compress {
            let fd = Self::file(self.dirs[i]);
            match filter(program, fd, false) {
                Ok((pid, to)) => {
                    let signal = sys::get_signal(sys::SIGPIPE);
                    sys::set_signal(sys::SIGPIPE, 1);
                    let mut out = Output { fd: to, name: self.dirs[i], temp: true, bytes: 0, buf: vec![] };
                    write(&mut out);
                    out.finish();
                    sys::set_signal(sys::SIGPIPE, signal);
                    wait(program, pid);
                    if unsafe { sys::lseek(fd, 0, 0) } < 0 { error(b"seek failed", self.dirs[i], sys::errno()); }
                    return Input::Compressed(fd, program);
                }
                Err(e) => {
                    close(fd);
                    say(&[b"could not run compress program ", &named(program), b": ", &sys::strerr(if program.is_empty() { 13 } else { e })]);
                    self.compress = None;
                    self.next = 0;
                    return self.run(write);
                }
            }
        }
        if i == self.files.len() { self.files.push((Self::file(self.dirs[i]), 0)); }
        let (fd, start) = self.files[i];
        let mut out = Output { fd, name: self.dirs[i], temp: true, bytes: start, buf: vec![] };
        write(&mut out);
        out.flush();
        self.files[i].1 = out.bytes;
        Input::Run(fd, start, out.bytes)
    }
}
impl Drop for Temps<'_> { fn drop(&mut self) { for &(fd, _) in &self.files { close(fd); } } }

#[derive(Clone, Copy)]
struct Row { tag: u64, start: u32, len: u32 }
impl Row {
    fn line<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        let i = self.start as usize;
        if self.len == 0 { &data[i..] } else { &data[i..i + self.len as usize] }
    }
}
fn body(line: &[u8]) -> &[u8] { &line[..line.len() - 1] }

// A common raw prefix can fill the entire cached key without distinguishing any records.
fn shared(rows: &[Row], data: &[u8], flags: u16) -> usize {
    let mut prefix = body(rows[0].line(data));
    for row in &rows[1..] {
        if prefix.len() < 4 { return 0; }
        let line = body(row.line(data));
        if !line.starts_with(prefix) {
            let n = prefix.iter().zip(line).take_while(|(x, y)| x == y).count();
            prefix = &prefix[..n];
        }
    }
    // Keep a separator before the first difference so neither a number nor a removable suffix is split.
    if flags & VERSION != 0 {
        return prefix.iter().rposition(|c| !(c.is_ascii_alphanumeric() || matches!(c, b'.' | b'~' | 0))).unwrap_or(0);
    }
    prefix.len()
}

fn partition<'a>(v: &'a mut [Row], n: usize, cmp: &impl Fn(&Row, &Row) -> Ordering, jobs: &mut Vec<&'a mut [Row]>) {
    if n == 1 { jobs.push(v); return; }
    let left = n / 2;
    let at = v.len() * left / n;
    v.select_nth_unstable_by(at, cmp);
    let (a, b) = v.split_at_mut(at);
    partition(a, left, cmp, jobs);
    partition(b, n - left, cmp, jobs);
}

// GNU compares the right half first. That order matters for a malformed month or a backwards UTF-8 key.
fn mergesort(v: &mut [Row], tmp: &mut [Row], cmp: &impl Fn(&Row, &Row) -> Ordering, mut emit: Option<&mut dyn FnMut(Row)>) {
    if v.len() <= 1 { return; }
    let mid = v.len() / 2;
    let (a, b) = v.split_at_mut(mid);
    mergesort(b, tmp, cmp, None);
    mergesort(a, tmp, cmp, None);
    tmp[..mid].copy_from_slice(a);
    let (mut i, mut j) = (0, mid);
    for k in 0..v.len() {
        let row = if i < mid && (j == v.len() || !cmp(&tmp[i], &v[j]).is_gt()) { i += 1; tmp[i - 1] }
            else { j += 1; v[j - 1] };
        if let Some(write) = &mut emit { write(row); } else { v[k] = row; }
    }
}

impl Sort {
    pub(super) fn check(&self, file: &[u8], diagnose: bool) -> i32 {
        let fd = open(file).unwrap_or_else(|e| error(b"open failed", file, e));
        let mut lines = Lines::new(fd, 64 << 10);
        let mut i = 0u64;
        let cache = self.cache_stream();
        let mut buf = vec![];
        let mut last = 0u64;
        while lines.next(self.eol, false).unwrap_or_else(|e| error(b"read failed", file, e)) {
            i += 1;
            let line = body(lines.current());
            let tag = if cache { self.tag(line, false, &mut buf) } else { 0 };
            if i > 1 {
                let c = last.cmp(&tag).then_with(|| self.compare(body(lines.previous()), line, cache.then_some(tag)));
                if c.is_gt() || self.unique && c.is_eq() {
                    if diagnose {
                        let _ = sys::write_all(2, &[cli::base(cli::name()), b": ", file, b":", i.to_string().as_bytes(), b": disorder: "].concat());
                        let _ = sys::write_all(2, lines.current());
                    }
                    return 1;
                }
            }
            last = tag;
        }
        close(fd);
        0
    }
    fn sort(&self, data: &[u8], rows: &mut [Row], out: &mut Output) {
        if rows.len() < 2 {
            if let Some(r) = rows.first() { out.put(r.line(data), self.debug, self); }
            return;
        }
        let k = &self.keys[0];
        let ascii = data.is_ascii();
        let malformed = self.utf8 && self.keys.iter().any(|k| k.flags & MONTH != 0) && core::str::from_utf8(data).is_err();
        let ordered = malformed || self.may_go_backwards() && rows.iter().any(|r| {
            let pos = k.range(body(r.line(data)), self);
            pos.start > pos.end
        });
        if !ordered {
            let mut buf = vec![];
            let f = k.flags;
            let skip = if !self.explicit && rows.len() > 64 && ascii && f & (BLANK | NUMBERS | MONTH | RANDOM) == 0
                && (f & VERSION == 0 || f & (DICT | IGNORE) == 0 && !data.contains(&0)) {
                shared(rows, data, f)
            } else { 0 };
            for row in rows.iter_mut() { row.tag = self.tag(&body(row.line(data))[skip..], ascii, &mut buf); }
        }
        let tie = |a: &Row, b: &Row| self.compare(body(a.line(data)), body(b.line(data)), (!ordered).then_some(a.tag));
        let cmp = |a: &Row, b: &Row| a.tag.cmp(&b.tag).then_with(|| tie(a, b)).then_with(|| a.start.cmp(&b.start));
        let n = if out.temp { 1 } else { self.threads.min(rows.len() / 48000) };
        let mut last: Option<Row> = None;
        let mut emit = |r: Row| {
            if self.unique {
                if last.is_some_and(|p| p.tag == r.tag && tie(&r, &p).is_eq()) { return; }
                last = Some(r);
            }
            out.put(r.line(data), self.debug, self);
            if malformed { out.flush(); }
        };
        if ordered {
            mergesort(rows, &mut rows[..rows.len() / 2].to_vec(), &cmp, Some(&mut emit));
            return;
        }
        // Contiguous partitions can be sorted independently. Offset breaks ties in input order.
        if n > 1 {
            let direction = cmp(&rows[0], &rows[1]);
            if rows.windows(2).all(|pair| cmp(&pair[0], &pair[1]) == direction) {
                if direction.is_gt() { rows.reverse(); }
            } else {
                let n = n.min(thread::cpus());
                let mut jobs = Vec::with_capacity(n);
                partition(rows, n, &cmp, &mut jobs);
                thread::each(&mut jobs, 1, &|part| part.sort_unstable_by(cmp));
            }
        } else { rows.sort_unstable_by(cmp); }
        for &r in rows.iter() { emit(r); }
    }
    /// Read directly into a contiguous byte arena. A very long record can exceed the requested buffer size.
    fn collect(&self, files: &[&[u8]], temps: &mut Temps, runs: &mut Vec<Input>, out: &mut Output) {
        let chunk = self.size.min(ROOM);
        let (mut data, mut rows) = (Vec::<u8>::with_capacity(chunk), vec![]);
        let spill = |part: &[u8], rows: &mut Vec<Row>, temps: &mut Temps, runs: &mut Vec<Input>| {
            runs.push(temps.run(|out| self.sort(part, rows, out)));
            self.compact(temps, runs);
            rows.clear();
        };
        let mut start = 0;
        for &file in files {
            let fd = open(file).unwrap_or_else(|e| error(b"cannot read", file, e));
            loop {
                let mut i = data.len();
                let room = chunk.max((i - start).min(ROOM));
                data.reserve(room);
                let n = read(fd, unsafe { data.as_mut_ptr().add(i) }, room);
                if n < 0 { error(b"read failed", file, -n as i32); }
                unsafe { data.set_len(i + n as usize) };
                if n == 0 && start < i { data.push(self.eol); }
                let mut base = 0;
                while let Some(k) = rt::memchr(&data[i..], self.eol) {
                    i += k + 1;
                    if start > base && i - base + (rows.len() + 1) * size_of::<Row>() > self.size {
                        spill(&data[base..start], &mut rows, temps, runs);
                        base = start;
                    }
                    rows.push(Row { tag: 0, start: (start - base) as u32, len: u32::try_from(i - start).unwrap_or(0) });
                    start = i;
                }
                if start > base && start < data.len() && data.len() - base + (rows.len() + 1) * size_of::<Row>() > self.size {
                    spill(&data[base..start], &mut rows, temps, runs);
                    base = start;
                }
                if base > 0 { data.drain(..base); start -= base; }
                if n == 0 { break; }
            }
            close(fd);
        }
        if runs.is_empty() {
            out.truncate(self.out.is_some());
            self.sort(&data, &mut rows, out);
        } else if !rows.is_empty() { spill(&data, &mut rows, temps, runs); }
    }

    fn merge(&self, inputs: &[Input], out: &mut Output) {
        let room = (self.size / inputs.len()).clamp(4096, 64 << 10);
        let mut heads = Vec::with_capacity(inputs.len());
        let mut heap = Vec::with_capacity(inputs.len());
        struct Head { lines: Lines, tag: u64 }
        let cache = self.cache_stream() && (inputs.len() > 1 || self.unique);
        let mut buf = vec![];
        let mut next = |i: usize, head: &mut Head, keep: Option<bool>| {
            let read = match keep {
                Some(previous) => head.lines.next(self.eol, previous),
                None => head.lines.advance(self.eol),
            };
            let more = read.unwrap_or_else(|e| {
                error(b"read failed", match inputs[i] { Input::File(p) => p, _ => b"temporary file" }, e)
            });
            if more && cache { head.tag = self.tag(body(head.lines.current()), false, &mut buf); }
            more
        };
        let mut decoders = vec![];
        for (i, src) in inputs.iter().enumerate() {
            let lines = match *src {
                Input::File(path) => Lines::new(open(path).unwrap_or_else(|e| error(b"cannot read", path, e)), room),
                Input::Compressed(fd, program) => {
                    let (pid, from) = filter(program, fd, true).unwrap_or_else(|e| error(b"cannot run", program, e));
                    decoders.push((program, pid));
                    Lines::new(from, room)
                }
                Input::Run(fd, start, end) => { let mut l = Lines::new(fd, room); l.range = Some(start..end); l }
            };
            let mut head = Head { lines, tag: 0 };
            if next(i, &mut head, None) { heap.push(i); }
            heads.push(head);
        }
        // The older run wins a tie, including after multiple merge passes.
        let sift = |heap: &mut [usize], heads: &[Head], mut i: usize| {
            let less = |a: usize, b: usize| {
                let (x, y) = (&heads[a], &heads[b]);
                x.tag.cmp(&y.tag).then_with(|| self.compare(body(x.lines.current()), body(y.lines.current()), cache.then_some(x.tag)))
                    .then(a.cmp(&b)).is_lt()
            };
            let top = heap[i];
            while 2 * i + 1 < heap.len() {
                let mut j = 2 * i + 1;
                if j + 1 < heap.len() && less(heap[j + 1], heap[j]) { j += 1; }
                if !less(heap[j], top) { break; }
                heap[i] = heap[j];
                i = j;
            }
            heap[i] = top;
        };
        for i in (0..heap.len() / 2).rev() { sift(&mut heap, &heads, i); }
        // The last emitted record can stay in its reader until a different one is written.
        let mut last = None;
        let mut last_tag = 0;
        while let Some(&i) = heap.first() {
            let s = heads[i].lines.current();
            let tag = heads[i].tag;
            let duplicate = self.unique && tag == last_tag && last.is_some_and(|j: usize| {
                self.compare(body(heads[j].lines.previous()), body(s), cache.then_some(tag)).is_eq()
            });
            if !duplicate {
                out.put(s, self.debug, self);
                if self.unique { last = Some(i); last_tag = tag; }
            }
            let keep = (last == Some(i)).then_some(duplicate);
            if !next(i, &mut heads[i], keep) { heap.swap_remove(0); }
            if heap.len() > 1 { sift(&mut heap, &heads, 0); }
        }
        for h in heads { if h.lines.range.is_none() { close(h.lines.fd); } }
        for (program, pid) in decoders { wait(program, pid); }
    }
    fn compact(&self, temps: &mut Temps, runs: &mut Vec<Input>) {
        if temps.compress.is_some() && runs.len() >= self.spools {
            *runs = runs.chunks(self.batch).map(|group| temps.run(|out| self.merge(group, out))).collect();
        }
    }
    pub(super) fn run<'a>(&self, files: &[&'a [u8]], merge: bool) {
        let mut temps = Temps::new(self, self.compress);
        let mut inputs = vec![];
        for &f in files {
            if f != b"-" && unsafe { sys::access(sys::cstr(f).as_ptr(), 4) } < 0 { error(b"cannot read", f, sys::errno()); }
            if merge { inputs.push(Input::File(f)); }
        }
        let mut out = Output::new(self.out);
        if !merge {
            self.collect(files, &mut temps, &mut inputs, &mut out);
            if inputs.is_empty() { out.finish(); return; }
        }
        while inputs.len() > self.batch {
            let mut pass = Temps::new(self, temps.compress);
            let mut runs = vec![];
            for group in inputs.chunks(self.batch) {
                runs.push(pass.run(|out| self.merge(group, out)));
                self.compact(&mut pass, &mut runs);
            }
            inputs = runs;
            temps = pass;
        }
        if merge && files.len() <= self.batch {
            if let Some(o) = self.out.and_then(|_| sys::do_fstat(out.fd)) {
                if o.mode & sys::S_IFMT == sys::S_IFREG && files.iter().any(|p| {
                    let info = if *p == b"-" { sys::do_fstat(0) } else { sys::do_stat(p, true) };
                    info.is_some_and(|f| (f.dev, f.ino) == (o.dev, o.ino))
                }) {
                    inputs = vec![temps.run(|out| self.merge(&inputs, out))];
                }
            }
        }
        out.truncate(self.out.is_some());
        self.merge(&inputs, &mut out);
        out.finish();
    }
}
