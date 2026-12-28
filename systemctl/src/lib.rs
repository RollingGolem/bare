//! Non-interactive reads of public state on the local systemd bus.
#![no_std]
#[macro_use] extern crate alloc;
use bare::{cli, fs, locale, num::digits, prelude::*, rt, sys};

mod bus;
mod units;

type Arg = &'static [u8];
const PROPERTIES: &[Arg] = &[b"Id", b"Following", b"Description", b"LoadState", b"ActiveState", b"SubState", b"Job"];

#[derive(Default, PartialEq)]
enum Verb { #[default] List, Active, Show }
#[derive(Default, PartialEq)]
enum Selection { #[default] Names, Patterns, Sorted }
#[derive(Default)]
struct Options {
    verb: Verb, selection: Selection, user: bool, quiet: bool, plain: bool, all: bool, legend: bool, value: bool,
    types: Vec<Arg>, states: Vec<Arg>, props: Vec<Arg>, names: Vec<Vec<u8>>,
}

fn unit_type(s: &[u8]) -> bool {
    matches!(s, b"service"|b"socket"|b"target"|b"device"|b"mount"|b"automount"|b"swap"|b"timer"|b"path"|b"slice"|b"scope")
}

fn unit_char(b: &u8) -> bool { b.is_ascii_alphanumeric() || b"@_:.-\\".contains(b) }
fn wildcard(b: &u8) -> bool { matches!(b, b'*' | b'?') }

fn word(s: &[u8]) -> bool {
    s.len() <= 64 && s.first().is_some_and(u8::is_ascii_lowercase) && s.iter().all(|b| b.is_ascii_lowercase() || *b == b'-')
}

fn boolean(s: &[u8]) -> Option<bool> {
    match s {
        b"yes"|b"true"|b"1" => Some(true), b"no"|b"false"|b"0" => Some(false), _ => None,
    }
}

fn parse(args: &[Arg]) -> Option<Options> {
    if args.is_empty() || args.len() > 64 || args.iter().any(|s| s.len() > 1024) { return None; }
    let mut opt = Options::default();
    let (mut verb, mut scope, mut legend) = (None, None, None);
    let mut words = args[1..].iter().copied();
    let mut options = true;
    while let Some(s) = words.next() {
        if !options || !s.starts_with(b"-") {
            if verb.is_none() { verb = Some(s); }
            else { opt.names.push(s.to_vec()); }
            continue;
        }
        let (key, mut value) = if s.starts_with(b"--") {
            sys::find_byte(s, b'=').map_or((s, None), |k| (&s[..k], Some(&s[k+1..])))
        } else if s.len() > 2 && b"pPt".contains(&s[1]) {
            (&s[..2], Some(&s[2..]))
        } else { (s, None) };
        let mut arg = || value.take().or_else(|| words.next());
        match key {
            b"--" => options = false,
            b"--user"|b"--system" if scope.is_none_or(|v| v == key) => scope = Some(key),
            b"--no-pager"|b"--no-ask-password"|b"--full"|b"-l" => (),
            b"--quiet"|b"-q" => opt.quiet = true,
            b"--all"|b"-a" => opt.all = true,
            b"--plain" => opt.plain = true,
            b"--no-legend" => legend = Some(false),
            b"--legend" => legend = Some(boolean(arg()?)?),
            b"--type"|b"-t" => opt.types.extend(arg()?.split(|&b| b == b',')),
            b"--state" => opt.states.extend(arg()?.split(|&b| b == b',')),
            b"--failed" => opt.states.push(b"failed"),
            b"--value" => opt.value = true,
            b"--property"|b"-p"|b"-P" => {
                opt.value |= key == b"-P";
                opt.props.extend(arg()?.split(|&b| b == b','));
            }
            _ => return None,
        }
        if value.is_some() || opt.types.len() + opt.states.len() + opt.props.len() > 32 { return None; }
    }
    opt.user = scope == Some(b"--user".as_slice());
    opt.legend = legend.unwrap_or(!opt.quiet);
    opt.verb = match verb {
        Some(b"is-active") if !opt.names.is_empty() => Verb::Active,
        Some(b"show") if !opt.props.is_empty() => Verb::Show,
        None | Some(b"list-units") => Verb::List,
        _ => return None,
    };
    if opt.verb != Verb::Show && (opt.value || !opt.props.is_empty()) { return None; }
    if opt.types.iter().any(|s| !unit_type(s)) || opt.states.iter().any(|&s| !word(s) || s == b"help") { return None; }
    if opt.verb != Verb::List && (opt.plain || legend.is_some()) { return None; }
    let filtered = !opt.types.is_empty() || !opt.states.is_empty();
    opt.selection = if opt.verb == Verb::List || opt.names.is_empty() && filtered {
        Selection::Sorted
    } else if !opt.names.is_empty() && opt.names.iter().all(|s| s.iter().any(wildcard)) {
        Selection::Patterns
    } else if !filtered { Selection::Names } else { return None };

    for name in &mut opt.names {
        if name.is_empty() || name.len() > 255 || !name.iter().all(|b| unit_char(b)
            || opt.selection != Selection::Names && wildcard(b)) { return None; }
        if opt.selection != Selection::Names { continue; }
        // A bare number passed to show denotes a job. Never reinterpret it as a service.
        if opt.verb == Verb::Show && (name.iter().all(u8::is_ascii_digit)
            || matches!(name.as_slice(), [b'0', b'x'|b'X'|b'b'|b'B'|b'o'|b'O', ..])) { return None; }
        if name[0] == b'@' || name[0] == b'.' { return None; }
        let stem = rt::memrchr(name, b'.').filter(|&i| unit_type(&name[i+1..]));
        if name[..stem.unwrap_or(name.len())].ends_with(b"@") { return None; }
        if stem.is_none() { name.extend(b".service"); }
        if name.len() > 255 { return None; }
    }
    // Let the manager filter types before sending a large list. Keep the client filter for explicit patterns.
    if opt.names.is_empty() && !opt.types.is_empty() {
        opt.names.extend(opt.types.iter().map(|&t| [b"*.".as_slice(), t].concat()));
    }
    Some(opt)
}

fn supported() -> bool {
    !fs::privileged() && unsafe { sys::isatty(1) == 0 && (0..3).all(|i| sys::fcntl(i, sys::F_GETFD, 0) >= 0) }
        && [b"NOTIFY_SOCKET".as_slice(), b"LISTEN_PID", b"LISTEN_FDS", b"SYSTEMD_VARLINK_LISTEN",
            b"SYSTEMD_LOG_LEVEL", b"SYSTEMD_LOG_TARGET", b"SYSTEMD_LOG_COLOR", b"SYSTEMD_LOG_LOCATION",
            b"SYSTEMD_LOG_TIME", b"SYSTEMD_LOG_TID", b"SYSTEMD_IN_CHROOT", b"SYSTEMD_OFFLINE",
            b"SYSTEMD_BUS_TIMEOUT", b"POSIXLY_CORRECT"].iter().all(|k| rt::getenv(k).is_none())
        && [b"SYSTEMD_COLORS".as_slice(), b"SYSTEMD_URLIFY"].iter()
            .all(|k| rt::getenv(k).is_none_or(|v| boolean(v) == Some(false)))
}

fn utf8() -> Option<bool> {
    if let Some(s) = rt::getenv(b"SYSTEMD_UTF8") { return boolean(s); }
    Some(locale::cur(0).utf8 || [b"LC_ALL".as_slice(), b"LC_CTYPE", b"LANG"].iter().all(|k| rt::getenv(k).is_none()))
}

fn manager(opt: &Options, out: &mut Vec<u8>) -> Option<()> {
    let &[name] = opt.props.as_slice() else { return None };
    let sig = match name {
        b"Version"|b"SystemState" => b"s", b"NNames"|b"NJobs"|b"NFailedUnits" => b"u", _ => return None,
    };
    let body = bus::request(opt.user, bus::Query::Property(name))?;
    let mut r = bus::Reader::new(&body);
    if r.sig()? != sig { return None; }
    if !opt.value { out.extend(name); out.push(b'='); }
    if sig == b"s" {
        let s = r.string()?;
        if s.iter().any(u8::is_ascii_control) { return None; }
        out.extend(s);
    } else { out.extend(digits(r.word()? as u64, &mut [0; 20])); }
    out.push(b'\n');
    (r.left() == 0).then_some(())
}

fn run(args: &[Arg]) -> Option<i32> {
    let opt = parse(args)?;
    if !supported() { return None; }
    let mut out = Vec::new();
    let status = if opt.verb == Verb::Show && opt.selection == Selection::Names && opt.names.is_empty() {
        manager(&opt, &mut out)?;
        0
    } else {
        if opt.props.iter().any(|p| !PROPERTIES.contains(p)) { return None; }
        units::query(&opt, &mut out)?
    };
    // systemctl ignores errors flushing these commands' buffered output.
    let _ = sys::write_all(1, &out);
    Some(status)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    run(args).unwrap_or_else(|| cli::original(args))
}
