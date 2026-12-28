use super::*;
use socket::Socket;

fn status(s: &[u8], info: &mut Info) -> Result {
    if !s.starts_with(b"HTTP/") { return Err((1, b"Received HTTP/0.9 when not allowed".to_vec())); }
    let unsupported = || (1, b"Unsupported HTTP/1 subversion in response".to_vec());
    let Some((version, rest)) = s.split_once(|c| c.is_ascii_whitespace()) else { return Err(unsupported()); };
    let version = match version {
        b"HTTP/1.0" | b"HTTP/2.0" => &b"1"[..], b"HTTP/1.1" => b"1.1",
        b"HTTP/2" => return Err((8, b"Version mismatch (from HTTP/1 to HTTP/2)".to_vec())),
        _ => return Err(unsupported()),
    };
    let code = rest.trim_ascii_start().split(u8::is_ascii_whitespace).next().unwrap_or_default();
    if code.len() != 3 { return Err(unsupported()); }
    info.code = number(code).ok_or_else(unsupported)? as u32;
    info.version = version;
    info.headers = 0;
    info.content_type.clear();
    Ok(())
}
#[derive(Default)]
struct Body { length: Option<u64>, chunked: bool }
impl Body {
    fn field(&mut self, tx: &mut Transfer, line: &[u8]) -> Result {
        if line.contains(&0) { return Err((8, b"Nul byte in header".to_vec())); }
        let Some(i) = line.iter().position(|&c| c == b':') else { return Err((8, b"Header without colon".to_vec())); };
        let name = &line[..i];
        let value = line[i+1..].trim_ascii();
        if name.eq_ignore_ascii_case(b"Content-Length") {
            let invalid = || (8, b"Invalid Content-Length: value".to_vec());
            for n in value.split(|&c| c == b',') {
                let n = n.trim_ascii();
                if n.is_empty() || !n.iter().all(u8::is_ascii_digit) { return Err(invalid()); }
                let v = number(n).filter(|&x| x <= i64::MAX as u64);
                if self.length.is_some() && self.length != v { return Err(invalid()); }
                self.length = v;
            }
        } else if name.eq_ignore_ascii_case(b"Transfer-Encoding") {
            for name in value.split(|&c| c == b',').map(<[u8]>::trim_ascii) {
                if name.eq_ignore_ascii_case(b"chunked") { self.chunked = true; }
                else if !name.eq_ignore_ascii_case(b"identity") {
                    return Err((61, [b"Unsolicited Transfer-Encoding (".as_slice(), name, b") found"].concat()));
                }
            }
        } else if name.eq_ignore_ascii_case(b"Content-Type") {
            tx.info.content_type.clear();
            tx.info.content_type.extend(value);
        }
        tx.info.headers += 1;
        incoming(tx, line)
    }
}

fn incoming(tx: &mut Transfer, line: &[u8]) -> Result {
    tx.info.header += line.len();
    if tx.info.header > 307200 { return Err((100, b"Too large response headers".to_vec())); }
    tx.header(line)
}
fn empty() -> Error { (52, b"Empty reply from server".to_vec()) }
fn large() -> Error { (100, b"A value or data field grew larger than allowed".to_vec()) }
fn read_headers(s: &mut Socket, tx: &mut Transfer) -> Result<Body> {
    let (mut line, mut prev) = (vec![], vec![]);
    loop {
        if !s.line(&mut line, &mut tx.info)? {
            return if line.is_empty() { Err(empty()) } else { Err((1, b"Received HTTP/0.9 when not allowed".to_vec())) };
        }
        status(&line, &mut tx.info)?;
        incoming(tx, &line)?;
        let mut body = Body::default();
        loop {
            let got = s.line(&mut line, &mut tx.info)?;
            if got && !prev.is_empty() && matches!(line[0], b' ' | b'\t') {
                prev.truncate(prev.trim_ascii_end().len());
                if prev.len() + line.len() > 102400 { return Err(large()); }
                prev.push(b' ');
                prev.extend(line.trim_ascii_start());
                continue;
            }
            if !prev.is_empty() { body.field(tx, &prev)?; prev.clear(); }
            if !got { break; }
            if line == b"\n" || line == b"\r\n" { incoming(tx, &line)?; break; }
            core::mem::swap(&mut prev, &mut line);
        }
        if !matches!(tx.info.code, 100 | 102..=199) { return Ok(body); }
    }
}
fn chunked(s: &mut Socket, tx: &mut Transfer) -> Result {
    let mut line = vec![];
    let short = || (18, b"transfer closed with outstanding read data remaining".to_vec());
    let bad = || (56, b"Malformed encoding found in chunked-encoding".to_vec());
    loop {
        let got = s.line(&mut line, &mut tx.info)?;
        let n = line.iter().take_while(|c| c.is_ascii_hexdigit()).count();
        if n == 0 {
            let b = *line.first().ok_or_else(short)?;
            return Err((56, format!("chunk hex-length char not a hex digit: 0x{b:02x}").into_bytes()));
        }
        if !got { return Err(short()); }
        let length = u64::from_str_radix(core::str::from_utf8(&line[..n]).unwrap(), 16).ok()
            .filter(|v| *v <= i64::MAX as u64).ok_or_else(bad)?;
        if length == 0 { break; }
        if s.body(tx, length, None)? != 0 { return Err(short()); }
        let got = s.line(&mut line, &mut tx.info)?;
        if !got && line.is_empty() { return Err(short()); }
        if line != b"\n" && line != b"\r\n" { return Err(bad()); }
    }
    loop {
        if !s.line(&mut line, &mut tx.info)? { return Err(short()); }
        if line == b"\n" || line == b"\r\n" { return Ok(()); }
        tx.header(&line)?;
    }
}

pub fn receive(s: &mut Socket, tx: &mut Transfer) -> Result {
    let body = read_headers(s, tx)?;
    let code = tx.info.code;
    let http_error = || (22, format!("The requested URL returned error: {code}").into_bytes());
    if tx.opt.fail && code >= 400 { return Err(http_error()); }
    if !tx.opt.head && !matches!(code, 204 | 304) {
        if body.chunked { chunked(s, tx)?; }
        else {
            let left = s.body(tx, body.length.unwrap_or(u64::MAX), body.length)?;
            if body.length.is_some() && left != 0 {
                return Err((18, format!("end of response with {left} bytes missing").into_bytes()));
            }
        }
    }
    if tx.opt.fail_body && code >= 400 { return Err(http_error()); }
    Ok(())
}
