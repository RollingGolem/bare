use super::*;

#[derive(Default)]
pub(super) struct Options {
    pub url: Arg, pub silent: bool, pub errors: bool, pub no_meter: bool, pub fail: bool, pub fail_body: bool,
    pub head: bool, pub include: bool, pub follow: bool, pub get: bool, pub unbuffered: bool,
    pub output: Option<Arg>, pub dump: Option<Arg>, pub range: Option<Arg>, pub format: Arg,
    pub agent: Option<Arg>, pub method: Option<Arg>, pub data: Option<Arg>, pub headers: Vec<Arg>,
    pub timeout: i64, pub connect: i64, pub family: u8, pub globoff: bool, pub http10: bool, pub warn_range: bool,
}

fn env(key: &[u8]) -> Option<Arg> { rt::getenv(key).filter(|v| !v.is_empty()) }
fn configured() -> bool {
    let exists = |dir: &[u8], name: &[u8]| {
        sys::do_stat(&[dir, name].concat(), true).is_some() || !matches!(sys::errno(), 2 | 20)
    };
    env(b"CURL_HOME").is_some_and(|d| exists(d, b"/.curlrc"))
        || env(b"XDG_CONFIG_HOME").is_some_and(|d| exists(d, b"/curlrc"))
        || env(b"HOME").is_none_or(|d| exists(d, b"/.curlrc"))
}

pub(super) fn number(v: &[u8]) -> Option<u64> {
    if v.is_empty() || !v.iter().all(u8::is_ascii_digit) { return None; }
    core::str::from_utf8(v).ok()?.parse().ok()
}
fn seconds(v: &[u8]) -> Option<i64> {
    let mut fields = v.split(|&c| c == b'.');
    let integer = fields.next()?;
    let mut ms = number(integer)?.checked_mul(1000)?;
    if let Some(fraction) = fields.next() {
        if fraction.len() > 3 || fields.next().is_some() { return None; }
        ms = ms.checked_add(number(fraction)? * 10u64.pow(3 - fraction.len() as u32))?;
    }
    if ms > i32::MAX as u64 { return None; }
    Some(ms as i64)
}
fn put(slot: &mut Option<Arg>, s: Arg) -> Option<()> {
    if s.is_empty() || slot.replace(s).is_some() { return None; }
    Some(())
}

impl Options {
    pub fn parse(args: &[Arg]) -> Option<Self> {
        let mut out = Self::default();
        let mut iter = args[1..].iter().copied();
        let mut done = false;
        while let Some(v) = iter.next() {
            if done || !v.starts_with(b"-") {
                if v.is_empty() || !out.url.is_empty() { return None; }
                out.url = v;
                continue;
            }
            if v == b"--" { done = true; continue; }
            let mut rest = if let Some(key) = v.strip_prefix(b"--") {
                match key {
                    b"silent" => &b"s"[..], b"show-error" => b"S", b"disable" => b"q",
                    b"no-progress-meter" => { out.no_meter = true; continue; }
                    b"fail-with-body" => { out.fail_body = true; continue; }
                    b"connect-timeout" => { out.connect = seconds(iter.next()?)?; continue; }
                    b"url" => { if !out.url.is_empty() { return None; } out.url = iter.next()?; continue; }
                    b"fail" => b"f", b"head" => b"I", b"show-headers" | b"include" => b"i",
                    b"location" => b"L", b"get" => b"G", b"globoff" => b"g", b"no-buffer" => b"N",
                    b"output" => b"o", b"dump-header" => b"D", b"write-out" => b"w", b"range" => b"r",
                    b"request" => b"X", b"user-agent" => b"A", b"max-time" => b"m",
                    b"data" | b"data-raw" | b"data-binary" => b"d", b"header" => b"H", b"ipv4" => b"4", b"ipv6" => b"6",
                    b"http1.0" => b"0", b"http1.1" => { out.http10 = false; continue; }
                    _ => return None,
                }
            } else { v.get(1..).filter(|s| !s.is_empty())? };
            while let Some((&c, r)) = rest.split_first() {
                rest = r;
                let value = if b"oDwrXAmdH".contains(&c) {
                    let t = if r.is_empty() { iter.next()? } else { rest = b""; r };
                    if t.is_empty() { return None; }
                    t
                } else { b"" };
                match c {
                    b'q' => (), b's' => out.silent = true, b'S' => out.errors = true, b'f' => out.fail = true,
                    b'I' => out.head = true, b'i' => out.include = true, b'L' => out.follow = true,
                    b'G' => out.get = true, b'g' => out.globoff = true, b'N' => out.unbuffered = true,
                    b'4' | b'6' => out.family = c, b'0' => out.http10 = true,
                    b'o' => put(&mut out.output, value)?, b'D' => put(&mut out.dump, value)?,
                    b'r' => {
                        out.warn_range = !out.silent && !value.contains(&b'-');
                        put(&mut out.range, value)?;
                    }
                    b'w' => out.format = value,
                    b'X' => put(&mut out.method, value)?, b'A' => put(&mut out.agent, value)?,
                    b'm' => out.timeout = seconds(value)?,
                    b'd' if !value.starts_with(b"@") => put(&mut out.data, value)?,
                    b'H' if !value.starts_with(b"@") => out.headers.push(value),
                    _ => return None,
                }
            }
        }
        if out.url.is_empty() || !out.silent && !out.no_meter || out.fail && out.fail_body
            || out.head && !out.get && out.data.is_some() || out.format.starts_with(b"@")
            || out.url.iter().any(|&b| !(33..=126).contains(&b))
            || !out.globoff && out.url.iter().any(|c| b"{}\\".contains(c))
            || !args.get(1).is_some_and(|a| a.starts_with(b"-q") || *a == b"--disable") && configured()
            || (0..3).any(|fd| unsafe { sys::fcntl(fd, sys::F_GETFD, 0) < 0 })
            || matches!(out.output, None | Some(b"-")) && !out.head && unsafe { sys::isatty(1) != 0 } { return None; }
        Some(out)
    }
    pub fn command(&self) -> Arg {
        self.method.unwrap_or(if self.head { b"HEAD" } else if self.data.is_some() && !self.get { b"POST" } else { b"GET" })
    }
    pub fn proxy(&self) -> bool {
        [b"http_proxy".as_slice(), b"all_proxy", b"ALL_PROXY"].iter().any(|name| env(name).is_some())
    }
}
