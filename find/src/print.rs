// -printf and -ls.
use crate::{named, tests::{base, birth, time}, walk::*, Time};
use bare::{cli, locale, num, prelude::*, quote::printable, rt, sys, time as clock};

/// A piece of a format: text, the end of all output, or a field with its flags, width and precision.
pub enum P { Text(Vec<u8>), Stop, Field { flags: [bool; 5], width: usize, prec: Option<usize>, c: u8, sub: u8 } }
const FLAGS: &[u8; 5] = b"-0+ #";

pub fn compile(s: &[u8]) -> Vec<P> {
    let mut v = vec![];
    let mut t: Vec<u8> = vec![];
    let warn = |a: &str, x: &[u8]| cli::say(&[b"warning: ", a.as_bytes(), b" `", x, b"'"]);
    let mut i = 0;
    while i < s.len() {
        let from = i;
        i += 1;
        if s[from] == b'\\' {
            let Some(&c) = s.get(i) else { cli::say(&[b"warning: escape `\\' followed by nothing at all"]); t.push(b'\\'); break };
            i += 1;
            let c = match c {
                b'a' => 7, b'b' => 8, b'f' => 12, b'n' => b'\n', b'r' => 13, b't' => 9, b'v' => 11, b'\\' => c,
                b'c' => { if !t.is_empty() { v.push(P::Text(t)); } v.push(P::Stop); return v; }
                b'0'..=b'7' => { let mut n = (c - b'0') as u32; while i < from + 4 { let Some(d @ b'0'..=b'7') = s.get(i) else { break }; n = n * 8 + (d - b'0') as u32; i += 1; } n as u8 }
                _ => { warn("unrecognized escape", &s[from..i]); t.push(b'\\'); c }
            };
            t.push(c);
            continue;
        }
        if s[from] != b'%' { t.push(s[from]); continue; }
        if i == s.len() { cli::die(1, &[b"error: % at end of format string"]); }
        if s[i] == b'%' { t.push(b'%'); i += 1; continue; }
        let mut flags = [false; 5];
        while let Some(k) = s.get(i).and_then(|c| FLAGS.iter().position(|f| f == c)) { flags[k] = true; i += 1; }
        let mut number = || { let st = i; while s.get(i).map_or(false, |c| c.is_ascii_digit()) { i += 1; } s[st..i].iter().fold(0usize, |n, c| (n * 10 + (c - b'0') as usize).min(1 << 20)) };
        let width = number();
        let mut prec = None;
        if s.get(i) == Some(&b'.') { i += 1; let st = i; while s.get(i).map_or(false, |c| c.is_ascii_digit()) { i += 1; } prec = Some(s[st..i].iter().fold(0usize, |n, c| (n * 10 + (c - b'0') as usize).min(1 << 20))); }
        let c = s.get(i).copied().unwrap_or(0);
        i += 1;
        let mut sub = 0;
        match c {
            0 | b' ' | b'{' | b'[' | b'(' => cli::die(1, &[b"error: the format directive `%", &[c], b"' is reserved for future use"]),
            b'A' | b'B' | b'C' | b'T' => match s.get(i) { Some(x) => { sub = *x; i += 1; } None => { cli::say(&[b"warning: format directive `", &s[from..i], b"' should be followed by another character"]); t.extend_from_slice(&s[from..i]); continue; } },
            c if b"abcdDfFgGhHiklmMnpPsStuUyYZ".contains(&c) => {}
            _ => { if c == b'%' { t.extend_from_slice(&s[from..i - 1]); } else { warn("unrecognized format directive", &[b'%', c]); t.extend_from_slice(&s[from..i]); } continue; }
        }
        if !t.is_empty() { v.push(P::Text(core::mem::take(&mut t))); }
        v.push(P::Field { flags, width, prec, c, sub });
    }
    if !t.is_empty() { v.push(P::Text(t)); }
    v
}
/// One of a file's times, in strftime's format for a letter, or the seconds for @. Fractions have ten digits.
fn stamp(t: (i64, i64), sub: u8, o: &mut Vec<u8>) {
    let frac = format!(".{:09}0", t.1);
    if sub == b'@' { o.extend(t.0.to_string().bytes()); o.extend(frac.bytes()); return; }
    let f: Vec<u8> = match sub { b'+' => b"%Y-%m-%d+%H:%M:%S".to_vec(), 0 => b"%a %b %e %H:%M:%S".to_vec(), c => vec![b'%', c] };
    let from = o.len();
    let tm = clock::local(t.0);
    clock::strftime(&f, &tm, locale::cur(2).iso, o);
    if matches!(sub, b'+' | 0 | b'S' | b'T' | b'X') { let k = from + o[from..].iter().rposition(|c| c.is_ascii_digit()).map_or(0, |k| k + 1); let tail = o.split_off(k); o.extend(frac.bytes()); o.extend(tail); }
    if sub == 0 { clock::strftime(b" %Y", &tm, false, o); }
}
/// C's %g.
fn real(v: &str, f: [bool; 5], width: usize, prec: Option<usize>, o: &mut Vec<u8>) { num::format(&num::parse(v.as_bytes()).0, num::Flags { left: f[0], zero: f[1], plus: f[2], space: f[3], alt: f[4] }, width, prec, b'g', o) }
/// Only ASCII, without anything that could end a name.
fn escape(s: &[u8], o: &mut Vec<u8>) {
    for &c in s {
        match c { b' ' | b'"' | b'\\' => o.extend([b'\\', c]), 33..=126 => o.push(c), 7..=13 => o.extend([b'\\', b"abtnvfr"[c as usize - 7]]), _ => o.extend(format!("\\{:03o}", c).bytes()) }
    }
}
fn letter(kind: u32) -> u8 { match kind { 8 => b'f', 4 => b'd', 10 => b'l', 6 => b'b', 2 => b'c', 1 => b'p', 12 => b's', _ => b'U' } }

