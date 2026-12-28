use super::*;

fn kind(e: &Entry) -> Arg {
    match e.kind() {
        DIR => b"directory", FILE => b"file", LINK => b"link", sys::S_IFIFO => b"fifo",
        0o140000 => b"socket", 0o020000 => b"char", 0o060000 => b"block", _ => b"unknown",
    }
}

pub(super) fn escape(b: &mut Vec<u8>, s: &[u8], json: bool) {
    const HEX: &[u8] = b"0123456789abcdef";
    for &c in s {
        if json {
            match c {
                b'\\' | b'"' => b.extend([b'\\', c]),
                8 => b.extend(b"\\b"), 9 => b.extend(b"\\t"), 10 => b.extend(b"\\n"),
                12 => b.extend(b"\\f"), 13 => b.extend(b"\\r"),
                0..32 => { b.extend(b"\\u00"); b.push(HEX[(c>>4) as usize]); b.push(HEX[(c&15) as usize]); }
                _ => b.push(c),
            }
        } else {
            match c {
                b'&' => b.extend(b"&amp;"), b'<' => b.extend(b"&lt;"), b'>' => b.extend(b"&gt;"),
                b'"' => b.extend(b"&quot;"), _ => b.push(c),
            }
        }
    }
}

fn key(b: &mut Vec<u8>, k: &[u8], json: bool) {
    if json { b.extend(b",\""); b.extend(k); b.extend(b"\":"); }
    else { b.push(b' '); b.extend(k); b.push(b'='); }
}
fn field(b: &mut Vec<u8>, k: &[u8], v: &[u8], json: bool) {
    key(b, k, json); b.push(b'"'); escape(b, v, json); b.push(b'"');
}
fn number(b: &mut Vec<u8>, k: &[u8], v: u64, json: bool) {
    key(b, k, json);
    if !json { b.push(b'"'); }
    decimal(b, v, 0);
    if !json { b.push(b'"'); }
}

impl Output<'_> {
    fn branch(&self, e: &Entry, visit: &Visit) -> bool {
        visit.children || visit.error != Issue::None ||
            visit.level > 0 && self.o.format == Json && (self.failed || e.clipped || self.indexed)
    }

    pub(super) fn structured(&mut self, e: &Entry, name: &[u8], path: &[u8], visit: &Visit) {
        let Visit { level, last, children, error } = *visit;
        let o = self.o;
        let json = o.format == Json;
        let m = e.meta();
        let b = &mut self.buf;
        spaces(b, (level+1)*o.indent);
        if json { b.extend(b"{\"type\":\""); b.extend(kind(e)); b.push(b'"'); }
        else { b.push(b'<'); b.extend(kind(e)); }
        if e.index_here { self.index(path); }
        let branch = self.branch(e, visit);
        let b = &mut self.buf;
        field(b, b"name", name, json);
        if let Some(note) = &m.note {
            if !json && o.indent == 0 {
                b.extend(b" info=\"");
                for part in note.split(|&c| c == b'\n') { escape(b, part, false); }
                b.push(b'"');
            } else { field(b, b"info", note, json); }
        }
        if e.linked { field(b, b"target", &m.link, json); }
        if e.mode != 0 {
            let (dev,ino) = if level > 0 { m.dest } else { (0,0) };
            if o.inodes { number(b, b"inode", ino, json); }
            if o.device { number(b, b"dev", dev, json); }
            if o.prot {
                key(b, b"mode", json); b.push(b'"');
                for n in [9,6,3,0] { b.push(b'0' + ((e.mode >> n) & 7) as u8); }
                b.push(b'"');
                key(b, b"prot", json); b.push(b'"'); sys::perms(e.mode, true, b); b.push(b'"');
            }
            if o.user { field(b, b"user", self.names.user(m.uid), json); }
            if o.group { field(b, b"group", self.names.group(m.gid), json); }
            if o.size {
                if json && o.human { key(b, b"size", true); b.push(b'"'); size(b, m.size, o, false); b.push(b'"'); }
                else { number(b, b"size", m.size, json); }
            }
            if o.date { key(b, b"time", json); b.push(b'"'); date(b, m, o, self.now); b.push(b'"'); }
        }
        if !json { b.push(b'>'); }
        else if level > 0 && self.failed && error == Issue::Loop && !o.eager() { b.push(b'}'); }
        else if branch { b.extend(b",\"contents\":["); }
        if error != Issue::None {
            if json { b.extend(b"{\"error\": \""); } else { b.extend(b"<error>"); }
            problem(b, error);
            if json {
                b.extend(b"\"}");
                if level == 0 && !last { b.push(b','); }
            } else { b.extend(b"</error>"); }
        }
        if children || level == 0 && (!json || error != Issue::None) { self.newline(); }
    }

    pub(in crate::tree) fn end(&mut self, e: &Entry, visit: &Visit) {
        let o = self.o;
        if !matches!(o.format, Json | Xml) { return; }
        let Visit { level, last, children, error } = *visit;
        let branch = self.branch(e, visit);
        let b = &mut self.buf;
        if children || level == 0 && (branch || o.format == Xml) {
            spaces(b, (level+1)*o.indent);
        } else if branch {
            if error == Issue::Loop && !o.eager() { if o.format == Xml || !self.failed { spaces(b, (level+1)*o.indent); } }
            else if o.format == Json { spaces(b, o.indent); }
        }
        if o.format == Json {
            if !(self.failed && error == Issue::Loop && !o.eager()) {
                if branch { b.push(b']'); }
                b.push(b'}');
            }
            if !last && (level != 0 || branch) { b.push(b','); }
        } else { b.extend(b"</"); b.extend(kind(e)); b.push(b'>'); }
        if o.format == Json && branch && o.indent != 0 { self.buf.push(b'\n'); }
        else { self.newline(); }
    }

    pub(super) fn report(&mut self) {
        let o = self.o;
        let b = &mut self.buf;
        let nl: &[u8] = if o.compact { b"" } else { b"\n" };
        if o.format == Json {
            if !o.no_report {
                b.push(b','); spaces(b, o.indent); b.extend(b"{\"type\":\"report\"");
                if o.du { number(b, b"size", self.total, true); }
                number(b, b"directories", self.dirs as u64, true);
                if !o.dirs { number(b, b"files", self.files as u64, true); }
                b.push(b'}');
            }
            b.extend(nl); b.extend(b"]\n");
        } else {
            if !o.no_report {
                spaces(b, o.indent); b.extend(b"<report>"); b.extend(nl);
                let mut tag = |name: &[u8], n| {
                    spaces(b, o.indent*2); b.push(b'<'); b.extend(name); b.push(b'>');
                    decimal(b, n, 0); b.extend(b"</"); b.extend(name); b.push(b'>'); b.extend(nl);
                };
                if o.du { tag(b"size", self.total); }
                tag(b"directories", self.dirs as u64);
                if !o.dirs { tag(b"files", self.files as u64); }
                spaces(b, o.indent); b.extend(b"</report>"); b.extend(nl);
            }
            b.extend(b"</tree>"); b.extend(nl);
        }
    }
}
