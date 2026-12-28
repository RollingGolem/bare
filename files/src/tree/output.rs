use super::*;
use bare::{ids::Names, num::digits, time};
use Format::*;

pub(super) mod style;
mod markup;
mod html;
mod index;
pub(super) use index::INDEX;
use style::{Colors, Lines};

pub(super) struct Output<'a> {
    o: &'a Options,
    buf: Vec<u8>, fd: i32,
    names: Names, now: i64, lines: Lines, colors: Colors,
    dirs: usize, files: usize, total: u64, pub(super) failed: bool, inherited: usize, indexed: bool,
    scope: index::Scope,
    prefix: Vec<u8>, meta: Vec<u8>, link: Vec<u8>, root: Vec<u8>, pub(super) root_len: usize,
}

pub(super) fn version(o: &Options) -> Vec<u8> {
    [b"tree v2.3.1 ", Lines::new(o).copyright, b" 1996 - 2026 by Steve Baker, Thomas Moore, Francesc Rocher, Florian Sesser, Kyosuke Tokoro\n"].concat()
}

fn spaces(b: &mut Vec<u8>, count: usize) { b.resize(b.len()+count, b' '); }
fn decimal(b: &mut Vec<u8>, n: u64, width: usize) {
    let mut d = [0;20];
    let s = digits(n, &mut d);
    spaces(b, width.saturating_sub(s.len()));
    b.extend(s);
}
fn size(b: &mut Vec<u8>, n: u64, o: &Options, pad: bool) {
    let base = if o.si { 1000 } else { 1024 };
    let width = if !pad { 0 } else if o.human { 5 } else { 11 };
    if !o.human || n < base { return decimal(b, n, width); }
    // tree drops smaller units before the final single-precision division.
    let (mut n, mut u) = (n, 0);
    while n >= base*base { n /= base; u += 1; }
    let tenths = n < 10*base-52;
    let value = (n as f32 / base as f32) as f64 * if tenths { 10.0 } else { 1.0 };
    let q = value as u64;
    let r = value - q as f64;
    let n = q + (r > 0.5 || r == 0.5 && q & 1 != 0) as u64;
    if tenths {
        decimal(b, n/10, width.saturating_sub(3));
        b.push(b'.'); b.push(b'0' + (n%10) as u8);
    } else { decimal(b, n, width.saturating_sub(1)); }
    b.push(if o.si && u == 0 { b'k' } else { b"KMGTPE"[u] });
}

fn date(b: &mut Vec<u8>, m: &Meta, o: &Options, now: i64) {
    let t = if o.changed { m.changed } else { m.modified };
    let local = time::local(t);
    let us = loc::cur(2).iso;
    let Some(mut fmt) = o.timefmt else {
        return time::strftime(if (now-186*86400..=now).contains(&t) { b"%b %e %H:%M" } else { b"%b %e  %Y" }, &local, us, b);
    };
    // strftime's 255-byte field retains only complete conversions on overflow.
    let end = b.len()+254;
    while !fmt.is_empty() && b.len() < end {
        if fmt[0] != b'%' { b.push(fmt[0]); fmt = &fmt[1..]; continue; }
        let mut i = 1;
        while matches!(fmt.get(i), Some(b'_' | b'-' | b'0' | b'^' | b'#')) { i += 1; }
        let mut width = 0;
        while let Some(n @ b'0'..=b'9') = fmt.get(i) {
            width = width*10 + (n-b'0') as usize;
            if width > end-b.len() { return; }
            i += 1;
        }
        if matches!(fmt.get(i), Some(b'E' | b'O')) { i += 1; }
        i = (i+1).min(fmt.len());
        let start = b.len();
        time::strftime(&fmt[..i], &local, us, b);
        if b.len() > end { b.truncate(start); break; }
        fmt = &fmt[i..];
    }
}

