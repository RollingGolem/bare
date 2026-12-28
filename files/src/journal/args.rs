use super::*;
use bare::regex::{Mode, Regex, Syn, Whole};

#[derive(Default, PartialEq)]
pub(super) enum Action { #[default] Show, Boots, Usage }
#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Boot { #[default] All, Current, Offset(i32), Id(u128) }
#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Format { #[default] Short, Precise, Iso, IsoPrecise, Unix, Monotonic, Full, Cat }

#[derive(Default)]
pub(super) struct Query {
    pub action: Action, pub format: Format, pub quiet: bool, pub utc: bool, pub no_host: bool,
    pub kernel: bool, pub boot: Boot, pub since: u64, pub until: u64,
    pub lines: Option<usize>, pub oldest: bool, pub reverse: bool, pub grep: Option<Regex>,
    pub units: Vec<Vec<u8>>, pub user_units: Vec<Vec<u8>>, pub tags: Vec<&'static [u8]>,
    pub priority: Option<u8>, pub uid: u32,
    system: bool, user: bool, own: Vec<u8>,
}
impl Query {
    pub fn user_only(&self) -> bool { self.user && !self.system }
    pub fn wants(&self, kind: &[u8]) -> bool {
        !self.system && !self.user || self.system && kind == b"system" || self.user && kind == self.own
    }
    pub fn tail(&self) -> bool { self.lines.is_some() && !self.oldest }
    pub fn parse(args: &[&'static [u8]]) -> Option<Self> {
        if fs::privileged() || args.is_empty() || args.len() > 128 || unsafe { sys::isatty(1) != 0 || (0..3).any(|i| sys::fcntl(i, sys::F_GETFD, 0) < 0) }
            || [b"NOTIFY_SOCKET".as_slice(), b"LISTEN_PID", b"LISTEN_FDS", b"SYSTEMD_VARLINK_LISTEN",
                b"SYSTEMD_LOG_LEVEL", b"SYSTEMD_LOG_TARGET", b"SYSTEMD_LOG_COLOR",
                b"SYSTEMD_LOG_LOCATION", b"SYSTEMD_LOG_TIME", b"SYSTEMD_LOG_TID", b"TZDIR", b"POSIXLY_CORRECT"]
                .iter().any(|k| rt::getenv(k).is_some())
            || [b"SYSTEMD_COLORS".as_slice(), b"SYSTEMD_URLIFY"].iter().any(|k| rt::getenv(k).is_some_and(|v| !matches!(v, b"0"|b"no"|b"false"))) { return None; }
        timezone()?;
        let uid = unsafe { sys::getuid() };
        let own = [b"user-", digits(uid as u64, &mut [0; 20])].concat();
        let mut q = Query { uid, own, until: u64::MAX, ..Self::default() };
        let mut args = args[1..].iter().copied().peekable();
        let (mut boot, mut no_pager, mut pattern, mut case) = (false, false, None, None);
        let mut short: &[u8] = b"";
        while !short.is_empty() || args.peek().is_some() {
            let (key, mut attached) = if short.is_empty() && args.peek()?.starts_with(b"--") {
                let s = &args.next()?[2..];
                let (name, v) = sys::find_byte(s, b'=').map_or((s, None), |i| (&s[..i], Some(&s[i+1..])));
                if name.len() < 2 { return None; }
                (name, v)
            } else {
                if short.is_empty() { short = args.next()?.strip_prefix(b"-")?; }
                let (key, rest) = short.split_at_checked(1)?;
                short = rest;
                (key, (b"butSUnpgo".contains(&key[0]) && !rest.is_empty()).then(|| core::mem::take(&mut short)))
            };
            let mut arg = || attached.take().or_else(|| args.next());
            match key {
                b"user" => q.user = true,
                b"system" => q.system = true,
                b"user-unit" => q.user_units.push(unit(arg()?)?),
                b"no-pager" => no_pager = true,
                b"list-boots" if q.action == Action::Show => q.action = Action::Boots,
                b"disk-usage" if q.action == Action::Show => q.action = Action::Usage,
                b"utc" => q.utc = true,
                b"case-sensitive" => case = Some(match attached.take().unwrap_or(b"yes") {
                    b"yes"|b"true"|b"1" => true, b"no"|b"false"|b"0" => false, _ => return None,
                }),
                b"k" | b"dmesg" => q.kernel = true,
                b"q" | b"quiet" => q.quiet = true,
                b"r" | b"reverse" => q.reverse = true,
                b"W" | b"no-hostname" => q.no_host = true,
                b"l" | b"full" => (),
                b"S" | b"since" => q.since = timestamp(arg()?)?,
                b"U" | b"until" => q.until = timestamp(arg()?)?,
                b"g" | b"grep" => pattern = Some(arg()?),
                b"u" | b"unit" => q.units.push(unit(arg()?)?),
                b"t" | b"identifier" => { let tag = arg()?; if tag.is_empty() || tag.len() > 255 { return None; } q.tags.push(tag); }
                b"p" | b"priority" => q.priority = Some(match arg()? {
                    b"emerg"|b"0" => 0, b"alert"|b"1" => 1, b"crit"|b"2" => 2, b"err"|b"3" => 3,
                    b"warning"|b"4" => 4, b"notice"|b"5" => 5, b"info"|b"6" => 6, b"debug"|b"7" => 7,
                    _ => return None,
                }),
                b"b" | b"boot" if !boot => {
                    boot = true;
                    let v = attached.take().or_else(|| args.next_if(|v| !v.starts_with(b"-") || v.get(1).is_some_and(u8::is_ascii_digit))).unwrap_or(b"0");
                    q.boot = if v == b"all" { Boot::All } else if let Some(x) = id(v) {
                        if x == 0 { return None; }
                        Boot::Id(x)
                    } else {
                        let n = int(v.strip_prefix(b"-").or_else(|| v.strip_prefix(b"+")).unwrap_or(v))?;
                        if n == 0 { Boot::Current } else { Boot::Offset(if v[0] == b'-' { -n } else { n }) }
                    };
                }
                b"n" | b"lines" => {
                    let n = attached.take().or_else(|| args.next_if(|s| !s.starts_with(b"-"))).unwrap_or(b"10");
                    q.oldest = n.starts_with(b"+");
                    q.lines = if n == b"all" { None } else { Some(int(n.strip_prefix(b"+").unwrap_or(n))? as usize) };
                }
                b"o" | b"output" => {
                    q.format = match arg()? {
                        b"short" => Format::Short, b"short-precise" => Format::Precise,
                        b"short-iso" => Format::Iso, b"short-iso-precise" => Format::IsoPrecise,
                        b"short-unix" => Format::Unix, b"short-monotonic" => Format::Monotonic,
                        b"short-full" => Format::Full, b"cat" => Format::Cat, _ => return None,
                    };
                    q.quiet |= q.format == Format::Cat;
                }
                _ => return None,
            }
            if attached.is_some() { return None; }
        }
        let pager = rt::getenv(b"SYSTEMD_PAGER").or_else(|| rt::getenv(b"PAGER"));
        // systemd can also start a pager when both output FDs refer to /dev/null.
        if !no_pager && (pager.is_some_and(|s| !matches!(s, b""|b"cat")) || rt::getenv(b"SYSTEMD_PAGERSECURE").is_some()
            || rt::getenv(b"TERM").is_some_and(|s| s != b"dumb") && fs::kind(&sys::do_fstat(1)?) == 0o020000)
            || q.since > q.until || q.oldest && q.reverse || q.units.len()+q.user_units.len()+q.tags.len() > 16 { return None; }
        if q.kernel && !boot { q.boot = Boot::Current; }
        if q.user_only() { q.user_units.append(&mut q.units); }
        if let Some(p) = pattern {
            if p.len() > 512 || !p.is_ascii() || p.iter().any(|c| b"{}[]".contains(c)) { return None; }
            let body = p.strip_prefix(b"(?i)").unwrap_or(p);
            if body.windows(2).any(|s| s == b"(?" || s == b"(*" || s[0] == b'\\' && s[1].is_ascii_alphanumeric()) { return None; }
            let icase = !case.unwrap_or_else(|| p.iter().any(u8::is_ascii_uppercase));
            let mode = Mode { utf8: false, coll: bare::locale::Coll::Code, icase };
            let mut re = Regex::any(&[p], mode, Syn::Perl, Whole::No).ok()?;
            if p.contains(&b'$') { re.last(); }
            q.grep = Some(re);
            q.reverse |= q.tail();
        }
        Some(q)
    }
}
fn timezone() -> Option<()> {
    let path = match rt::getenv(b"TZ") {
        Some(b""|b"UTC0"|b"GMT0") => return Some(()),
        Some(s) if !s.starts_with(b"/") && s.iter().all(|c| c.is_ascii_alphanumeric() || b"/_+-".contains(c))
            => [b"/usr/share/zoneinfo/", s].concat(),
        Some(_) => return None,
        None => b"/etc/localtime".to_vec(),
    };
    let file = match fs::regular(fs::CWD, &path, false) {
        Ok(f) => f,
        Err(sys::ENOENT) if path == b"/etc/localtime" => { time::set_tz(Some(b"UTC0".to_vec())); return Some(()); }
        _ => return None,
    };
    let mut magic = [0; 4];
    if !(44..=1<<24).contains(&file.stat().ok()?.size) { return None; }
    fs::pread(file.0, 0, &mut magic).ok()?;
    (&magic == b"TZif").then_some(())
}
fn int(s: &[u8]) -> Option<i32> {
    if s.len() > 1 && s[0] == b'0' { return None; }
    i32::try_from(number(s)?).ok()
}
fn unit(s: &[u8]) -> Option<Vec<u8>> {
    if s.is_empty() || s[0] == b'@' || s.len() > 247 || !s.iter().all(|c| c.is_ascii_alphanumeric() || b"-_.:@".contains(c)) { return None; }
    Some(if matches!(s.rsplit(|&c| c == b'.').next()?, b"service"|b"socket"|b"target"|b"timer"|b"path"|b"slice"|b"scope"|b"mount"|b"automount"|b"swap"|b"device") && s.contains(&b'.') {
        s.to_vec()
    } else { [s, b".service"].concat() })
}

fn fraction(s: &[u8]) -> Option<u64> {
    if s.len() > 6 { return None; }
    Some(number(s)? * 10_u64.pow(6-s.len() as u32))
}
fn duration(s: &[u8]) -> Option<u64> {
    let k = s.iter().position(|c| !c.is_ascii_digit() && *c != b'.').unwrap_or(s.len());
    let unit = match s[k..].trim_ascii_start() {
        b""|b"s"|b"sec"|b"second"|b"seconds" => 1,
        b"m"|b"min"|b"minute"|b"minutes" => 60,
        b"h"|b"hr"|b"hour"|b"hours" => 3600,
        b"d"|b"day"|b"days" => 86400,
        b"w"|b"week"|b"weeks" => 604800,
        b"ms"|b"msec" => return number(&s[..k])?.checked_mul(1000),
        b"us"|b"usec" => return number(&s[..k]),
        _ => return None,
    };
    let mut parts = s[..k].splitn(2, |&c| c == b'.');
    let whole = number(parts.next()?)?.checked_mul(USEC)?;
    let us = if let Some(sub) = parts.next() { fraction(sub)? } else { 0 };
    whole.checked_add(us)?.checked_mul(unit)
}

fn timestamp(s: &[u8]) -> Option<u64> {
    if let Some(t) = s.strip_prefix(b"@") { return duration(t).filter(|&n| n < 1 << 55); }
    let clock = sys::now(0);
    let now = clock.sec as u64 * USEC + clock.nsec as u64 / 1000;
    if s == b"now" { return Some(now); }
    if let Some(t) = s.strip_prefix(b"-").or_else(|| s.strip_suffix(b" ago")) { return now.checked_sub(duration(t)?); }
    if let Some(t) = s.strip_prefix(b"+") { return now.checked_add(duration(t)?).filter(|&n| n < 1 << 55); }
    let (s, offset) = if let Some(t) = s.strip_suffix(b"Z").or_else(|| s.strip_suffix(b" UTC")) {
        (t, Some(0))
    } else if let [date @ .., sign @ (b'+'|b'-'), a, b, b':', c, d] = s {
        let (h, m) = (number(&[*a, *b])?, number(&[*c, *d])?);
        if h >= 24 || m >= 60 { return None; }
        let delta = ((h*60 + m)*60) as i64;
        (date.strip_suffix(b" ").unwrap_or(date), Some(if *sign == b'-' { -delta } else { delta }))
    } else { (s, None) };
    let mut date = time::local(clock.sec);
    if offset.is_some() && s.get(4) != Some(&b'-') { return None; }
    let mut seconds = 0;
    let mut micros = 0;
    match s {
        b"today" => (),
        b"yesterday" => date.mday -= 1,
        b"tomorrow" => date.mday += 1,
        _ => {
            let n = |v: &[u8]| number(v).and_then(|n| i32::try_from(n).ok());
            let mut t = s;
            if s.len() >= 10 && s[4] == b'-' && s[7] == b'-' {
                date.year = n(&s[..4])? - 1900;
                date.mon = n(&s[5..7])? - 1;
                date.mday = n(&s[8..10])?;
                if !(70..=1200).contains(&date.year) || !(0..=11).contains(&date.mon) ||
                    !(1..=time::month(date.year as i64+1900, date.mon as i64+1) as i32).contains(&date.mday) { return None; }
                t = match &s[10..] { [] => b"", [b' '|b'T', tail @ ..] if !tail.is_empty() => tail, _ => return None };
            } else if s.is_empty() { return None; }
            if !t.is_empty() {
                if t.len() < 5 || t[2] != b':' { return None; }
                let (h, m) = (n(&t[..2])?, n(&t[3..5])?);
                let mut sec = 0;
                if t.len() != 5 {
                    if t.len() < 8 || t[5] != b':' { return None; }
                    sec = n(&t[6..8])?;
                    if t.len() > 8 { micros = fraction(t[8..].strip_prefix(b".")?)?; }
                }
                if h >= 24 || m >= 60 || sec >= 60 { return None; }
                seconds = i64::from(h*3600+m*60+sec);
            }
        }
    }
    let (y, m, d) = (date.year as i64+1900, date.mon as i64+1, date.mday as i64);
    let t = if let Some(off) = offset { time::utc(y,m,d,seconds) - off } else {
        let local = time::epoch(y,m,d,seconds);
        if time::local(local-7200).gmtoff != time::local(local+7200).gmtoff { return None; }
        local
    };
    Some(u64::try_from(t).ok()? * USEC + micros)
}
