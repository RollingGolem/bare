use crate::*;
use bare::{cli::{Long, Options, Out}, sys::Timespec, time};

/// A value in option diagnostics, quoted in the current locale.
pub(super) fn quoted(s: &[u8]) -> Vec<u8> { let mut o = vec![]; quote(s, Style::Locale, &mut o); o }

pub(super) fn category(k: &[u8]) -> &'static [u8] {
    [b"LC_ALL".as_slice(), k, b"LANG"].iter().find_map(|n| rt::getenv(n).filter(|s| !s.is_empty())).unwrap_or(b"C")
}
fn language(s: &[u8]) -> &[u8] { s.split(|&c| c == b'.' || c == b'@').next().unwrap() }
pub(super) fn english(k: &[u8]) -> bool {
    let lang = language(category(k));
    if matches!(lang, b"C" | b"POSIX") { return true; }
    if k == b"LC_MESSAGES" {
        if let Some(s) = rt::getenv(b"LANGUAGE") {
            if s.split(|&c| c == b':').any(|v| !matches!(language(v), b"" | b"en") && time::formats(language(v)).is_none()) { return false; }
        }
    }
    time::formats(lang).is_some()
}

/// GNU options that take a word allow unambiguous prefixes, including prefixes shared by synonyms.
pub(super) fn choice(opt: &[u8], value: &[u8], groups: &[&[&[u8]]]) -> usize {
    let mut matches = groups.iter().enumerate().filter(|(_, g)| g.iter().any(|s| s.starts_with(value)));
    let first = matches.next();
    if let Some((n, _)) = first { if matches.next().is_none() { return n; } }
    say(&[if first.is_some() { b"ambiguous" } else { b"invalid" }, b" argument ", &quoted(value), b" for ", &quoted(opt)]);
    let mut m = b"Valid arguments are:\n".to_vec();
    for g in groups {
        for (i, s) in g.iter().enumerate() { m.extend(if i == 0 { &b"  - "[..] } else { b", " }); m.extend(quoted(s)); }
        m.push(b'\n');
    }
    let _ = sys::write_all(2, &m);
    usage1()
}

const HELP: &[u8] = b"Usage: date [OPTION]... [+FORMAT]
   or: date [OPTION]... MMDDhhmm[[CC]YY][.ss]
Display the date and time, or set it with a numeric operand or --set.

  -d, --date=STRING       parse STRING instead of using the current time
  -f, --file=FILE         parse each line of FILE (- for standard input)
  -r, --reference=FILE    display the modification time of FILE
      --resolution        show clock resolution
  -s, --set=STRING        set the clock
  -u, --utc, --universal  use Coordinated Universal Time
  -I, --iso-8601[=FMT]    date, hours, minutes, seconds or ns
  -R, --rfc-email         Internet mail date
      --rfc-3339=FMT      date, seconds or ns
      --debug             explain how the date is parsed

FORMAT sequences:
  %Y year  %y two-digit year  %C century  %q quarter  %m month  %d day
  %e day (spaces)  %j day of year  %F full date  %D mm/dd/yy  %x local date
  %a %A weekday  %b %h %B month name  %w %u weekday number (Sunday, Monday)
  %U %W week from Sunday, Monday  %G %g ISO week year  %V ISO week
  %H %k hour  %I %l 12-hour  %M minute  %S second  %N nanoseconds
  %s epoch seconds  %p %P AM or PM  %R hh:mm  %T hh:mm:ss  %r 12-hour time
  %X local time  %c local date and time  %Z time zone  %z %:z %::z %:::z offset
  %% percent  %n newline  %t tab