fn problem(buf: &mut Vec<u8>, error: Issue) {
    match error {
        Issue::Open => buf.extend(b"error opening dir"),
        Issue::Loop => buf.extend(b"recursive, not followed"),
        Issue::Limit(n) => {
            decimal(buf, n as u64, 0);
            buf.extend(b" entries exceeds filelimit, not opening dir");
        }
        Issue::None => {}
    }
}

fn url(buf: &mut Vec<u8>, name: &[u8]) {
    const HEX: &[u8] = b"0123456789ABCDEF";
    for &c in name {
        if !(32..127).contains(&c) || b"!#$&'()*+,:;=?@[]".contains(&c) {
            buf.push(b'%');
            if c >= 128 { buf.extend(b"FFFFFF"); }
            buf.push(HEX[(c >> 4) as usize]); buf.push(HEX[(c & 15) as usize]);
        } else { buf.push(c); }
    }
}

fn filename(b: &mut Vec<u8>, name: &[u8], o: &Options) {
    if o.quote { b.push(b'"'); }
    let utf = loc::cur(0).utf8;
    if o.raw || utf && name.iter().all(|c| (32..127).contains(c)) { b.extend(name); }
    else {
        let wide = utf && core::str::from_utf8(name).is_ok();
        let mut i = 0;
        while i < name.len() {
            let (c,n) = loc::decode(name, i, wide);
            let bytes = &name[i..i+n];
            i += n;
            if !wide {
                let code = match c as u8 {
                    7..=13 => Some(b"abtnvfr"[c as usize-7]),
                    b'\\' => Some(b'\\'),
                    b' ' if !o.quote => Some(b' '),
                    b'"' if o.quote => Some(b'"'),
                    _ => None,
                };
                if let Some(code) = code { b.push(b'\\'); b.push(code); continue; }
            }
            if (wide || c < 128) && loc::is(8,c) || o.question && utf && !wide && c >= 128 { b.extend(bytes); }
            else if o.question { b.push(b'?'); }
            else {
                let n = c;
                b.push(b'\\');
                if n > 0o777 { b.extend(format!("{:o}", n).bytes()); }
                else { b.extend([b'0' + (n >> 6) as u8, b'0' + ((n >> 3)&7) as u8, b'0' + (n&7) as u8]); }
            }
        }
    }
    if o.quote { b.push(b'"'); }
}

impl<'a> Output<'a> {
    pub(super) fn new(o: &'a Options, fd: i32) -> Self {
        let mut s = Self { o, fd, buf: Vec::with_capacity(8192),
            names: Names::default(), now: if o.date { sys::now(0).sec } else { 0 },
            lines: Lines::new(o), colors: Colors::new(o), dirs: 0, files: 0, total: 0, failed: false, inherited: 0, indexed: false,
            scope: index::Scope::default(), prefix: vec![], meta: vec![], link: vec![], root: vec![], root_len: 0 };
        match o.format {
            Json => { s.buf.push(b'['); s.newline(); }
            Xml => {
                s.buf.extend(b"<?xml version=\"1.0\"");
                if !o.charset.is_empty() { s.buf.extend(b" encoding=\""); s.buf.extend(o.charset); s.buf.push(b'"'); }
                s.buf.extend(b"?>"); s.newline(); s.buf.extend(b"<tree>"); s.newline();
            }
            Html => s.intro(),
            Text if o.hyperlink => {
                s.link.extend(b"\x1b]8;;"); s.link.extend(o.scheme);
                match o.authority {
                    Some(b".") => {}
                    Some(host) => url(&mut s.link, host),
                    None => {
                        let mut host = [0u8;256];
                        unsafe { sys::gethostname(host.as_mut_ptr(), host.len()); }
                        url(&mut s.link, &host[..rt::memchr(&host, 0).unwrap_or(host.len())]);
                    }
                }
                s.link.push(b':');
            }
            _ => {}
        }
        s
    }
    fn flush(&mut self) {
        let _ = sys::write_all(self.fd, &self.buf);
        self.buf.clear();
    }
    fn newline(&mut self) { if !self.o.compact { self.buf.push(b'\n'); } }
    pub(super) fn push(&mut self, visit: &Visit, e: &Entry) -> usize {
        if !self.scope.root.is_empty() { self.scope.ancestors.push(e.meta().dest); }
        let n = self.prefix.len();
        if visit.level > 0 && matches!(self.o.format, Text | Html) && (self.o.indent != 0 || self.o.info || !self.o.rules.is_empty()) {
            self.prefix.extend(if visit.last { &self.lines.blank } else { &self.lines.pipe });
        }
        n
    }
    pub(super) fn pop(&mut self, n: usize, level: usize) {
        self.scope.ancestors.pop();
        self.prefix.truncate(n);
        self.inherited = self.inherited.min(level.saturating_sub(1));
        self.indexed = false;
    }

