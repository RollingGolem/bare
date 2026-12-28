use super::*;
use sys::{Stat, S_IFMT, S_IFREG};
use Layout::*;

pub type Stats = [Option<Stat>; 2];

pub fn same(stats: &Stats) -> bool {
    matches!(stats, [Some(a), Some(b)] if (a.dev, a.ino) == (b.dev, b.ino))
}

pub fn strip(v: &mut Bytes) {
    let Some(start) = rt::memchr(v, b'\r') else { return; };
    let mut j = start;
    for i in start..v.len() {
        if v[i] != b'\r' || v.get(i + 1) != Some(&b'\n') { v[j] = v[i]; j += 1; }
    }
    v.truncate(j);
}

// A hunk header uses C escapes for a name with whitespace or quotes.
pub fn header(name: &[u8]) -> Bytes {
    let mut i = 0;
    while i < name.len() {
        let (c, n) = locale::decode(name, i, locale::cur(0).utf8);
        if c == 32 || c == 34 || !bare::quote::printable(c) { return quoted(name, Style::C); }
        i += n;
    }
    name.to_vec()
}

pub fn rest(fd: &Input, v: &mut Bytes, size: usize) -> Result<(), i32> {
    if fd.0 < 0 { return Ok(()); }
    loop {
        let n = size.saturating_sub(v.len()).saturating_add(1).clamp(8192, 256 << 20);
        let old = v.len();
        fd.read(v, n)?;
        if v.len() < old + n { return Ok(()); }
    }
}

pub fn rewind(s: &[u8], n: usize) -> usize {
    let mut i = s.len();
    for _ in 0..=n {
        let Some(k) = rt::memrchr(&s[..i], b'\n') else { return 0 };
        i = k;
    }
    i + 1
}

// Brief comparisons can stop at the first pair of unequal normalized lines.
struct Reader<'a> { file: &'a Input, data: Bytes, at: usize, eof: bool }
impl Reader<'_> {
    fn line(&mut self, strip: bool) -> Result<&[u8], i32> {
        let mut check = self.at;
        loop {
            if let Some(n) = rt::memchr(&self.data[check..], b'\n') {
                let lo = self.at;
                self.at = check + n + 1;
                let s = &mut self.data[lo..self.at];
                if strip && s.ends_with(b"\r\n") {
                    s[s.len() - 2] = b'\n';
                    return Ok(&s[..s.len() - 1]);
                }
                return Ok(s);
            }
            if self.eof {
                let lo = self.at;
                self.at = self.data.len();
                return Ok(&self.data[lo..]);
            }
            self.data.drain(..self.at);
            self.at = 0;
            check = self.data.len();
            self.file.read(&mut self.data, BLOCK)?;
            self.eof = self.data.len() < check + BLOCK;
        }
    }
}

// Read regular files backwards without disturbing their offsets. Keep the
// first shared block containing enough whole lines for the last hunk.
fn common_tail(files: &[Input; 2], sizes: [usize; 2], read: usize, keep: usize) -> usize {
    let left = sizes[0].min(sizes[1]).saturating_sub(read);
    if left < BLOCK * 2 || keep >= BLOCK { return 0; }
    let mut buf = [0, 1].map(|_| vec![0u8; BLOCK + 1]);
    let mut cut = 0;
    for end in (BLOCK..=left).step_by(BLOCK) {
        for k in 0..2 {
            let n = BLOCK + usize::from(end == BLOCK);
            let got = unsafe { rt::call(17, files[k].0 as usize, buf[k].as_mut_ptr() as usize, n, sizes[k] - end, 0, 0) };
            if got != BLOCK as isize { return 0; }
        }
        if buf[0] != buf[1] { break; }
        if rt::count(&buf[0], b'\n') > keep {
            cut = end - rt::memrchr(&buf[0], b'\n').unwrap() - 1;
        }
    }
    cut
}

impl Diff {
    pub fn report(&self, out: &mut Out, names: [&[u8]; 2], different: bool, binary: bool) -> i32 {
        if different || self.report {
            if self.assist { out.put(b" "); }
            out.put(if different && binary && !self.brief { b"Binary files " } else { b"Files " });
            for (i, name) in names.iter().enumerate() {
                if i == 1 { out.put(b" and "); }
                if let Some(label) = self.labels.get(i) { out.put(label); } else { out.put(&shell(name)); }
            }
            out.put(if different { b" differ\n" } else { b" are identical\n" });
        }
        different as i32
    }

