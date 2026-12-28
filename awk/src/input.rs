use super::*;
use alloc::rc::Rc;
use bare::{locale, regex::Regex, rt, sys};
use value::{Text, Value};

#[derive(Clone, Copy, Default)]
pub enum Sep { #[default] White, Byte(u8), Chars, Re(usize) }

pub struct Fields {
    pub data: Text, pub sep: Sep, pub at: usize, pub paragraph: bool, pub utf8: bool,
}
fn white(c: u8) -> bool { matches!(c, b' ' | b'\t' | b'\n') }
impl Fields {
    pub fn next(&mut self, re: &mut [Regex]) -> Option<Text> {
        let (a, end) = self.sep.cut(&self.data, &mut self.at, self.paragraph, self.utf8, re)?;
        Some(self.data.part(a, end))
    }
}
impl Sep {
    pub fn count(self, s: &[u8], mut at: usize, paragraph: bool, utf8: bool, re: &mut [Regex]) -> usize {
        if s.is_empty() || at > s.len() { return 0; }
        match self {
            Sep::White => {
                let (mut n, mut space) = (0, true);
                for &b in &s[at..] {
                    let next = white(b);
                    n += (space && !next) as usize;
                    space = next;
                }
                n
            }
            Sep::Byte(c) if !paragraph => 1 + rt::count(&s[at..], c),
            Sep::Chars => bare::pattern::char_count(&s[at..], utf8),
            _ => {
                let mut n = 0;
                while self.cut(s, &mut at, paragraph, utf8, re).is_some() { n += 1; }
                n
            }
        }
    }
    pub fn cut(self, s: &[u8], at: &mut usize, paragraph: bool, utf8: bool, re: &mut [Regex]) -> Option<(usize, usize)> {
        let mut a = *at;
        if s.is_empty() || a > s.len() { return None; }
        let end = match self {
            Sep::White => {
                while a < s.len() && white(s[a]) { a += 1; }
                if a == s.len() { *at = a; return None; }
                let mut i = a + 1;
                while i < s.len() && !white(s[i]) { i += 1; }
                *at = i + 1;
                i
            }
            Sep::Byte(c) => {
                let i = if paragraph { s[a..].iter().position(|&b| b == c || b == b'\n') } else { rt::memchr(&s[a..], c) };
                let end = i.map_or(s.len(), |k| a + k);
                *at = end + 1;
                end
            }
            Sep::Chars => {
                if a == s.len() { return None; }
                *at += locale::decode(s, a, utf8).1;
                *at
            }
            Sep::Re(r) => {
                let mut i = a;
                let (e, k) = loop {
                    let Some((x, y)) = re[r].find(s, i) else {
                        if i < s.len() { a = i; }
                        break (s.len(), s.len() + 1);
                    };
                    if x != y { break (x, y); }
                    if y == s.len() { break (y, y + 1); }
                    i = y + locale::decode(s, y, utf8).1;
                };
                *at = k;
                e
            }
        };
        Some((a, end))
    }
    pub fn last(self, s: &[u8], utf8: bool, re: &mut [Regex]) -> (usize, usize) {
        match self {
            Sep::White => {
                let mut b = s.len();
                while b > 0 && white(s[b - 1]) { b -= 1; }
                if b == 0 { return (0, s.len()); } // $NF is $0
                let mut a = b - 1;
                while a > 0 && !white(s[a - 1]) { a -= 1; }
                (a, b)
            }
            Sep::Byte(c) => (rt::memrchr(s, c).map_or(0, |i| i + 1), s.len()),
            _ => {
                let (mut i, mut last) = (0, (0, s.len()));
                while let Some(span) = self.cut(s, &mut i, false, utf8, re) { last = span; }
                last
            }
        }
    }
}

pub struct Record {
    pub line: Value,
    pub fields: Vec<Value>,
    pub rest: Fields,
    pub dirty: bool,
    pub nf: Option<usize>,
}
impl Record {
    pub fn new(utf8: bool) -> Self {
        Record { line: Value::Missing, fields: vec![], dirty: false, nf: None,
            rest: Fields { data: Text::new(vec![]), at: 0, sep: Sep::White, paragraph: false, utf8 } }
    }
    pub fn set(&mut self, line: Value, fs: Sep, paragraph: bool, conv: Spec) {
        self.fields.clear();
        self.dirty = false;
        self.nf = None;
        self.rest.at = 0;
        self.rest.data = match &line { Value::Input(t) | Value::Str(t) => t.clone(), _ => Text::new(line.bytes(conv).into_owned()) };
        self.rest.sep = fs;
        self.rest.paragraph = paragraph;
        self.line = line;
    }
    pub fn ensure(&mut self, n: usize, re: &mut [Regex]) {
        while self.fields.len() < n {
            let Some(v) = self.rest.next(re) else { self.nf = Some(self.fields.len()); break; };
            self.fields.push(Value::Input(v));
        }
    }
    pub fn count(&mut self, re: &mut [Regex]) -> usize {
        let f = &self.rest;
        *self.nf.get_or_insert_with(|| self.fields.len() + f.sep.count(&f.data, f.at, f.paragraph, f.utf8, re))
    }
    pub fn rebuild(&mut self, ofs: &[u8], fmt: Spec) {
        if !self.dirty { return; }
        let mut b = Vec::with_capacity(self.rest.data.len());
        for (i, f) in self.fields.iter().enumerate() {
            if i != 0 { b.extend_from_slice(ofs); }
            f.write(fmt, &mut b);
        }
        self.line = Value::string(b);
        self.dirty = false;
    }
}

pub struct Reader { fd: i32, data: Rc<Vec<u8>>, pos: usize, eof: bool }
impl Drop for Reader {
    fn drop(&mut self) { if self.fd > 0 { unsafe { sys::close(self.fd); } } }
}
impl Reader {
    pub fn new(fd: i32, eof: bool) -> Self { Self { fd, data: Rc::new(vec![]), pos: 0, eof } }
    fn fill(&mut self) -> Result<(), i32> {
        const BLOCK: usize = 64 << 10;
        if self.pos != 0 || Rc::strong_count(&self.data) > 1 {
            let rest = &self.data[self.pos..];
            let mut b = Vec::with_capacity(rest.len() + BLOCK);
            b.extend_from_slice(rest);
            self.data = Rc::new(b);
            self.pos = 0;
        }
        let b = Rc::get_mut(&mut self.data).unwrap();
        b.reserve(BLOCK);
        loop {
            let n = unsafe { sys::read(self.fd, b.as_mut_ptr().add(b.len()), BLOCK) };
            if n >= 0 {
                unsafe { b.set_len(b.len() + n as usize); }
                self.eof = n == 0;
                return Ok(());
            }
            if sys::errno() != sys::EINTR { return Err(sys::errno()); }
        }
    }
    fn take(&mut self, end: usize, next: usize) -> (Text, Text) {
        let t = Text { buf: self.data.clone(), start: self.pos, end };
        self.pos = next;
        (t, Text { buf: self.data.clone(), start: end, end: next })
    }
    pub fn next(&mut self, rs: Option<u8>, batch: bool) -> Result<Option<(Text, Text)>, i32> {
        let Some(c) = rs else { return self.paragraph(); };
        let mut scan = self.pos;
        loop {
            let find = if batch { rt::memrchr } else { rt::memchr };
            if let Some(i) = find(&self.data[scan..], c) { return Ok(Some(self.take(scan + i, scan + i + 1))); }
            let n = self.data.len();
            if self.eof { return Ok((self.pos < n).then(|| self.take(n, n))); }
            scan = n - self.pos;
            self.fill()?;
        }
    }
    fn paragraph(&mut self) -> Result<Option<(Text, Text)>, i32> {
        let mut i = 0;
        let mut newlines = 0;
        loop {
            while self.pos + i < self.data.len() {
                if self.data[self.pos + i] == b'\n' {
                    if i == 0 { self.pos += 1; continue; }
                    newlines += 1;
                } else if newlines >= 2 { break; }
                else { newlines = 0; }
                i += 1;
            }
            if self.eof || self.pos + i < self.data.len() {
                let end = self.pos + i;
                return Ok((i != 0).then(|| self.take(end - newlines, end)));
            }
            self.fill()?;
        }
    }
}