    pub(super) fn start(&mut self, e: &Entry, path: &[u8], base: usize, visit: &Visit) {
        let Visit { level, last, children, error } = *visit;
        let o = self.o;
        if level == 0 {
            if children || matches!(error, Issue::Limit(_)) { self.dirs += 1; }
            else if error == Issue::Open && e.mode != 0 { self.files += 1; }
            self.total = self.total.wrapping_add(e.meta().size);
            if o.rerun && o.follow && o.input == Input::Disk && self.scope.ancestors.is_empty() {
                self.scope.root = path.to_vec();
            }
            if o.hyperlink && o.format == Text {
                self.root = if e.mode == 0 { vec![] } else {
                    bare::path::resolve(path, bare::path::Require::All, bare::path::Links::Physical).unwrap_or_else(|_| {
                        if path.starts_with(b"/") { path.to_vec() } else { [b"/", path].concat() }
                    })
                };
            }
        } else if e.dir() { self.dirs += 1; } else { self.files += 1; }
        let name = if o.full { path } else { &e.name };
        if matches!(o.format, Json | Xml) { self.structured(e, name, path, visit); }
        else {
            if o.meta_first { self.metadata(e, level); }
            if o.indent != 0 {
                if o.format == Html { self.buf.push(b'\t'); }
                if level > 0 {
                    self.buf.extend(&self.prefix);
                    let line = if level <= self.inherited { if last { &self.lines.blank } else { &self.lines.pipe } }
                        else if last { &self.lines.last } else { &self.lines.branch };
                    self.buf.extend(line);
                }
            }
            if !o.meta_first { self.metadata(e, level); }
            if e.index_here { self.index(path); }
            if o.format == Html { self.html(e, name, &path[..base]); }
            else { self.text(e, name, path, level); }
            if error != Issue::None { self.buf.extend(b"  ["); problem(&mut self.buf, error); self.buf.push(b']'); }
            if o.format == Html { self.buf.extend(b"<br>"); }
            self.buf.push(b'\n');
            if o.format == Text {
                if let Some(note) = &e.meta().note { self.note(note, last); }
            }
        }
        if self.o.tty || self.buf.len() >= 64 << 10 { self.flush(); }
    }

    fn metadata(&mut self, e: &Entry, level: usize) {
        let o = self.o;
        if !o.metadata() || e.mode == 0 { return; }
        let m = e.meta();
        let b = &mut self.meta;
        b.clear(); b.push(b'[');
        let space = |b: &mut Vec<u8>| if b.len() > 1 { b.push(b' '); };
        if o.inodes { decimal(b, m.id.1, 7); }
        if o.device { space(b); decimal(b, m.id.0, 3); }
        if o.prot {
            space(b); sys::perms(e.mode, true, b);
            if o.acl { b.push(if m.acl { b'+' } else { b' ' }); }
        }
        for (enabled, group) in [(o.user, false), (o.group, true)] {
            if enabled {
                let text = if group { self.names.group(m.gid) } else { self.names.user(m.uid) };
                space(b); b.extend(text); spaces(b, 8usize.saturating_sub(text.len()));
            }
        }
        if o.size { space(b); size(b, m.size, o, true); }
        if o.date { space(b); date(b, m, o, self.now); }
        if o.selinux { space(b); b.extend(if level == 0 || o.input != Input::Disk { b"(null)".as_slice() } else { &m.label }); }
        b.extend(b"]  ");
        if o.format == Html {
            for &c in b.iter() { if c == b' ' { self.buf.extend(b"&nbsp;"); } else { self.buf.push(c); } }
            self.buf.extend(b"&nbsp;&nbsp;");
        } else { self.buf.extend(&*b); }
    }

