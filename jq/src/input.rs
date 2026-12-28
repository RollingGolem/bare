use super::*;
use core::result::Result as R;

pub struct Input {
    pub raw: bool,
    pub slurp: bool,
    pub stream_errors: bool,
    pub files: Vec<&'static [u8]>,
    pub name: Option<&'static [u8]>,
    pub line: usize,
    pub failed: bool,
    pub json: json::Json,
    file: usize,
    fd: i32,
    buf: Vec<u8>,
    pos: usize,
    end: usize,
    done: bool,
}

impl Input {
    pub fn new() -> Self {
        Self { raw:false, slurp:false, stream_errors:false, files:vec![], name:None, line:0, failed:false, json:json::Json::default(),
            file:0, fd:-1, buf:vec![], pos:0, end:0, done:false }
    }
    fn open(&mut self) -> bool {
        if self.files.is_empty() { self.files.push(b"-"); }
        while let Some(&name) = self.files.get(self.file) {
            self.file += 1;
            self.line = 0;
            if name == b"-" { self.name = Some(b"<stdin>"); self.fd = 0; return true; }
            self.name = Some(name);
            self.fd = unsafe { sys::open(sys::cstr(name).as_ptr(),sys::O_RDONLY | sys::O_CLOEXEC,0) };
            if self.fd >= 0 { return true; }
            message(&[b"error: Could not open file ",name,b": ",&sys::strerr(sys::errno())]);
            self.failed = true;
        }
        false
    }
    fn more(&mut self) -> bool {
        if self.pos < self.end { return true; }
        // jq updates input_line_number on reading a newline, up to 4091 bytes ahead.
        const PART:usize = 4091;
        loop {
            let s = &self.buf[self.pos..];
            if let Some(i) = rt::memchr(&s[..s.len().min(PART)],b'\n') {
                self.line += 1; self.end = self.pos + i + 1; return true;
            }
            if s.len() >= PART { self.end = self.pos+PART; return true; }
            let len = s.len();
            if self.fd < 0 && !self.open() { return false; }
            if len > 0 { self.buf.copy_within(self.pos..,0); }
            self.buf.truncate(len);
            self.pos = 0; self.end = 0;
            if self.buf.capacity() == 0 { self.buf.reserve(32768); }
            let n = unsafe { sys::read(self.fd,self.buf.as_mut_ptr().add(len),self.buf.capacity()-len) };
            if n < 0 {
                let e = sys::errno();
                if e == sys::EINTR { continue; }
                message(&[b"error: ",&sys::strerr(e)]); self.failed = true;
            }
            if n <= 0 {
                if self.fd != 0 { unsafe { sys::close(self.fd); } }
                self.fd = -1;
                if len > 0 { self.end = len; return true; }
            } else { unsafe { self.buf.set_len(len+n as usize); } }
        }
    }
    fn read_raw(&mut self) -> Option<V> {
        let mut buf = vec![];
        while self.more() {
            let s = &self.buf[self.pos..self.end]; self.pos = self.end;
            if !self.slurp {
                if let Some(line) = s.strip_suffix(b"\n") {
                    if buf.is_empty() { return Some(V::Str(text(line))); }
                    buf.extend_from_slice(line); return Some(V::Str(text(&buf)));
                }
            }
            buf.extend_from_slice(s);
        }
        (self.slurp || !buf.is_empty()).then(|| V::Str(text(&buf)))
    }
    fn read_json(&mut self,top:bool) -> R<Option<V>,String> {
        loop {
            let eof = !self.json.has_end() && !self.more();
            let mut data = &self.buf[self.pos..self.end];
            let v = self.json.next(&mut data,eof);
            self.pos = self.end - data.len();
            match v {
                Ok(None) if !eof => (),
                Err(e) => {
                    if !self.json.seq { self.pos = self.end; }
                    let event = (self.stream_errors && e != "Malformed BOM").then(|| V::array(vec![V::s(&e),self.json.path()]));
                    self.json.reset();
                    if event.is_some() { return Ok(event); }
                    if !top || !self.json.seq { return Err(e); }
                    message(&[b"ignoring parse error: ",e.as_bytes()]);
                }
                _ => return v,
            }
        }
    }
    pub fn next(&mut self,top:bool) -> R<Option<V>,String> {
        if self.done { return Ok(None); }
        if self.slurp { self.done = true; }
        if self.raw { return Ok(self.read_raw()); }
        if !self.slurp { return self.read_json(top); }
        let mut rows = vec![];
        while let Some(v) = self.read_json(top)? { rows.push(v); }
        Ok(Some(V::array(rows)))
    }
}
