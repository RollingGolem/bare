use super::*;
use bare::{locale, num, time};

#[derive(Default)]
pub(super) struct Change {
    pub new: bool, pub transfer: bool, pub content: bool,
    pub size: bool, pub time: bool, pub mode: bool,
}

#[derive(Default)]
pub(super) struct Output { pub deletes: Vec<u8>, pub items: Vec<u8> }

fn escape(out: &mut Vec<u8>, mut s: &[u8]) {
    if s.iter().all(|&c| (32..127).contains(&c) && c != b'\\') { out.extend(s); return; }
    let utf8 = locale::cur(0).utf8;
    while !s.is_empty() {
        let c = s[0];
        let (code, n) = locale::decode(s, 0, utf8);
        let ambiguous = c == b'\\' && s.len() >= 5 && s[1] == b'#' && s[2..5].iter().all(u8::is_ascii_digit);
        if !ambiguous && (c == b'\t' || (c < 128 || n > 1) && locale::is(8, code)) {
            out.extend_from_slice(&s[..n]);
        } else {
            for &b in &s[..n] { out.extend([b'\\', b'#', b'0' + (b >> 6), b'0' + (b >> 3 & 7), b'0' + (b & 7)]); }
        }
        s = &s[n..];
    }
}

impl Output {
    pub fn created(&mut self, path: &[u8]) {
        self.items.extend(b"created directory ");
        escape(&mut self.items, path.strip_suffix(b"/").unwrap_or(path));
        self.items.push(b'\n');
    }

    pub fn deletion(&mut self, f: &Flags, path: &[u8], dir: bool) {
        if !f.names { return; }
        self.deletes.extend(if f.itemize { b"*deleting   ".as_slice() } else { b"deleting " });
        escape(&mut self.deletes, path);
        if dir { self.deletes.push(b'/'); }
        self.deletes.push(b'\n');
    }

    pub fn item(&mut self, f: &Flags, path: &[u8], s: &Stat, link: &[u8], c: &Change) {
        if !f.names { return; }
        let k = kind(s);
        let out = &mut self.items;
        if f.list {
            sys::perms(s.mode, true, out);
            let mut buf = [0; 20];
            let digits = num::digits(s.size as u64, &mut buf);
            let width = digits.len() + (digits.len()-1)/3;
            out.resize(out.len() + 15usize.saturating_sub(width), b' ');
            for (i, &n) in digits.iter().enumerate() {
                if i != 0 && (digits.len()-i) % 3 == 0 { out.push(b','); }
                out.push(n);
            }
            time::strftime(b" %Y/%m/%d %H:%M:%S ", &time::local(s.mtime), false, out);
        } else {
            let attrs = c.time || c.mode;
            let changed = c.new || c.transfer;
            if !changed && !(attrs && (f.itemize || k == DIR) || f.unchanged) { return; }
            if f.itemize {
                let mut code = *b"........... ";
                code[0] = if !changed { b'.' } else if k == REG { b'>' } else { b'c' };
                code[1] = match k { DIR => b'd', SYM => b'L', _ => b'f' };
                if c.new { code[2..11].fill(b'+'); }
                else if !changed && !attrs { code[2..11].fill(b' '); }
                else {
                    if c.content { code[2] = b'c'; }
                    if c.size { code[3] = b's'; }
                    if c.time { code[4] = b't'; }
                    else if c.transfer && !f.times { code[4] = b'T'; }
                    if c.mode { code[5] = b'p'; }
                }
                out.extend(code);
            }
        }
        escape(out, if path.is_empty() { b"." } else { path });
        if k == DIR && !f.list { out.push(b'/'); }
        if k == SYM && if f.list { f.links } else { f.targets } { out.extend(b" -> "); escape(out, link); }
        out.push(b'\n');
    }
}
