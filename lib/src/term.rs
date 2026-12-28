//! Compiled terminfo entries, including ncurses' 32-bit numbers and named extensions.
use crate::{fs, prelude::*, rt, sys};

pub struct Entry {
    data: Vec<u8>,
    flags: usize, numbers: usize, offsets: usize, strings: usize, end: usize, stride: usize,
}

fn word(d: &[u8], i: usize) -> usize { u16::from_le_bytes([d[i], d[i+1]]) as usize }
fn string(d: &[u8], i: usize) -> Option<&[u8]> {
    let tail = d.get(i..)?;
    Some(&tail[..rt::memchr(tail, 0)?])
}
fn align(i: usize) -> usize { (i+1) & !1 }

impl Entry {
    pub fn load(term: &[u8]) -> Option<Self> {
        if term.is_empty() || term.len() > 128 || term.contains(&b'/') { return None; }
        let home = rt::getenv(b"HOME").map(|p| [p, b"/.terminfo"].concat());
        let dirs = rt::getenv(b"TERMINFO_DIRS").into_iter().flat_map(|list| list.split(|&b| b == b':'))
            .map(|d| if d.is_empty() { b"/usr/share/terminfo" } else { d });
        let paths = rt::getenv(b"TERMINFO").into_iter().chain(home.as_deref()).chain(dirs)
            .chain([b"/etc/terminfo".as_slice(), b"/usr/share/terminfo"]);
        for dir in paths.filter(|s| !s.is_empty()) {
            if dir.starts_with(b"hex:") || dir.starts_with(b"b64:") { return None; }
            let file = match fs::regular(fs::CWD, &[dir, b"/", &term[..1], b"/", term].concat(), false) {
                Ok(file) => file,
                Err(sys::ENOENT) => continue,
                Err(_) => return None,
            };
            let size = file.stat().ok()?.size;
            if !(12..=32768).contains(&size) { return None; }
            let mut data = vec![0; size as usize];
            fs::pread(file.0, 0, &mut data).ok()?;
            let stride = match word(&data, 0) { 0o432 => 2, 0o1036 => 4, _ => return None };
            let flags = 12 + word(&data, 2);
            let numbers = align(flags + word(&data, 4));
            let offsets = numbers + stride*word(&data, 6);
            let strings = offsets + 2*word(&data, 8);
            let end = strings + word(&data, 10);
            if end > data.len() || flags <= 12 || data[flags-1] != 0 { return None; }
            return Some(Self { data, flags, numbers, offsets, strings, end, stride });
        }
        None
    }
    pub fn long_name(&self) -> &[u8] {
        self.data[12..self.flags-1].rsplit(|&c| c == b'|').next().unwrap()
    }
    pub fn flag(&self, n: usize) -> bool {
        n < word(&self.data, 4) && self.data[self.flags+n] == 1
    }
    pub fn number(&self, n: usize) -> i32 {
        if n >= word(&self.data, 6) { return -1; }
        let i = self.numbers + n*self.stride;
        let value = if self.stride == 2 { word(&self.data, i) as i16 as i32 }
            else { i32::from_le_bytes(self.data[i..i+4].try_into().unwrap()) };
        value.max(-1)
    }
    pub fn string(&self, n: usize) -> Option<&[u8]> {
        if n >= word(&self.data, 8) { return None; }
        string(&self.data[self.strings..self.end], word(&self.data, self.offsets+2*n))
    }
    /// An absent extension is empty. A malformed table needs the original reader.
    pub fn extended(&self, name: &[u8]) -> Option<&[u8]> {
        if self.data.len() <= align(self.end) { return Some(b""); }
        let d = &self.data[align(self.end)..];
        if d.len() < 10 { return None; }
        let (flags, numbers, strings) = (word(d, 0), word(d, 2), word(d, 4));
        let count = flags + numbers + strings;
        let values = align(10+flags) + numbers*self.stride;
        let names = values + strings*2;
        let start = names + count*2;
        let table = d.get(start..start+word(d, 8))?;
        // Name offsets start after the last non-cancelled string value.
        let mut end = 0;
        for i in (0..strings).rev() {
            let k = word(d, values+2*i);
            if k < 0xfffe { end = k + string(table, k)?.len() + 1; break; }
        }
        for i in 0..strings {
            let k = word(d, names+2*(flags+numbers+i));
            if string(table, end+k)? == name {
                let at = word(d, values+2*i);
                return if at < 0xfffe { string(table, at) } else { Some(b"") };
            }
        }
        Some(b"")
    }
}
