use super::*;

// term(5) puts max_colors at numeric capability 13, in 16- or 32-bit format.
fn supports_color(term: &[u8]) -> bool {
    if term.is_empty() || term.contains(&b'/') { return false; }
    let home = rt::getenv(b"HOME").map(|p| [p, b"/.terminfo"].concat());
    let dirs = rt::getenv(b"TERMINFO_DIRS").unwrap_or(b"").split(|&b| b == b':');
    let paths = rt::getenv(b"TERMINFO").into_iter().chain(home.as_deref()).chain(dirs)
        .chain([b"/etc/terminfo".as_slice(), b"/usr/share/terminfo"]);
    for dir in paths.filter(|s| !s.is_empty()) {
        let Ok(data) = sys::read_file(&[dir, b"/", &term[..1], b"/", term].concat()) else { continue };
        let word = |i| u16::from_le_bytes([data[i], data[i+1]]) as usize;
        if data.len() < 12 || word(6) <= 13 { return false; }
        let stride = match word(0) { 0o432 => 2, 0o1036 => 4, _ => return false };
        let offset = (13 + word(2) + word(4)) & !1;
        let i = offset + 13 * stride;
        return i + stride <= data.len() && if stride == 2 { word(i) as i16 > 0 }
            else { i32::from_le_bytes(data[i..i+4].try_into().unwrap()) > 0 };
    }
    false
}

pub(super) fn init(cfg: &mut Config, mode: Option<bool>, explicit: bool, scheme: Option<&[u8]>) {
    if cfg.json || cfg.props.is_empty() || mode == Some(false) { return; }
    let term = rt::getenv(b"TERM").unwrap_or_default();
    if mode.is_none() && (unsafe { sys::isatty(1) == 0 } || !explicit && rt::getenv(b"NO_COLOR").is_some() || !supports_color(term)) { return; }
    cfg.color = true;
    if explicit && scheme.is_none() { return; }
    let name = scheme.unwrap_or(b"column");
    if term.contains(&b'/') || name.contains(&b'/') { return; }
    let user = rt::getenv(b"XDG_CONFIG_HOME").map(<[u8]>::to_vec)
        .or_else(|| rt::getenv(b"HOME").map(|s| [s, b"/.config"].concat()));
    let user = user.map(|mut p| { p.extend(b"/terminal-colors.d/"); p });
    let Some(dir) = user.as_deref().into_iter().chain([b"/etc/terminal-colors.d/".as_slice()]).find(|p| sys::is_dir(p)) else { return; };
    let mut enabled = explicit;
    for parts in (0..4).rev() {
        let mut path = dir.to_vec();
        if parts & 2 != 0 { path.extend_from_slice(name); }
        if parts & 1 != 0 { path.push(b'@'); path.extend_from_slice(term); }
        if parts != 0 { path.push(b'.'); }
        let file = |suffix: &[u8]| [path.as_slice(), suffix].concat();
        if !enabled {
            enabled = sys::do_stat(&file(b"enable"), true).is_some();
            if !enabled && sys::do_stat(&file(b"disable"), true).is_some() { cfg.color = false; return; }
        }
        if scheme.is_some() && !name.is_empty() && cfg.scheme.is_empty() {
            if let Ok(data) = sys::read_file(&file(b"scheme")) { cfg.scheme = data; }
        }
    }
}

pub(super) fn set(out: &mut Vec<u8>, val: &[u8], scheme: Option<&[u8]>) {
    let code = if let Some(db) = scheme {
        let Some(code) = db.rsplit(|&b| b == b'\n').find_map(|line| {
            let mut fields = line.split(u8::is_ascii_whitespace).filter(|s| !s.is_empty());
            if fields.next()? == val && !val.starts_with(b"#") { fields.next() } else { None }
        }) else { return; };
        color(code, true)
    } else { color(val, false) };
    if !code.is_empty() { *out = code; }
}

fn color(s: &[u8], scheme: bool) -> Vec<u8> {
    let code: &[u8] = match s {
        b"black" => b"30", b"red" => b"31", b"green" => b"32", b"brown" => b"33", b"blue" => b"34",
        b"magenta" => b"35", b"cyan" => b"36", b"gray" | b"lightgray" => b"37", b"darkgray" => b"1;30", b"lightred" => b"1;31",
        b"lightgreen" => b"1;32", b"yellow" => b"1;33", b"lightblue" => b"1;34", b"lightmagenta" => b"1;35",
        b"lightcyan" => b"1;36", b"white" => b"1;37", b"reset" => b"0", b"bold" => b"1", b"halfbright" => b"2",
        b"blink" => b"5", b"reverse" => b"7", [b'a'..=b'z' | b'A'..=b'Z', ..] => return vec![],
        _ => s,
    };
    let nested = scheme && !s.first().is_some_and(u8::is_ascii_alphanumeric);
    let mut out = if nested { b"\x1b[\x1b[".to_vec() } else { b"\x1b[".to_vec() };
    let mut esc = false;
    for &b in code {
        if esc {
            let decoded = match b {
                b'a' => 7, b'b' => 8, b'e' => 27, b'f' => 12, b'n' => 10, b'r' => 13, b't' => 9,
                b'v' => 11, b'_' => 32, b'?' | b'\\' | b'#' => b, _ => { out.push(b'\\'); b }
            };
            out.push(decoded);
            esc = false;
        } else if b == b'\\' { esc = true; }
        else { out.push(b); }
    }
    if esc { out.push(b'\\'); }
    if nested { out.push(b'm'); }
    out.push(b'm');
    out
}