impl Find {
    /// A path; on a terminal, without what could disturb it.
    pub fn show(&self, to: usize, p: &[u8], o: &mut Vec<u8>) {
        if to != 0 || !self.o.tty { o.extend_from_slice(p); return; }
        let mut i = 0;
        while i < p.len() { let (c, n) = locale::decode(p, i, locale::cur(0).utf8); if printable(c) { o.extend_from_slice(&p[i..i + n]); } else { o.push(b'?'); } i += n; }
    }
    /// None if output ends for good.
    pub fn format(&self, v: &[P], to: usize, f: &File, w: &mut Worker, o: &mut Vec<u8>) -> Option<()> {
        for p in v {
            let (flags, width, prec, c, sub) = match p {
                P::Text(t) => { o.extend_from_slice(t); continue; }
                P::Stop => break,
                P::Field { flags, width, prec, c, sub } => (flags, *width, *prec, *c, *sub),
            };
            let from = o.len();
            let path = || f.path();
            // What needs no more than the folder.
            match c {
                b'p' => self.show(to, &path(), o),
                b'P' => { let p = path(); let k = if f.dir.depth == 0 { p.len() } else { f.root().len() }; let r = &p[k..]; self.show(to, r.strip_prefix(b"/").unwrap_or(r), o); }
                b'f' => { let p = path(); let k = base(&p).as_ptr() as usize - p.as_ptr() as usize; let mut r = &p[k..]; while let [x @ .., b'/', b'/'] = r { r = &p[k..k + x.len() + 1]; } self.show(to, r, o); }
                b'h' => {
                    let p = path();
                    let mut k = base(&p).as_ptr() as usize - p.as_ptr() as usize;
                    if k > 0 { k -= 1; self.show(to, &p[..k], o); } else if p.first() != Some(&b'/') { o.push(b'.'); }
                }
                b'H' => self.show(to, f.root(), o),
                b'd' => {
                    let n = f.dir.depth.to_string();
                    let n = [if flags[2] { "+" } else if flags[3] { " " } else { "" }, &"0".repeat(prec.unwrap_or(0).saturating_sub(n.len())), &n].concat();
                    if flags[1] && !flags[0] && prec.is_none() && n.len() < width { let k = n.len() - n.trim_start_matches(['+', ' ']).len(); o.extend(n[..k].bytes()); o.resize(o.len() + width - n.len(), b'0'); o.extend(n[k..].bytes()); } else { o.extend(n.bytes()); }
                }
                b'y' => { let k = f.kind(self, w); o.push(letter(k as u32)); }
                b'Y' => {
                    if f.kind(self, w) != 10 { let k = f.kind(self, w); o.push(letter(k as u32)); } else { o.push(match sys::stat_at(f.dir.fd, f.name0, true) { Ok(s) => letter(s.mode >> 12), Err(2 | 20) => b'N', Err(40) => b'L', Err(e) => { self.fail(w, &path(), e); b'?' } }); }
                }
                b'l' => if f.kind(self, w) == 10 { if let Some(t) = self.target(f) { self.show(to, &t, o); } },
                b'F' => o.extend(self.fs(f)),
                b'Z' => match self.context(f) { Ok(c) => o.extend(c), Err(e) => self.wrong(w, &[b"getfilecon failed: ", &named(&path()), b": ", &sys::strerr(e)]) },
                b'i' => o.extend(f.ino(self, w).to_string().bytes()),
                b'B' => if let Some(t) = birth(f.dir.fd, f.name0, f.follow) { stamp(t, sub, o); },
                _ => {
                    let Some(s) = f.stat(self, w) else { continue };
                    let n = |v: u64, o: &mut Vec<u8>| o.extend(v.to_string().bytes());
                    match c {
                        b'a' | b'A' | b'c' | b'C' | b't' | b'T' => stamp(time(f, &s, match c { b'a' | b'A' => Time::A, b'c' | b'C' => Time::C, _ => Time::M }).unwrap(), sub, o),
                        b'b' => n(s.blocks as u64, o), b'k' => n((s.blocks as u64).div_ceil(2), o), b's' => n(s.size as u64, o), b'n' => n(s.nlink, o), b'D' => n(s.dev, o), b'G' => n(s.gid as u64, o), b'U' => n(s.uid as u64, o),
                        b'u' => o.extend_from_slice(w.ids.user(s.uid)), b'g' => o.extend_from_slice(w.ids.group(s.gid)),
                        b'm' => { let m = format!("{:o}", s.mode & 0o7777); let n = if flags[1] && !flags[0] && prec.is_none() { width } else { prec.unwrap_or(0) }; let zeros = n.saturating_sub(m.len()).max((flags[4] && m != "0") as usize); o.resize(o.len() + zeros, b'0'); o.extend(m.bytes()); } b'M' => sys::perms(s.mode, true, o),
                        b'S' => if s.size == 0 { real(if s.blocks == 0 { "1" } else { "0" }, *flags, width, prec, o); } else { real(&format!("{}", s.blocks as f64 * 512.0 / s.size as f64), *flags, width, prec, o); },
                        _ => {}
                    }
                }
            }
            if let (Some(p), true) = (prec, !matches!(c, b'd' | b'm' | b'S')) { o.truncate(from + p.min(o.len() - from)); }
            let n = o.len() - from;
            if n < width { o.resize(from + width, b' '); if !flags[0] { o[from..].rotate_right(width - n); } }
        }
        Some(())
    }
    /// Like ls -dils. Columns grow when something doesn't fit.
    pub fn long(&self, to: usize, f: &File, w: &mut Worker, o: &mut Vec<u8>) {
        let Some(s) = f.stat(self, w) else { return };
        self.sink.with(|sink| {
            let r = &mut sink.room;
            let mut col = |k: usize, t: &[u8], left: bool, o: &mut Vec<u8>| { let n = t.len(); r.0[k] = r.0[k].max(n); let pad = r.0[k] - n; if !left { o.resize(o.len() + pad, b' '); } o.extend_from_slice(t); if left { o.resize(o.len() + pad, b' '); } o.push(b' '); };
            let n = |v: u64| v.to_string().into_bytes();
            col(0, &n(s.ino), false, o);
            col(1, &n(if rt::getenv(b"POSIXLY_CORRECT").is_some() { s.blocks as u64 } else { (s.blocks as u64).div_ceil(2) }), false, o);
            sys::perms(s.mode, true, o);
            o.push(b' ');
            col(2, &n(s.nlink), false, o);
            col(3, w.ids.user(s.uid), true, o);
            col(4, w.ids.group(s.gid), true, o);
            if matches!(s.mode & sys::S_IFMT, 0o020000 | 0o060000) {
                let d = s.rdev;
                let t = format!("{:3}, {:3}", d >> 8 & 0xfff | d >> 32 & !0xfff, d & 0xff | d >> 12 & 0xfff00);
                col(5, t.as_bytes(), false, o);
            } else { col(5, &n(s.size as u64), false, o); }
        });
        let now = sys::now(0).sec;
        clock::strftime(if s.mtime > now || s.mtime < now - 31556952 / 2 { b"%b %e  %Y " } else { b"%b %e %H:%M " }, &clock::local(s.mtime), locale::cur(2).iso, o);
        let name = |t: &[u8], o: &mut Vec<u8>| if to == 0 && self.o.tty { self.show(to, t, o) } else { escape(t, o) };
        name(&f.path(), o);
        if s.mode & sys::S_IFMT == 0o120000 { if let Some(t) = self.target(f) { o.extend_from_slice(b" -> "); name(&t, o); } }
        o.push(b'\n');
    }
}
/// The widths of -ls's columns so far.
pub struct Room([usize; 6]);
impl Default for Room { fn default() -> Room { Room([9, 6, 3, 8, 8, 8]) } }
