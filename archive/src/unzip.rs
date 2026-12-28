use super::*;
use bare::{locale, pattern::{Pat, PO}};

mod directory;
mod extract;
mod list;
use directory::{Archive, Entry};

#[derive(PartialEq, Clone, Copy)]
enum Action { Extract, List, Verbose, Comment, Pipe, Screen, Test, Info }
use Action::*;

#[derive(Default)]
struct InfoFlags { format: u8, header: bool, total: bool, comment: bool, numeric: bool }
struct Options {
    action: Action, info: InfoFlags, quiet: usize, junk: bool, overwrite: u8, dir: Option<Arg>,
    include: Vec<Pattern>, exclude: Vec<Pattern>,
}
struct Pattern { name: Arg, pat: Pat, hit: bool }

fn matches(list: &mut [Pattern], name: &[u8]) -> bool {
    for p in list {
        if p.pat.lit.as_ref().map_or_else(|| p.pat.matches(name), |s| s == name) {
            p.hit = true;
            return true;
        }
    }
    false
}

impl Options {
    fn parse(args: Args, info: bool) -> Option<(Self, Arg)> {
        let info = info || args.get(1)?.starts_with(b"-Z");
        let envs: &[Arg] = if info { &[b"ZIPINFO", b"ZIPINFOOPT"] } else { &[b"UNZIP", b"UNZIPOPT"] };
        if envs.iter().any(|s| rt::getenv(s).is_some()) { return None; }
        let mut opt = Options {
            action: if info { Info } else { Extract }, info: InfoFlags::default(), quiet: 0, junk: false,
            overwrite: 0, dir: None, include: Vec::new(), exclude: Vec::new(),
        };
        let (mut file, mut exclude, mut ignore) = (None, false, false);
        let mut args = args[1..].iter().copied().enumerate();
        while let Some((i, arg)) = args.next() {
            if file.is_some() {
                if arg == b"-x" && !exclude { exclude = true; continue; }
                if !info && arg.starts_with(b"-d") {
                    opt.directory(&arg[2..], &mut args)?;
                    continue;
                }
                if arg.starts_with(b"-") || arg.len() > 1023 || arg.contains(&b'\\') || ignore && !arg.is_ascii()
                    || arg.windows(2).any(|s| matches!(s, b"[:" | b"[." | b"[=")) { return None; }
                let pat = Pat::new(arg, PO { ext: false, nocase: ignore, utf8: locale::cur(0).utf8, iso: false });
                let list = if exclude { &mut opt.exclude } else { &mut opt.include };
                list.push(Pattern { name: arg, pat, hit: false });
                continue;
            }
            if !arg.starts_with(b"-") {
                if arg.is_empty() || arg.len() > 1000 || arg.iter().any(|b| b"*?[\\".contains(b) || b.is_ascii_control()) { return None; }
                file = Some(arg);
                continue;
            }
            if arg.len() == 1 { return None; }
            for (j, &c) in arg.iter().enumerate().skip(1) {
                if c == b'C' { ignore = true; continue; }
                if info {
                    let f = &mut opt.info;
                    match c {
                        b'Z' if i == 0 && j == 1 => {}
                        b'1' | b'2' | b's' | b'l' | b'm' => f.format = c,
                        b'h' => f.header = true, b't' => f.total = true,
                        b'z' => f.comment = true, b'T' => f.numeric = true,
                        _ => return None,
                    }
                } else {
                    match c {
                        b'q' => opt.quiet += 1,
                        b'j' => opt.junk = true,
                        b'o' | b'n' if opt.overwrite == 0 || opt.overwrite == c => opt.overwrite = c,
                        b'b' => {}
                        b'd' => { opt.directory(&arg[j + 1..], &mut args)?; break; }
                        b'l' if opt.action == Extract => opt.action = List,
                        b'l' if opt.action == List => opt.action = Verbose,
                        b'v' if matches!(opt.action, Extract | List) => opt.action = Verbose,
                        b'l' | b'v' if matches!(opt.action, List | Verbose | Test | Pipe | Screen | Comment) => {}
                        b't' | b'p' | b'c' | b'z' if matches!(opt.action, Extract | List | Verbose) => {
                            opt.action = match c { b't' => Test, b'p' => Pipe, b'c' => Screen, _ => Comment };
                        }
                        _ => return None,
                    }
                }
            }
        }
        if exclude && opt.exclude.is_empty() || opt.dir.is_some() && opt.action != Extract { return None; }
        if info {
            let all = opt.all();
            let f = &mut opt.info;
            if f.format == 0 && (!all || !f.header && !f.total) { f.format = b's'; }
            if f.format == b'1' { f.comment = false; f.header = false; f.total = false; }
            if matches!(f.format, b's' | b'm' | b'l') && all { f.header = true; f.total = true; }
        }
        Some((opt, file?))
    }
    fn directory(&mut self, rest: Arg, args: &mut impl Iterator<Item = (usize, Arg)>) -> Option<()> {
        let d = if rest.is_empty() { args.next()?.1 } else { rest };
        if d.is_empty() || d.starts_with(b"-") || d.len() > 1000 || self.dir.replace(d).is_some() { return None; }
        Some(())
    }
    fn all(&self) -> bool { self.include.is_empty() && self.exclude.is_empty() }
    fn selected(&mut self, name: &[u8]) -> bool {
        (self.include.is_empty() || matches(&mut self.include, name)) && !matches(&mut self.exclude, name)
    }
    fn warnings(&self, out: &mut cli::Out) -> bool {
        let mut missed = false;
        for (list, excluded) in [(&self.include, false), (&self.exclude, true)] {
            let prefix: Arg = if excluded { b"caution: excluded filename not matched:  " } else { b"caution: filename not matched:  " };
            for p in list.iter().filter(|p| !p.hit) {
                missed |= !excluded;
                let msg = [prefix, p.name, b"\n"].concat();
                if self.action == Test || self.action == Info && self.info.total { out.put(&msg); } else { let _ = sys::write_all(2, &msg); }
            }
        }
        missed
    }
    fn heading(&self, zip: &Archive, out: &mut cli::Out) {
        let info = self.action == Info;
        let header = if info { self.info.header } else { self.action != Pipe && self.quiet == 0 };
        if header { out.put(b"Archive:  "); out.put(&zip.name); out.put(b"\n"); }
        if if info { self.info.comment } else { header || self.action == Comment } { list::comment(&mut out.buf, &zip.comment); }
        if info && header {
            out.put(b"Zip file size: ");
            number(&mut out.buf, zip.len, 0);
            out.put(b" bytes, number of entries: ");
            number(&mut out.buf, zip.count, 0);
            out.put(b"\n");
        }
    }
}

