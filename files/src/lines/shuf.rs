use super::*;
use alloc::collections::BTreeMap;

const BLOCK: usize = 1024;
const LONG: &[Long] = &[
    Long("echo", l(b'e'), 0), Long("input-range", l(b'i'), 1), Long("head-count", l(b'n'), 1),
    Long("output", l(b'o'), 1), Long("random-source", l(0), 1), Long("repeat", l(b'r'), 0),
    Long("zero-terminated", l(b'z'), 0), HELP, VERSION,
];

fn integer(s: &[u8], full: Option<&[u8]>) -> usize {
    let fail = |why: &[u8]| -> ! { if let Some(v) = full { invalid(b"input range", v, why) } else { invalid(b"line count", s, why) } };
    let n = core::str::from_utf8(s.trim_ascii_start()).unwrap_or_else(|_| fail(b""));
    n.parse().unwrap_or_else(|e: core::num::ParseIntError| {
        if *e.kind() == core::num::IntErrorKind::PosOverflow && integer_syntax(s, false) {
            if full.is_none() { return usize::MAX; }
            fail(LARGE);
        }
        fail(b"")
    })
}

pub(super) fn run(args: Args) -> i32 {
    let (mut echo, mut repeat, mut sep, mut count) = (false, false, b'\n', usize::MAX);
    let (mut output, mut source, mut range) = (None, None, None);
    let mut o = Options::new(args, b"ino", b"", LONG, usage1);
    while let Some((c, v)) = option(&mut o, args) {
        match c {
            b'e' => echo = true, b'r' => repeat = true, b'z' => sep = 0,
            b'i' => {
                if range.is_some() { die(1, &[b"multiple -i options specified"]); }
                let Some(k) = rt::memchr(v, b'-') else { invalid(b"input range", v, b""); };
                let (lo, hi) = (integer(&v[..k], Some(v)), integer(&v[k+1..], Some(v)));
                if lo > hi.saturating_add(1) || lo == 0 && hi == usize::MAX { invalid(b"input range", v, b""); }
                range = Some((lo, hi.wrapping_add(1).wrapping_sub(lo)));
            }
            b'n' => count = count.min(integer(v, None)),
            b'o' => if output.replace(v).is_some_and(|old| old != v) { die(1, &[b"multiple output files specified"]); },
            0 => if source.replace(v).is_some_and(|old| old != v) { die(1, &[b"multiple random sources specified"]); },
            _ => o.invalid(c as u32),
        }
    }
    if range.is_some() && echo { bad(&[b"cannot combine -e and -i options"]); }
    if !echo {
        if let Some(&arg) = o.free.get(range.is_none() as usize) { extra(arg); }
    }
    if !repeat && range.is_some_and(|(_, n)| count.min(n) > isize::MAX as usize / 8) { cli::original(args); }
    let mut data = vec![];
    let mut lines: Vec<&[u8]> = vec![];
    let mut spans = vec![];
    let mut blocks = vec![];
    let mut sample = vec![];
    let mut stream = None;
    if count == 0 {
        range = Some((0, 0));
    } else if echo {
        lines = o.free;
    } else if range.is_none() {
        let f = o.free.first().copied().unwrap_or(b"-");
        let fd = open(f).unwrap_or_else(|e| die(1, &[&prefix(f), b": ", &sys::strerr(e)]));
        let size = sys::do_fstat(fd).filter(|s| s.mode & sys::S_IFMT == sys::S_IFREG).map(|s| {
            s.size.saturating_sub(unsafe { sys::lseek(fd, 0, 1) }).max(0) as usize
        });
        if !repeat && count < usize::MAX && size.is_none_or(|n| n > 8 << 20) { stream = Some(fd); }
        else {
            if let Some(n) = size { data.reserve(n.min(8 << 20)); }
            sys::read_all(fd, &mut data).unwrap_or_else(|e| read_error(e));
            close(fd);
            if !data.is_empty() && data.last() != Some(&sep) { data.push(sep); }
            if count <= data.len() / (4*BLOCK) {
                // A small sample only needs record counts per block. Locate each drawn record on demand.
                let mut n = 0;
                for t in data.chunks(BLOCK) { blocks.push(n); n += rt::count(t, sep); }
                range = Some((0, n));
            } else {
                // For ordinary files, swap two 32-bit offsets instead of full slice pointers.
                let compact = data.len() <= u32::MAX as usize;
                let n = rt::count(&data, sep);
                if compact { spans.reserve(n); } else { lines.reserve(n); }
                let mut at = 0;
                while let Some(k) = rt::memchr(&data[at..], sep) {
                    let end = at+k+1;
                    if compact { spans.push((at as u32, end as u32)); }
                    else { lines.push(&data[at..end]); }
                    at = end;
                }
            }
        }
    }
    let needed = stream.is_some() || repeat || range.map_or(!lines.is_empty() || !spans.is_empty(), |(_, n)| n != 0);
    let source = source.filter(|_| needed);
    let mut rng = Shuffle {
        fd: source.map_or(-1, |s| file(s, sys::O_RDONLY)), name: source.unwrap_or_default(),
        bytes: Buf::new(8192), at: 0, value: 0, max: 0, out: Out::new(),
    };
    if let Some(fd) = stream {
        // Reservoir sampling. The final draw precedes the read that discovers EOF.
        let mut records = Records::new();
        for i in 0.. {
            let j = if i < count { i } else { rng.pick(i+1) };
            let Some(t) = records.next(fd, sep).unwrap_or_else(|e| read_error(e)) else { break; };
            if j < count {
                if i < count { sample.push(Vec::new()); }
                sample[j].clear();
                sample[j].extend_from_slice(t);
                if t.last() != Some(&sep) { sample[j].push(sep); }
            }
        }
        close(fd);
        lines.extend(sample.iter().map(Vec::as_slice));
    }
    let (lo, n) = range.unwrap_or((0, lines.len() + spans.len()));
    let (mut index, mut small) = (vec![], vec![]);
    if !repeat {
        count = count.min(n);
        if range.is_some() {
            if count < n / 16 {
                // A handful of draws from a billion numbers need only the positions actually exchanged.
                let mut swaps = BTreeMap::new();
                for i in 0..count {
                    let j = i + rng.pick(n-i);
                    let v = swaps.remove(&i).unwrap_or(i);
                    index.push(if i == j { v } else { swaps.insert(j, v).unwrap_or(j) });
                }
            } else if n <= u32::MAX as usize {
                small.extend(0..n as u32);
                rng.shuffle(&mut small, count);
            } else {
                index.extend(0..n);
                rng.shuffle(&mut index, count);
            }
        } else if spans.is_empty() { rng.shuffle(&mut lines, count); }
        else { rng.shuffle(&mut spans, count); }
    }
    if let Some(path) = output { redirect(path); }
    if n == 0 && count != 0 { die(1, &[b"no lines to repeat"]); }
    for i in 0..count {
        let j = if repeat { rng.pick(n) } else if range.is_none() { i } else if small.is_empty() { index[i] } else { small[i] as usize };
        if !blocks.is_empty() {
            let k = blocks.partition_point(|&n| n <= j)-1;
            let at = k*BLOCK;
            let mut skip = j-blocks[k]+1;
            let end = at + through(&data[at..(at+BLOCK).min(data.len())], sep, &mut skip);
            let start = rt::memrchr(&data[..end-1], sep).map_or(0, |k| k+1);
            emit(&mut rng.out, &data[start..end]);
        } else if range.is_some() {
            let mut d = [0;21];
            d[20] = sep;
            let len = digits((lo+j) as u64, (&mut d[..20]).try_into().unwrap()).len();
            rng.out.put(&d[20-len..]);
        } else if !spans.is_empty() {
            let (start, end) = spans[j];
            emit(&mut rng.out, &data[start as usize..end as usize]);
        } else {
            emit(&mut rng.out, lines[j]);
            if echo { rng.out.put(&[sep]); }
        }
    }
    rng.out.flush();
    close(rng.fd);
    0
}

