use super::*;

fn scan(mut f: &[u8], mut part: impl FnMut(bool, &[u8]) -> bool) -> bool {
    while !f.is_empty() {
        let n = f.iter().position(|c| matches!(c, b'%' | b'\\')).unwrap_or(f.len());
        if n != 0 { part(false, &f[..n]); f = &f[n..]; continue; }
        let Some(&c) = f.get(1) else { return false; };
        if f[0] == b'\\' {
            let s: &[u8] = match c { b'n' => b"\n", b't' => b"\t", b'r' => b"\r", b'\\' => b"\\", _ => &f[..2] };
            part(false, s);
        } else if c == b'%' {
            part(false, b"%");
        } else if c == b'{' {
            let Some(i) = f.iter().position(|&b| b == b'}') else { return false };
            if !part(true, &f[2..i]) { return false; }
            f = &f[i+1..];
            continue;
        } else { return false; }
        f = &f[2..];
    }
    true
}

fn render(f: &[u8], tx: Option<&Transfer>, status: i32, message: &[u8]) -> bool {
    let mut fd = 1;
    let mut skip = false;
    let mut buf = vec![];
    let good = scan(f, |field, key| {
        if !field { if tx.is_some() && !skip { buf.extend(key); } return true; }
        macro_rules! val { ($t:ident, $i:ident, $value:expr) => {
            if let Some($t) = tx.filter(|_| !skip) { let $i = &$t.info; buf.extend($value); }
        } }
        macro_rules! num { ($i:ident, $value:expr) => { val!(t, $i, ($value).to_string().as_bytes()) } }
        match key {
            b"stdout" | b"stderr" => {
                if skip { return true; }
                if !buf.is_empty() { let _ = sys::write_all(fd, &buf); buf.clear(); }
                fd = if key == b"stderr" { 2 } else { 1 };
            }
            b"onerror" => skip = status == 0,
            b"http_code" | b"response_code" => val!(t, i, format!("{:03}", i.code).as_bytes()),
            b"http_connect" => val!(t, _i, b"000"),
            b"http_version" => val!(t, i, i.version),
            b"method" => val!(t, _i, t.opt.command()),
            b"scheme" => val!(t, i, i.scheme),
            b"url" => val!(t, i, &i.url),
            b"url_effective" => val!(t, i, &i.effective),
            b"filename_effective" => val!(t, _i, t.opt.output.filter(|p| *p != b"-").unwrap_or_default()),
            b"size_download" => num!(i, i.downloaded),
            b"size_upload" => num!(i, i.uploaded),
            b"size_request" => num!(i, i.request),
            b"size_header" => num!(i, i.header),
            b"num_headers" => num!(i, i.headers),
            b"num_connects" => num!(i, (i.connected != 0) as u8),
            b"num_redirects" | b"num_retries" | b"urlnum" | b"proxy_used" | b"ssl_verify_result" => val!(t, _i, b"0"),
            b"content_type" => val!(t, i, &i.content_type),
            b"remote_ip" => val!(t, i, &i.remote_ip),
            b"remote_port" => num!(i, if i.connected == 0 { -1 } else { i.remote_port as i32 }),
            b"exitcode" => val!(t, _i, status.to_string().as_bytes()),
            b"errormsg" => val!(t, _i, message),
            b"time_connect" | b"time_starttransfer" | b"time_total" | b"time_redirect" | b"time_appconnect" => {
                val!(t, i, {
                    let end = match key { b"time_connect" => i.connected, b"time_starttransfer" => i.first, b"time_total" => i.end, _ => 0 };
                    let us = (end - i.start).max(0) / 1000;
                    format!("{}.{:06}", us / 1_000_000, us % 1_000_000).into_bytes()
                });
            }
            b"speed_download" | b"speed_upload" => num!(i, {
                let bytes = if key == b"speed_download" { i.downloaded } else { i.uploaded as u64 };
                bytes.saturating_mul(1_000_000_000) / (i.end - i.start).max(1) as u64
            }),
            _ => return false,
        }
        true
    });
    if !buf.is_empty() { let _ = sys::write_all(fd, &buf); }
    good
}
pub fn supported(f: &[u8]) -> bool { f.is_empty() || render(f, None, 0, &[]) }
pub fn write(tx: &Transfer, status: i32, message: &[u8]) {
    if !tx.opt.format.is_empty() { render(tx.opt.format, Some(tx), status, message); }
}