    fn text(&mut self, e: &Entry, name: &[u8], path: &[u8], level: usize) {
        let o = self.o;
        let b = &mut self.buf;
        let target = if e.linked && o.input != Input::Disk { 1 } else { e.target };
        let osc = o.hyperlink && !self.root.is_empty();
        let show = |b: &mut Vec<u8>, text: &[u8], mode: u32| {
            if osc {
                b.extend(&self.link); url(b, &self.root); b.push(b'/');
                if level > 0 {
                    let parent = e.parent(path, o).get(self.root_len..).unwrap_or_default();
                    url(b, parent.strip_prefix(b"/").unwrap_or(parent));
                    url(b, &e.name);
                }
                b.extend(b"\x1b\\");
            }
            let colored = o.color && e.mode != 0 && self.colors.start(text, mode, target, b);
            filename(b, text, o);
            if colored { self.colors.reset(b); }
            if osc { b.extend(b"\x1b]8;;\x1b\\"); }
        };
        show(b, name, e.mode);
        if e.linked { b.extend(b" -> "); show(b, &e.meta().link, target); }
        if o.classify {
            let mode = if e.linked { target } else { e.mode };
            let c = match mode & sys::S_IFMT {
                DIR if !o.dirs => b'/', LINK => b'@', sys::S_IFIFO => b'|', 0o140000 => b'=',
                FILE if mode & 0o111 != 0 => b'*', _ => return,
            };
            b.push(c);
        }
    }

    fn note(&mut self, note: &[u8], last: bool) {
        let mut lines = note.split(|&b| b == b'\n').peekable();
        let mut row = 0;
        while let Some(line) = lines.next() {
            if self.o.meta_first { spaces(&mut self.buf, self.meta.len()); }
            self.buf.extend(&self.prefix); self.buf.extend(if last { &self.lines.blank } else { &self.lines.pipe });
            let mark = if !self.lines.unicode { "[" } else { match (row, lines.peek().is_none()) {
                (0,true) => "{", (0,false) => "⎧", (_,true) => "⎩", (1,false) => "⎨", _ => "⎪",
            }};
            self.buf.push(b' '); self.buf.extend(mark.bytes()); self.buf.push(b' '); self.buf.extend(line); self.buf.push(b'\n');
            row += 1;
        }
    }

    pub(super) fn finish(mut self, folded: usize) {
        self.dirs += folded;
        let o = self.o;
        if matches!(o.format, Json | Xml) { self.report(); }
        else {
            if !o.no_report {
                let b = &mut self.buf;
                if o.format == Html { b.extend(b"<br><br><p>\n"); }
                b.push(b'\n');
                if o.du {
                    b.push(b' '); size(b, self.total, o, true);
                    if !o.human { b.extend(b" bytes"); }
                    b.extend(b" used in ");
                }
                decimal(b, self.dirs as u64, 0);
                if self.dirs == 1 { b.extend(b" directory"); } else { b.extend(b" directories"); }
                if !o.dirs {
                    b.extend(b", "); decimal(b, self.files as u64, 0); b.extend(b" file");
                    if self.files != 1 { b.push(b's'); }
                }
                b.push(b'\n');
                if o.format == Html { b.extend(b"\n</p>\n"); }
            }
            if o.format == Html { self.outro(); }
        }
        self.flush();
    }
}