Flags: - no padding, _ spaces, 0 zeros, + signed expanded years, ^ uppercase,
# change case. A width (e.g. %3N for milliseconds) and E or O may follow.
";
const LONG: &[Long] = &[
    Long("date", b'd' as u32, 1), Long("debug", 258, 0), Long("file", b'f' as u32, 1), Long("iso-8601", b'I' as u32, 2),
    Long("reference", b'r' as u32, 1), Long("resolution", 259, 0), Long("rfc-email", b'R' as u32, 0),
    Long("rfc-822", b'R' as u32, 0), Long("rfc-2822", b'R' as u32, 0), Long("rfc-3339", 260, 1),
    Long("set", b's' as u32, 1), Long("uct", b'u' as u32, 0), Long("utc", b'u' as u32, 0), Long("universal", b'u' as u32, 0),
    Long("help", 256, 0), Long("version", 257, 0),
];
const ISO: &[&[u8]] = &[b"%Y-%m-%dT%H%:z", b"%Y-%m-%dT%H:%M%:z", b"%Y-%m-%d", b"%Y-%m-%dT%H:%M:%S%:z", b"%Y-%m-%dT%H:%M:%S,%N%:z"];
const RFC: &[&[u8]] = &[ISO[2], b"%Y-%m-%d %H:%M:%S%:z", b"%Y-%m-%d %H:%M:%S.%N%:z"];
const UNITS: &[&[&[u8]]] = &[&[b"hours"], &[b"minutes"], &[b"date"], &[b"seconds"], &[b"ns"]];

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Some(loc) = time::formats(language(category(b"LC_TIME"))) else { cli::original(args); };
    if !english(b"LC_MESSAGES") { cli::original(args); }
    let (mut date, mut file, mut reference, mut format) = (None, None, None, None);
    let (mut debug, mut resolution, mut utc, mut set) = (false, false, false, false);
    let mut o = Options::new(args, b"dfrs", b"I", LONG, usage1);
    while let Some((c, a)) = o.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => debug = true,
            259 => resolution = true,
            260 => format = Some(RFC[choice(b"--rfc-3339", a.unwrap(), &UNITS[2..])]),
            _ => match c as u8 {
                b'd' => date = a, b'f' => file = a, b'r' => reference = a, b'u' => utc = true, b's' => set = true,
                b'I' => format = Some(ISO[a.map_or(2, |v| choice(b"--iso-8601", v, UNITS))]),
                b'R' => format = Some(b"%a, %d %b %Y %H:%M:%S %z"),
                _ => o.invalid(c),
            },
        }
    }
    if set || debug && (date.is_some() || file.is_some()) { cli::original(args); }
    let sources = date.is_some() as u8 + file.is_some() as u8 + reference.is_some() as u8 + resolution as u8;
    if sources > 1 { say(&[b"the options to specify dates for printing are mutually exclusive"]); usage1(); }
    if o.free.len() > 1 { say(&[b"extra operand ", &quoted(o.free[1])]); usage1(); }
    if let Some(&a) = o.free.first() {
        if let Some(f) = a.strip_prefix(b"+") {
            if format.is_some() { die(1, &[b"multiple output formats specified"]); }
            format = Some(f);
        } else if sources != 0 {
            say(&[b"the argument ", &quoted(a), b" lacks a leading '+';\nwhen using an option to specify date(s), any non-option\nargument must be a format string beginning with '+'"]);
            usage1();
        } else { cli::original(args); } // MMDDhhmm[[CC]YY][.ss] sets the system clock.
    }
    let f = format.unwrap_or(if resolution { b"%s.%N" } else { loc.default });
    if !time::bounded_format(f) { cli::original(args); }
    if utc { time::set_tz(Some(b"UTC0".to_vec())); }
    if let Some(path) = file { return batch(path, f, loc); }
    let t = if let Some(path) = reference {
        let Some(s) = sys::do_stat(path, true) else { die(1, &[&prefix(path), b": ", &sys::strerr(sys::errno())]); };
        Timespec { sec: s.mtime, nsec: s.mtimensec }
    } else if resolution {
        let mut t = Timespec::default();
        let r = unsafe { rt::call(229, 0, &mut t as *mut _ as usize, 0, 0, 0, 0) }; // clock_getres
        if r < 0 { die(1, &[b"cannot get time resolution: ", &sys::strerr(-r as i32)]); }
        t
    } else if let Some(d) = date {
        bare::date::parse(d, None).unwrap_or_else(|| die(1, &[b"invalid date ", &quoted(d)]))
    } else { sys::now(0) };
    if debug { say(&[b"output format: ", &quoted(f)]); }
    let mut out = Vec::with_capacity(64);
    let status = show(f, t, loc, &mut out);
    cli::write(&out);
    status
}

fn show(f: &[u8], t: Timespec, loc: &time::Formats, out: &mut Vec<u8>) -> i32 {
    let Some(tm) = time::checked_local(t.sec) else {
        say(&[b"time ", &quoted(t.sec.to_string().as_bytes()), b" is out of range"]);
        out.push(b'\n');
        return 1;
    };
    time::nstrftime(f, &tm, loc, t, out);
    out.push(b'\n');
    0
}

fn batch(path: &[u8], f: &[u8], loc: &time::Formats) -> i32 {
    let fd = open(path).unwrap_or_else(|e| die(1, &[&prefix(path), b": ", &sys::strerr(e)]));
    let mut buf = Buf::new(64 << 10);
    let mut partial = vec![];
    let mut out = Out::new();
    let tty = unsafe { sys::isatty(1) != 0 };
    let mut status = 0;
    loop {
        let mut bytes = buf.fill(fd, 64 << 10).unwrap_or_else(|e| { out.flush(); die(1, &[&prefix(path), b": read error: ", &sys::strerr(e)]) });
        let eof = bytes.is_empty();
        while !bytes.is_empty() || eof && !partial.is_empty() {
            let line = if eof { b"".as_slice() } else if let Some(k) = sys::find_byte(bytes, b'\n') {
                let s = &bytes[..k]; bytes = &bytes[k + 1..]; s
            } else { partial.extend_from_slice(bytes); break; };
            let line = if partial.is_empty() { line } else { partial.extend_from_slice(line); &partial };
            let line = &line[..sys::find_byte(line, 0).unwrap_or(line.len())];
            if let Some(t) = bare::date::parse(line, None) {
                status |= show(f, t, loc, &mut out.buf);
                if tty || out.buf.len() >= 64 << 10 { out.flush(); }
            } else { out.flush(); say(&[b"invalid date ", &quoted(line)]); status = 1; }
            partial.clear();
        }
        if eof { break; }
    }
    close(fd);
    out.flush();
    status
}