    pub fn regular(&mut self, names: [&[u8]; 2], st: Stats, depth: usize, out: &mut Out) -> i32 {
        let start = names.map(|name| if name == b"-" { unsafe { sys::lseek(0, 0, 1) }.max(0) as usize } else { 0 });
        let identical = same(&st) && start[0] == start[1];
        if identical && !self.full() { return self.report(out, names, false, false); }
        let mut files = [Input(-1), Input(-1)];
        let mut sizes = [0; 2];
        for k in 0..2 {
            if let Some(info) = st[k] {
                if info.mode & S_IFMT == S_IFREG { sizes[k] = (info.size.max(0) as usize).saturating_sub(start[k]); }
                if k == 1 && identical {
                    if names[k] == b"-" { files[0] = Input(0); }
                    continue;
                }
                files[k] = match Input::open(&self.path(k, names[k], depth)) { Ok(f) => f, Err(e) => return error(names[k], e) };
            }
        }
        let exact = self.brief && self.exact();
        if exact && sizes[0] != sizes[1] && st.iter().all(|s| s.is_none_or(|s| s.mode & S_IFMT == S_IFREG)) {
            return self.report(out, names, true, false);
        }
        let ed = matches!(self.style, Ed | Forward);
        let all = self.full() || self.heading.is_some();
        let mut data = [vec![], vec![]];
        let (mut base, mut lines) = (0, 0);
        let keep = self.context + self.rules.horizon;
        let mut binary = false;
        let mut dropped = 0;
        let mut eof = [false; 2];
        // Equal blocks are final except for the unfinished line and its context.
        let stream = names.contains(&&b"-"[..]) || st.iter().flatten().any(|s| s.mode & S_IFMT != S_IFREG);
        let mut block = if stream || exact { 4096 } else { (sizes[0].max(sizes[1]) + 1).clamp(4096, BLOCK) };
        loop {
            let prev = data[0].len();
            for k in 0..2 {
                if let Err(e) = files[k].read(&mut data[k], block) { return error(names[k], e); }
                eof[k] = data[k].len() < prev + block;
            }
            if dropped == 0 && prev == 0 && !self.text {
                binary = data.iter().any(|v| rt::memchr(&v[..v.len().min(4096)], 0).is_some());
            }
            if identical {
                if binary { return self.report(out, names, false, true); }
                break;
            }
            let done = eof[0] || eof[1];
            if !stream { block = BLOCK; }
            let equal = data[0].len() == data[1].len() && prefix(&data[0][prev..], &data[1][prev..]) == data[0].len() - prev;
            if binary || exact {
                if !equal || done { return self.report(out, names, !equal, binary); }
                dropped += data[0].len();
                for v in &mut data { v.clear(); }
                continue;
            }
            if !equal || all || done {
                if equal && done && !all && !ed { return self.report(out, names, false, false); }
                break;
            }
            lines += rt::count(&data[0][prev..], b'\n');
            if lines > keep * 2 {
                let cut = rewind(&data[0], keep);
                base += lines - keep;
                lines = keep;
                dropped += cut;
                for v in &mut data { v.drain(..cut); }
            }
        }
        if self.brief && !stream && !ed && !self.blank && self.ignore.is_none() && !self.rules.check_tail() {
            let [mut a, mut b] = [0, 1].map(|k| Reader { file: &files[k], data: core::mem::take(&mut data[k]), at: 0, eof: eof[k] });
            loop {
                let a = match a.line(self.strip) { Ok(s) => s, Err(e) => return error(names[0], e) };
                let b = match b.line(self.strip) { Ok(s) => s, Err(e) => return error(names[1], e) };
                let diff = a.is_empty() != b.is_empty() || !self.rules.equal(a, b);
                if diff || a.is_empty() { return self.report(out, names, diff, false); }
            }
        }
        let tail = if stream || ed || all || self.strip || eof[0] || eof[1] { 0 }
            else { common_tail(&files, sizes, dropped + data[0].len(), keep) };
        let mut trouble = false;
        for k in 0..2 {
            if identical && k == 1 { break; }
            let v = &mut data[k];
            if !eof[k] {
                let size = sizes[k].saturating_sub(dropped);
                let result = if tail == 0 { rest(&files[k], v, size) } else { files[k].read(v, size - tail - v.len()) };
                if let Err(e) = result { return error(names[k], e); }
            }
            if self.strip { strip(v); }
            if ed && !v.is_empty() && !v.ends_with(b"\n") {
                cli::say(&[self.labels.get(k).copied().unwrap_or(names[k]), b": No newline at end of file\n"]);
                trouble = true; v.push(b'\n');
            }
        }
        let a = Lines::new(&data[0], base);
        let b = (!identical).then(|| Lines::new(&data[1], base));
        let f = [&a, b.as_ref().unwrap_or(&a)];
        let mut changes = if identical { vec![] } else { engine::script(f, self.rules) };
        if self.blank || self.ignore.is_some() {
            for e in &mut changes {
                e.ignore = (0..2).all(|k| (e.lo[k]..e.hi[k]).all(|i| {
                    let s = f[k].body(i);
                    self.blank && (s.is_empty() || (self.rules.spaces || self.rules.all || self.rules.trim) && whitespace(s))
                        || self.ignore.as_mut().is_some_and(|re| re.find(s, 0).is_some())
                }));
            }
        }
        let different = changes.iter().any(|e| !e.ignore);
        if self.brief && different { self.report(out, names, true, false); }
        else if different || self.full() {
            if depth != 0 {
                out.put(b"diff"); out.put(&self.switches);
                for (k, name) in names.into_iter().enumerate() { out.put(b" "); out.put(&header(self.labels.get(k).copied().unwrap_or(name))); }
                out.put(b"\n");
            }
            self.render(out, names, &st, f, &changes);
        }
        if trouble { 2 } else if different { 1 } else { self.report(out, names, false, false) }
    }
}

fn whitespace(s: &[u8]) -> bool {
    let mut i = 0;
    while i < s.len() {
        let (c, n) = locale::decode(s, i, locale::cur(0).utf8);
        if !engine::space(c) { return false; }
        i += n;
    }
    true
}
