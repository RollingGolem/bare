use super::*;

fn width() -> usize {
    if let Some(s) = rt::getenv(b"COLUMNS") {
        let s = s.trim_ascii_start();
        let (digits, base) = match s.strip_prefix(b"+").unwrap_or(s) {
            [b'0', b'x' | b'X', digits @ ..] => (digits, 16),
            [b'0', b'b' | b'B', digits @ ..] => (digits, 2),
            [b'0', digits @ ..] => (digits, 8),
            digits => (digits, 10),
        };
        if !digits.starts_with(b"+") {
            let w = core::str::from_utf8(digits).ok().and_then(|s| u32::from_str_radix(s, base).ok());
            if let Some(w @ 1..=0x7fff_ffff) = w { return w as usize; }
        }
    }
    let mut size = [0u16; 4];
    if unsafe { rt::call(16, 1, 0x5413, size.as_mut_ptr() as usize, 0, 0, 0) } == 0 && size[1] != 0 {
        size[1] as usize
    } else { 132 }
}

fn escape(out: &mut Vec<u8>, s: &[u8]) -> usize {
    let mut width = s.len();
    for &c in s {
        match c {
            b'\\' => out.extend(b"\\\\"),
            32..=126 => out.push(c),
            _ => {
                out.extend([b'\\', b'0' + (c >> 6), b'0' + (c >> 3 & 7), b'0' + (c & 7)]);
                width += 3;
            }
        }
    }
    width
}

struct Line {
    out: cli::Out, col: usize, limit: usize, art: &'static [&'static str; 5],
}
impl Line {
    fn put(&mut self, s: &[u8]) {
        for &c in s {
            if c & 0xc0 != 0x80 { self.col += 1; }
            if self.col > self.limit { break; }
            self.out.buf.push(if self.col == self.limit { b'+' } else { c });
        }
    }
    fn art(&mut self, k: usize) { self.put(self.art[k].as_bytes()); }
    fn end(&mut self) { self.out.put(b"\n"); self.col = 0; }

    fn args(&mut self, s: &[u8], buf: &mut Vec<u8>) {
        let Some(i) = rt::memchr(s, 0) else { return; };
        let mut s = &s[i + 1..];
        // Only nonempty, terminated arguments contribute to PSmisc's argument count.
        let mut left = s.windows(2).filter(|w| w[0] != 0 && w[1] == 0).count();
        while !s.is_empty() {
            let len = rt::memchr(s, 0).unwrap_or(s.len());
            buf.clear();
            if left > 0 { buf.push(b' '); }
            // PSmisc budgets the octal escapes, but counts a doubled backslash once.
            let width = escape(buf, &s[..len]);
            if self.col + width + if left > 0 { 5 } else { 0 } >= self.limit {
                self.put(if left > 0 { b" ..." } else { b"..." });
                return;
            }
            self.put(buf);
            if left == 0 { break; }
            left -= 1;
            s = &s[len + 1..];
        }
    }
}

struct Frame { i: usize, next: usize, bar: usize, brackets: usize }