pub(super) fn run(args: Args, info: bool) -> Option<i32> {
    let (mut opts, name) = Options::parse(args, info)?;
    let zip = Archive::open(name)?;
    let mut out = cli::Out::new();
    let mut reader = Reader::new(zip.file.0);
    let mut files = zip.select(&mut opts, &mut reader)?;
    if opts.action == Extract && zip.count != 0 {
        return extract::run(&zip, &opts, &mut files, &mut reader);
    }
    let mut cache = Vec::new();
    if matches!(opts.action, Test | Pipe | Screen) {
        for e in &mut files { e.check(&mut reader, (opts.action != Test).then_some(&mut cache))?; }
    }
    opts.heading(&zip, &mut out);
    let status = if opts.action == Comment { 0 }
    else if zip.count == 0 {
        if opts.action == Info { out.put(b"Empty zipfile.\n"); }
        else {
            let msg = [b"warning [".as_slice(), &zip.name, b"]:  zipfile is empty\n"].concat();
            if opts.action == Test { out.put(&msg); } else { let _ = sys::write_all(2, &msg); }
        }
        1
    } else if matches!(opts.action, Info | List | Verbose) {
        list::run(&opts, &files, &mut out)
    } else {
        unpack(&zip, &opts, &files, &mut reader, &cache, &mut out)
    };
    out.flush();
    Some(status)
}

fn progress(out: &mut Vec<u8>, prefix: &[u8], name: &[u8]) {
    out.extend_from_slice(prefix);
    out.extend_from_slice(name);
    out.resize(out.len() + 24usize.saturating_sub(name.len()).max(2), b' ');
}
fn unpack(zip: &Archive, opts: &Options, files: &[Entry], r: &mut Reader, cache: &[u8], out: &mut cli::Out) -> i32 {
    let test = opts.action == Test;
    let loud = opts.action != Pipe && opts.quiet == 0;
    let mut status = 0;
    for e in files {
        if loud {
            progress(&mut out.buf, if test { b"    testing: " } else { e.label() }, e.name());
            if !test { out.put(b"\n"); }
        }
        let ok = test || e.copy(r, cache, &mut |data| {
            if data.len() >= 32768 { out.flush(); cli::write(data); } else { out.put(data); }
            Some(())
        }).is_some();
        if ok && e.actual == e.crc() {
            if loud { out.put(if test { b" OK\n" } else { b"\n" }); }
        } else {
            status = 2;
            let mut m = Vec::new();
            if ok {
                if loud { m.push(b' '); } else { progress(&mut m, b"", e.name()); }
                m.extend(b"bad CRC ");
                hex(&mut m, e.actual);
                m.extend(b"  (should be ");
                hex(&mut m, e.crc());
                m.extend(b")\n");
            } else { m.extend(b"\n  error:  invalid compressed data to inflate\n"); }
            if test { out.put(&m); } else { out.flush(); let _ = sys::write_all(2, &m); }
        }
    }
    if opts.warnings(out) { status = 11; }
    if test && opts.quiet < 2 {
        if status != 0 || files.is_empty() {
            out.put(if status != 0 { b"At least one error was detected in " } else { b"Caution:  zero files tested in " });
            out.put(&zip.name); out.put(b".\n");
        } else if opts.all() {
            out.put(b"No errors detected in compressed data of "); out.put(&zip.name); out.put(b".\n");
        } else {
            out.put(b"No errors detected in "); out.put(&zip.name); out.put(b" for the ");
            number(&mut out.buf, files.len(), 0);
            out.put(if files.len() == 1 { b" file tested.\n" } else { b" files tested.\n" });
        }
    }
    if files.is_empty() { 11 } else { status }
}