fn read_error(e: i32) -> ! { die(1, &[b"read error: ", &sys::strerr(e)]) }
struct Shuffle { fd: i32, name: Arg, bytes: Buf, at: usize, value: u64, max: u64, out: Out }
impl Shuffle {
    fn shuffle<T>(&mut self, v: &mut [T], count: usize) {
        for i in 0..count { let j = i + self.pick(v.len()-i); v.swap(i, j); }
    }
    fn pick(&mut self, n: usize) -> usize {
        if n <= 1 { return 0; }
        if self.fd < 0 {
            loop {
                if n <= u32::MAX as usize {
                    while self.at + 4 > self.bytes.0.len() { self.refill(); }
                    let x = u32::from_ne_bytes(self.bytes.0[self.at..self.at+4].try_into().unwrap());
                    self.at += 4;
                    let m = x as u64 * n as u64;
                    if m as u32 >= n as u32 || m as u32 >= (n as u32).wrapping_neg() % n as u32 { return (m >> 32) as usize; }
                } else {
                    while self.at + 8 > self.bytes.0.len() { self.refill(); }
                    let x = u64::from_ne_bytes(self.bytes.0[self.at..self.at+8].try_into().unwrap());
                    self.at += 8;
                    let m = x as u128 * n as u128;
                    if m as usize >= n || m as usize >= n.wrapping_neg() % n { return (m >> 64) as usize; }
                }
            }
        }
        // With a named source, reproduce GNU's byte consumption and 64-bit wrap.
        // An inclusive bound also represents the full range of a machine word.
        let (mut v, mut max) = (self.value, self.max);
        let n = n as u64;
        loop {
            while max < n-1 {
                if self.at == self.bytes.0.len() { self.refill(); }
                v = (v << 8) | self.bytes.0[self.at] as u64;
                max = (max << 8) | 255;
                self.at += 1;
            }
            let extra = max - (n-1);
            let tail = extra % n;
            if v <= max - tail {
                self.max = extra / n;
                self.value = v / n;
                return (v % n) as usize;
            }
            max = tail.wrapping_sub(1);
            v %= n;
        }
    }
    #[cold]
    fn refill(&mut self) {
        if self.fd < 0 {
            let size = if self.bytes.0.is_empty() { 256 } else { 8192 };
            loop {
                let n = unsafe { sys::getrandom(self.bytes.0.as_mut_ptr(), size, 0) };
                if n > 0 { unsafe { self.bytes.0.set_len(n as usize) }; break; }
                if sys::errno() != sys::EINTR { die(1, &[b"getrandom: ", &sys::strerr(sys::errno())]); }
            }
        } else {
            let r = self.bytes.fill(self.fd, 8192);
            if !matches!(r, Ok(t) if !t.is_empty()) {
                self.out.flush();
                let name = quoted(self.name);
                if let Err(e) = r { die(1, &[&name, b": read error: ", &sys::strerr(e)]); }
                die(1, &[&name, b": end of file"]);
            }
        }
        self.at = 0;
    }
}