pub(super) fn show(nodes: &[Node], roots: &[usize], f: &Flags, user: Option<u32>) {
    let art = match f.lines {
        b'U' => &["───", "─┬─", "├─", "└─", "│"],
        b'G' => &["\x1b(0\x0fqqq\x1b(B", "\x1b(0\x0fqwq\x1b(B", "\x1b(0\x0ftq\x1b(B", "\x1b(0\x0fmq\x1b(B", "\x1b(0\x0fx\x1b(B"],
        _ => &["---", "-+-", "|-", "`-", "|"],
    };
    let limit = if f.long { usize::MAX } else { width() };
    let mut line = Line { out: cli::Out::new(), col: 0, limit, art };
    let mut buf = Buf::new(if !f.args { 1024 } else if f.long { 8192 } else { limit.clamp(1024, 2 << 20) });
    let (mut proc, mut names, mut label) = (Proc::new(), ids::Names::default(), Vec::new());
    let mut stack: Vec<Frame> = vec![];
    let mut ns = None;
    for (k, &root) in roots.iter().enumerate() {
        if let Some(j) = f.sort {
            let id = nodes[root].namespace(j);
            if ns != Some(id) {
                ns = Some(id);
                label.clear();
                label.push(b'[');
                num(&mut label, id);
                label.extend(b"]\n");
                line.put(&label);
            }
        } else if k > 0 { line.end(); }
        let (mut i, mut start, mut brackets) = (root, 0, 0);
        loop {
            let n = &nodes[i];
            let parent = &nodes[n.parent];
            label.clear();
            if n.repeat != 0 {
                num(&mut label, n.repeat as u64 + 1);
                label.extend(b"*[");
                brackets += 1;
                start += label.len();
                line.put(&label);
                label.clear();
            }
            if f.args || f.context { proc.at(n.pid); }
            escape(&mut label, &n.name);
            let len = label.len();
            let uid = if i != root { parent.uid } else if f.sort.is_some() { 0 } else { user.unwrap_or(0) };
            if f.pids { label.push(b','); if n.pid != 0 { num(&mut label, n.pid as u64); } }
            if f.groups { label.push(b','); if n.pgid != 0 { num(&mut label, n.pgid as u64); } }
            if f.users && n.uid != uid { label.push(b','); label.extend(names.user(n.uid)); }
            if f.changes {
                for (k, name) in NS.iter().enumerate() {
                    if n.changes(parent, k) { label.push(b','); label.extend(&name[3..]); }
                }
            }
            if f.context {
                label.extend(b",`");
                if let Some(s) = proc.read(b"attr/current", &mut buf, 1024) {
                    let end = rt::memchr(s, 0).unwrap_or(s.len());
                    label.extend(&s[..end.saturating_sub(1)]);
                }
                label.push(b'\'');
            }
            if !f.args && label.len() != len { label[len] = b'('; label.push(b')'); }
            let args = if f.args && !n.thread && n.pid != 0 { proc.read(b"cmdline", &mut buf, limit) } else { None };
            let empty = args == Some(&[][..]);
            if f.color { line.out.put(if n.age < 60 { b"\x1b[32m" } else if n.age < 3600 { b"\x1b[33m" } else { b"\x1b[31m" }); }
            if n.highlight && !f.reset.is_empty() { line.out.put(b"\x1b[1m"); }
            if empty { line.put(b"("); }
            line.put(&label);
            if empty { line.put(b")"); }
            if n.highlight { line.out.put(f.reset); }
            let end = start + label.len();
            if let Some(s) = args { line.args(s, &mut label); }
            if f.color { line.out.put(b"\x1b[0m"); }
            if !n.children.is_empty() && (f.vertical() || line.col + 1 < limit) {
                let bar = if f.args { start + len.clamp(1, 2) } else if f.context { start + len.min(2).saturating_sub(1) } else { end + 1 };
                stack.push(Frame { i, next: 0, bar, brackets });
                if !f.vertical() {
                    line.art((n.children.len() > 1) as usize);
                    stack.last_mut().unwrap().next = 1;
                    start = bar + 2;
                    i = n.children[0];
                    continue;
                }
            } else {
                if !n.children.is_empty() { line.art(0); }
                for _ in 0..brackets { line.put(b"]"); }
            }
            line.end();
            while stack.last().is_some_and(|v| v.next == nodes[v.i].children.len()) { stack.pop(); }
            let Some((frame, guides)) = stack.split_last_mut() else { break; };
            let mut pos = 0;
            for g in guides {
                if g.next < nodes[g.i].children.len() {
                    for _ in pos..g.bar { line.put(b" "); }
                    line.art(4);
                    pos = g.bar + 1;
                }
            }
            for _ in pos..frame.bar { line.put(b" "); }
            let children = &nodes[frame.i].children;
            i = children[frame.next];
            frame.next += 1;
            brackets = frame.brackets;
            start = frame.bar + 2;
            line.art(if frame.next == children.len() { 3 } else { 2 });
        }
    }
    line.out.flush();
}
