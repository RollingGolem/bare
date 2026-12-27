use crate::*;
use bare::{cli::{Long, Options, Out}, locale as loc, thread, time};
use core::cmp::Ordering;

const HELP: &[u8] = b"Usage: ls [OPTION]... [FILE]...
Lists each FILE, or what is in it if it's a folder; the working folder by default. Sorted by name.

What:
  -a, --all                names that start with a dot too; -A leaves out . and ..
  -B, --ignore-backups     not names ending in ~
  -d, --directory          folders themselves, not what's in them
  -I, --ignore=GLOB        --hide=GLOB  not names like GLOB; --hide yields to -a
  -R, --recursive          folders in folders too
  -L, --dereference        what links point to; -H only for those named as FILE
How:
  -l                       permissions, links, owner, group, size, time and name
  -g, -o, -G               like -l without the owner, or the group; -G with -l, no group
  -n, --numeric-uid-gid    like -l with owner and group as numbers
      --author             like -l with the author
  -1  -C  -x  -m           one per line, in columns, across, separated by commas
      --format=WORD        long, single-column, vertical, across, commas, verbose, horizontal
  -i, --inode  -s, --size  the inode number, the room it takes
  -Z, --context            the security context
  -F, --classify[=WHEN]    / after folders, * programs, @ links, | pipes, = sockets
  -p, --file-type          only / after folders; all but *
      --indicator-style=WORD  none, slash, file-type or classify
      --color[=WHEN]       colours: always, auto or never     --hyperlink[=WHEN]
  -h, --human-readable     sizes like 1.1K, 234M              --si  powers of 1000
      --block-size=SIZE    -k, --kibibytes                    units of sizes
      --time=WORD          atime (-u), ctime (-c), birth or mtime
      --time-style=STYLE   full-iso, long-iso, iso, locale or +FORMAT; --full-time
  -b  -Q  -N  -q           escape, quote, or don't touch names; ? for control characters
      --quoting-style=WORD literal, locale, shell, shell-always, shell-escape, shell-escape-always, c, escape
      --show-control-chars -w, --width=COLS  -T, --tabsize=COLS
  -D, --dired              for Emacs        --zero  lines end in a 0 byte
Order:
  -t  -S  -v  -X  -U  -f   by time, size, version, extension; none; none and -a
      --sort=WORD          name, none, size, time, version, extension, width
  -r, --reverse            --group-directories-first

Exit status: 0, 1 for small trouble, 2 if a FILE can't be read.
";
const fn l(c: u8) -> u32 { c as u32 }
const LONG: &[Long] = &[Long("all", l(b'a'), 0), Long("almost-all", l(b'A'), 0), Long("author", 300, 0), Long("escape", l(b'b'), 0), Long("block-size", 301, 1), Long("ignore-backups", l(b'B'), 0), Long("color", 302, 2), Long("directory", l(b'd'), 0), Long("dired", l(b'D'), 0), Long("file-type", 303, 0), Long("classify", l(b'F'), 2), Long("format", 304, 1), Long("full-time", 305, 0), Long("group-directories-first", 306, 0), Long("no-group", l(b'G'), 0), Long("human-readable", l(b'h'), 0), Long("dereference-command-line", l(b'H'), 0), Long("dereference-command-line-symlink-to-dir", 308, 0), Long("hide", 309, 1), Long("hyperlink", 310, 2), Long("indicator-style", 311, 1), Long("inode", l(b'i'), 0), Long("ignore", l(b'I'), 1), Long("kibibytes", l(b'k'), 0), Long("dereference", l(b'L'), 0), Long("numeric-uid-gid", l(b'n'), 0), Long("literal", l(b'N'), 0), Long("hide-control-chars", l(b'q'), 0), Long("size", l(b's'), 0), Long("si", 307, 0), Long("show-control-chars", 312, 0), Long("quote-name", l(b'Q'), 0), Long("quoting-style", 313, 1), Long("reverse", l(b'r'), 0), Long("recursive", l(b'R'), 0), Long("sort", 314, 1), Long("time", 315, 1), Long("time-style", 316, 1), Long("tabsize", l(b'T'), 1), Long("width", l(b'w'), 1), Long("context", l(b'Z'), 0), Long("zero", 317, 0), Long("help", 256, 0), Long("version", 257, 0)];

#[derive(Clone, Copy, PartialEq)]
pub enum Style { Literal, Shell, ShellAlways, ShellEscape, ShellEscapeAlways, C, Escape, Locale, Clocale }
#[derive(Clone, Copy, PartialEq)]
enum Format { Long, One, Down, Across, Commas }
#[derive(Clone, Copy, PartialEq)]
enum Sort { Name, None, Size, Time, Version, Ext, Width }
#[derive(Clone, Copy, PartialEq)]
enum Unit { Human(u64), /** and what to write after it */ Block(u64, &'static str) }
struct Opts {
    all: u8, dir: bool, recurse: bool, deref: u8, format: Format, owner: bool, group: bool, author: bool, numeric: bool, inode: bool, blocks: bool, context: bool, mark: u8, hyper: bool, size: Unit, room: Unit,
    time: u8, fresh: Vec<u8>, old: Vec<u8>, style: Style, control: bool, width: usize, tab: usize, sort: Sort, reverse: bool, first: bool, zero: bool, dired: bool, ignore: Vec<bare::pattern::Pat>, hide: Vec<bare::pattern::Pat>, colors: Option<Colors>,
}
/// One word from a list, or a message that lists them. Words with the same meaning share a line.
fn word<T: Copy>(a: &[u8], opt: &[u8], words: &[(&str, T)], same: impl Fn(T, T) -> bool, st: i32) -> T {
    if let Some(w) = words.iter().find(|w| w.0.as_bytes() == a) { return w.1; }
    let m: Vec<_> = words.iter().filter(|w| w.0.as_bytes().starts_with(a)).collect();
    if !a.is_empty() && !m.is_empty() && m.iter().all(|x| same(x.1, m[0].1)) { return m[0].1; }
    let mut t = [if m.is_empty() { &b"invalid argument "[..] } else { b"ambiguous argument " }, &cli::quote(a), b" for ", &cli::quote(opt), b"\nValid arguments are:"].concat();
    for (i, w) in words.iter().enumerate() { t.extend(if i > 0 && same(words[i - 1].1, w.1) { &b", "[..] } else { b"\n  - " }); t.extend(cli::quote(w.0.as_bytes())); }
    cli::say(&[&t]);
    usage(st)
}
fn usage2() -> ! { usage(2) }

// ---- entries ----
/// The names last as long as the listing. `quoted` is empty if it's the same as the name.
struct Entry { name: &'static [u8], st: Info, known: bool, given: bool, /** Where links lead and all is unknown until looked at. */ error: i32, acl: u8, /** S_IFMT bits, from the folder if nothing else. */ kind: u32, /** The mode of what a link leads to. */ to: Option<u32>, ino: u64, more: Option<Box<More>>, quoted: Box<[u8]>, head: u128 }
#[derive(Default)]
struct More { link: Option<Vec<u8>>, link_error: i32, context: Vec<u8> }
/// The part of stat that matters, with the one time that is asked for.
#[derive(Clone, Copy, Default)]
struct Info { mode: u32, uid: u32, gid: u32, ns: i32, nlink: u64, rdev: u64, size: i64, blocks: i64, time: i64 }
struct Names { users: Vec<(u32, Vec<u8>)>, groups: Vec<(u32, Vec<u8>)>, text: Option<Vec<u8>> }
impl Names {
    fn user(&mut self, id: u32, numeric: bool) -> &[u8] {
        let k = self.users.iter().position(|u| u.0 == id).unwrap_or_else(|| {
            let p = if numeric { core::ptr::null() } else { unsafe { sys::getpwuid(id) } };
            self.users.push((id, if p.is_null() { id.to_string().into_bytes() } else { unsafe { sys::from_c((*p).name) } }));
            self.users.len() - 1
        });
        &self.users[k].1
    }
    fn group(&mut self, id: u32, numeric: bool) -> &[u8] {
        let k = self.groups.iter().position(|u| u.0 == id).unwrap_or_else(|| {
            let t = self.text.get_or_insert_with(|| sys::read_file(b"/etc/group").unwrap_or_default());
            let want = id.to_string();
            let n = if numeric { None } else { t.split(|c| *c == b'\n').find_map(|l| { let mut f = l.split(|c| *c == b':'); let n = f.next()?; (f.nth(1)? == want.as_bytes()).then(|| n.to_vec()) }) };
            self.groups.push((id, n.unwrap_or(want.into_bytes())));
            self.groups.len() - 1
        });
        &self.groups[k].1
    }
}
struct Ls { o: Opts, out: Out, status: i32, names: Names, now: i64, /** Colour has been used. */ painted: bool, /** Where names are in the output, for Emacs. */ marks: Vec<usize>, dirs: Vec<usize>, sent: usize, seen: Vec<(u64, u64)>, here: Vec<u8> }

pub fn main(args: &[&'static [u8]]) -> i32 {
    let env = |n: &[u8]| rt::getenv(n).filter(|v| !v.is_empty());
    let tty = unsafe { sys::isatty(1) } == 1;
    let mut o = Opts { all: 0, dir: false, recurse: false, deref: 9, format: if tty { Format::Down } else { Format::One }, owner: true, group: true, author: false, numeric: false, inode: false, blocks: false, context: false, mark: 0, hyper: false, size: Unit::Block(1, ""), room: Unit::Block(1024, ""),
        time: 0, fresh: vec![], old: vec![], style: if tty { Style::ShellEscape } else { Style::Literal }, control: !tty, width: usize::MAX, tab: 8, sort: Sort::Name, reverse: false, first: false, zero: false, dired: false, ignore: vec![], hide: vec![], colors: None };
    let pat = |g: &[u8]| bare::pattern::Pat::new(g, bare::pattern::PO { utf8: loc::cur(0).utf8, ..Default::default() });
    let (mut style, mut sort, mut color, mut time_set, mut explicit, mut one, mut width, mut kib) = (None::<Vec<u8>>, None, false, false, false, false, None, false);
    for v in [&b"LS_BLOCK_SIZE"[..], b"BLOCK_SIZE", b"BLOCKSIZE"] { if let Some(u) = env(v).and_then(unit) { o.room = u; if v != b"BLOCKSIZE" { o.size = u; } break; } }
    if let Some(w) = env(b"QUOTING_STYLE") { if let Some(s) = STYLES.iter().find(|s| s.0.as_bytes() == w) { o.style = s.1; explicit = true; } }
    let mut p = Options::new(args, b"ITw", b"", LONG, usage2);
    const WHEN: &[(&str, u8)] = &[("always", 1), ("yes", 1), ("force", 1), ("never", 0), ("no", 0), ("none", 0), ("auto", 2), ("tty", 2), ("if-tty", 2)];
    let when = |a: Option<&[u8]>, n: &[u8]| a.map_or(true, |a| match word(a, n, WHEN, |a, b| a == b, 1) { 2 => tty, w => w == 1 });
    while let Some((c, a)) = p.next() {
        let arg = a.unwrap_or(b"");
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            300 => o.author = true,
            301 => { let u = unit(arg).unwrap_or_else(|| cli::die(2, &[b"invalid --block-size argument ", &cli::quote(arg)])); (o.size, o.room) = (u, u); }
            302 => color = when(a, b"--color"),
            303 => o.mark = 2,
            304 => o.format = word(arg, b"--format", &[("verbose", Format::Long), ("long", Format::Long), ("commas", Format::Commas), ("horizontal", Format::Across), ("across", Format::Across), ("vertical", Format::Down), ("single-column", Format::One)], |a, b| a == b, 1),
            305 => { o.format = Format::Long; style = Some(b"full-iso".to_vec()); }
            306 => o.first = true,
            307 => (o.size, o.room) = (Unit::Human(1000), Unit::Human(1000)),
            308 => o.deref = 1,
            309 => o.hide.push(pat(arg)),
            310 => o.hyper = when(a, b"--hyperlink"),
            311 => o.mark = word(arg, b"--indicator-style", &[("none", 0), ("slash", 1), ("file-type", 2), ("classify", 3)], |a, b| a == b, 1),
            312 => o.control = true,
            313 => { o.style = word(arg, b"--quoting-style", STYLES, |_, _| false, 1); explicit = true; }
            314 => sort = Some(word(arg, b"--sort", &[("none", Sort::None), ("size", Sort::Size), ("time", Sort::Time), ("version", Sort::Version), ("extension", Sort::Ext), ("name", Sort::Name), ("width", Sort::Width)], |a, b| a == b, 1)),
            315 => { time_set = true; o.time = word(arg, b"--time", &[("atime", 1), ("access", 1), ("use", 1), ("ctime", 2), ("status", 2), ("mtime", 0), ("modification", 0), ("birth", 3), ("creation", 3)], |a, b| a == b, 1); }
            316 => style = Some(arg.to_vec()),
            317 => { o.zero = true; color = false; o.format = if o.format == Format::Long { Format::Long } else { Format::One }; if !explicit { o.style = Style::Literal; } o.control = true; }
            c if c < 256 => match c as u8 {
                b'a' => o.all = 2, b'A' => o.all = 1, b'b' => { o.style = Style::Escape; explicit = true; } b'B' => { o.ignore.push(pat(b"*~")); o.ignore.push(pat(b".*~")); }
                b'c' => { o.time = 2; time_set = true; } b'u' => { o.time = 1; time_set = true; }
                b'C' => o.format = Format::Down, b'd' => o.dir = true, b'D' => { o.dired = true; o.format = Format::Long; o.hyper = false; }
                b'f' => { o.all = 2; sort = Some(Sort::None); } b'F' => o.mark = if when(a, b"--classify") { 3 } else { 0 },
                b'g' => { o.format = Format::Long; o.owner = false; } b'G' => o.group = false, b'h' => (o.size, o.room) = (Unit::Human(1024), Unit::Human(1024)),
                b'H' => o.deref = 2, b'i' => o.inode = true, b'I' => o.ignore.push(pat(arg)), b'k' => kib = true, b'l' => o.format = Format::Long, b'L' => o.deref = 3, b'm' => o.format = Format::Commas,
                b'n' => { o.numeric = true; o.format = Format::Long; } b'N' => { o.style = Style::Literal; explicit = true; } b'o' => { o.format = Format::Long; o.group = false; } b'p' => o.mark = 1,
                b'q' => o.control = false, b'Q' => { o.style = Style::C; explicit = true; } b'r' => o.reverse = true, b'R' => o.recurse = true, b's' => o.blocks = true, b'S' => sort = Some(Sort::Size), b't' => sort = Some(Sort::Time),
                b'T' => o.tab = number(arg).unwrap_or_else(|| cli::die(2, &[b"invalid tab size: ", &cli::quote(arg)])) as usize,
                b'U' => sort = Some(Sort::None), b'v' => sort = Some(Sort::Version), b'w' => width = Some(number(arg).unwrap_or_else(|| cli::die(2, &[b"invalid line width: ", &cli::quote(arg)])) as usize),
                b'x' => o.format = Format::Across, b'X' => sort = Some(Sort::Ext), b'Z' => o.context = true, b'1' => one = true,
                _ => p.invalid(c),
            },
            _ => {}
        }
        if one { if o.format != Format::Long { o.format = Format::One; } one = false; }
    }
    if kib { o.room = Unit::Block(1024, ""); }
    // Times asked for without -l are for sorting.
    o.sort = sort.unwrap_or(if time_set && o.format != Format::Long { Sort::Time } else { Sort::Name });
    if o.dir { o.recurse = false; }
    if o.deref == 9 { o.deref = if o.dir || o.mark == 3 || o.format == Format::Long { 0 } else { 1 }; }
    o.width = width.or_else(|| { if tty { let mut w = [0u16; 4]; if unsafe { rt::call(16, 1, 0x5413, w.as_mut_ptr() as usize, 0, 0, 0) } == 0 && w[1] > 0 { return Some(w[1] as usize); } } env(b"COLUMNS").and_then(number).map(|n| n as usize) }).unwrap_or(80);
    if o.width == 0 { o.width = usize::MAX / 2; o.tab = 0; }
    if o.format == Format::Long {
        let s = style.or_else(|| env(b"TIME_STYLE").map(|s| s.to_vec())).unwrap_or(b"locale".to_vec());
        let mut s = &s[..];
        let mut posix = false;
        while let Some(r) = s.strip_prefix(b"posix-") { posix = true; s = r; }
        if posix && !loc::cur(2).iso { s = b"locale"; }
        let two = |a: &[u8], b: &[u8]| (a.to_vec(), b.to_vec());
        (o.fresh, o.old) = match s {
            [b'+', f @ ..] => { let mut f = f.split(|c| *c == b'\n'); let a = f.next().unwrap(); two(f.next().unwrap_or(a), a) }
            b"full-iso" => two(b"%Y-%m-%d %H:%M:%S.%N %z", b"%Y-%m-%d %H:%M:%S.%N %z"), b"long-iso" => two(b"%Y-%m-%d %H:%M", b"%Y-%m-%d %H:%M"), b"iso" => two(b"%m-%d %H:%M", b"%Y-%m-%d "), b"locale" => two(b"%b %e %H:%M", b"%b %e  %Y"),
            _ => { cli::say(&[if s.is_empty() { b"ambiguous" } else { b"invalid" }, b" argument ", &cli::quote(s), b" for ", &cli::quote(b"time style"), b"\nValid arguments are:\n  - [posix-]full-iso\n  - [posix-]long-iso\n  - [posix-]iso\n  - [posix-]locale\n  - +FORMAT (e.g., +%H:%M) for a 'date'-style format"]); usage(2) }
        };
    }
    if color { o.colors = Colors::new(env(b"LS_COLORS")); if o.colors.is_some() { o.tab = 0; } }
    let now = sys::now(0).sec;
    let files = core::mem::take(&mut p.free);
    let mut s = Ls { o, out: Out::new(), status: 0, names: Names { users: vec![], groups: vec![], text: None }, now, painted: false, marks: vec![], dirs: vec![], sent: 0, seen: vec![], here: vec![] };
    s.run(if files.is_empty() { vec![b"."] } else { files });
    s.finish()
}
const STYLES: &[(&str, Style)] = &[("literal", Style::Literal), ("shell", Style::Shell), ("shell-always", Style::ShellAlways), ("shell-escape", Style::ShellEscape), ("shell-escape-always", Style::ShellEscapeAlways), ("c", Style::C), ("c-maybe", Style::C), ("escape", Style::Escape), ("locale", Style::Locale), ("clocale", Style::Clocale)];
fn unit(s: &[u8]) -> Option<Unit> { match s.strip_prefix(b"'").unwrap_or(s) { b"human-readable" => Some(Unit::Human(1024)), b"si" => Some(Unit::Human(1000)), s => number(s).filter(|n| *n > 0).map(|n| Unit::Block(n, if s[0].is_ascii_digit() { "" } else { UNITS.iter().find(|u| u.as_bytes().eq_ignore_ascii_case(s)).unwrap_or(&"") })) } }
const UNITS: &[&str] = &["K", "KiB", "kB", "M", "MiB", "MB", "G", "GiB", "GB", "T", "TiB", "TB", "P", "PiB", "PB", "E", "EiB", "EB"];
/// A size in units, rounded up.
fn human(n: u64, u: Unit) -> Vec<u8> {
    let b = match u { Unit::Block(b, s) => return [n.div_ceil(b).to_string().as_bytes(), s.as_bytes()].concat(), Unit::Human(b) => b };
    if n < b { return n.to_string().into_bytes(); }
    let (mut p, mut d) = (0, b as u128);
    let n = n as u128;
    while n > d * b as u128 { d *= b as u128; p += 1; }
    // One decimal below 10.
    let t = (n * 10).div_ceil(d);
    let mut v = if t < 100 { format!("{}.{}", t / 10, t % 10) } else { let w = n.div_ceil(d); if w >= b as u128 { p += 1; "1.0".into() } else { w.to_string() } };
    v.push(if b == 1000 && p == 0 { 'k' } else { b"KMGTPEZY"[p] as char });
    v.into_bytes()
}

impl Opts {
    /// Finds out about a file; e.error if it isn't there.
    fn look(&self, e: &mut Entry, dir: i32, path: &[u8]) {
        let p = sys::cstr(path);
        let follow = self.deref == 3 || e.given && self.deref >= 1;
        let mut s = unsafe { core::mem::zeroed::<sys::Stat>() };
        let mut why = 0;
        let mut get = |s: &mut sys::Stat, nofollow: usize| { why = -unsafe { rt::call(262, dir as usize, p.as_ptr() as usize, s as *mut _ as usize, nofollow, 0, 0) } as i32; why == 0 }; // newfstatat
        let ok = if !follow { get(&mut s, 0x100) } else if !e.given { get(&mut s, 0) } else if get(&mut s, 0) {
            // Without -H and -L, a link given by name is only followed to a folder.
            self.deref > 1 || s.mode & sys::S_IFMT == sys::S_IFDIR || get(&mut s, 0x100)
        } else { self.deref == 1 && get(&mut s, 0x100) };
        if !ok { e.error = why; return; }
        let (time, ns) = match self.time {
            1 => (s.atime, s.atimensec), 2 => (s.ctime, s.ctimensec), 0 => (s.mtime, s.mtimensec),
            _ => { let mut x = [0u64; 32]; if unsafe { rt::call(332, dir as usize, p.as_ptr() as usize, if follow { 0 } else { 0x100 }, 0x800, x.as_mut_ptr() as usize, 0) } == 0 && x[0] as u32 & 0x800 != 0 { (x[10] as i64, x[11] as u32 as i64) } else { (-1, -1) } } // statx, BTIME
        };
        e.st = Info { mode: s.mode, uid: s.uid, gid: s.gid, ns: ns as i32, nlink: s.nlink, rdev: s.rdev, size: s.size, blocks: s.blocks, time };
        (e.known, e.kind, e.ino) = (true, s.mode & sys::S_IFMT, s.ino);
    }
    /// What only the output needs: where links lead and security. `full` is the path from here.
    fn more(&self, e: &mut Entry, dir: i32, path: &[u8], folder: &[u8]) {
        let long = self.format == Format::Long;
        if e.kind == 0o120000 && (e.known || !long) && (long || self.mark > 1 || self.first || self.colors.is_some()) {
            let p = sys::cstr(path);
            if long {
                let mut b = [0u8; 4096];
                let n = unsafe { rt::call(267, dir as usize, p.as_ptr() as usize, b.as_mut_ptr() as usize, 4096, 0, 0) }; // readlinkat
                let m = e.more.get_or_insert_default();
                if n >= 0 { m.link = Some(b[..n as usize].to_vec()); } else { m.link_error = -n as i32; }
            }
            if self.mark > 1 || self.first || self.colors.as_ref().map_or(false, |c| c.follows()) { let mut s = unsafe { core::mem::zeroed::<sys::Stat>() }; if unsafe { rt::call(262, dir as usize, p.as_ptr() as usize, &mut s as *mut _ as usize, 0, 0, 0) } == 0 { e.to = Some(s.mode); } }
        }
        if long && !e.known { e.acl = b'?'; }
        if (long || self.context) && e.known {
            // Attributes go by path only.
            let full = sys::cstr(&if folder.is_empty() { path.to_vec() } else { join(folder, path) });
            let mut b = [0u8; 1024];
            let (list, get) = if self.deref == 3 { (194, 191) } else { (195, 192) }; // (l)listxattr, (l)getxattr
            let n = unsafe { rt::call(list, full.as_ptr() as usize, b.as_mut_ptr() as usize, 1024, 0, 0, 0) };
            let has = |a: &[u8]| n > 0 && b[..n as usize].split(|c| *c == 0).any(|x| x == a);
            if has(b"system.posix_acl_access") || has(b"system.posix_acl_default") { e.acl = b'+'; } else if has(b"security.selinux") { e.acl = b'.'; }
            if self.context {
                let n = unsafe { rt::call(get, full.as_ptr() as usize, b"security.selinux\0".as_ptr() as usize, b.as_mut_ptr() as usize, 1024, 0, 0) };
                e.more.get_or_insert_default().context = if n > 0 { let t = &b[..n as usize]; t.strip_suffix(b"\0").unwrap_or(t).to_vec() } else { b"?".to_vec() };
            }
        }
    }
}
impl Ls {
    fn put(&mut self, s: &[u8]) { self.sent += s.len(); self.out.put(s); }
    fn at(&self) -> usize { self.sent }
    fn fail(&mut self, st: i32, m: &[&[u8]]) { self.out.flush(); cli::say(m); self.status = self.status.max(st); }
    fn stats(&self) -> bool { self.o.format == Format::Long || self.o.blocks || matches!(self.o.sort, Sort::Size | Sort::Time) }
    fn run(&mut self, files: Vec<&'static [u8]>) {
        let (mut list, mut dirs) = (vec![], vec![]);
        let alone = files.len() == 1;
        for f in files {
            let mut e = Entry::new(f);
            e.given = true;
            self.o.look(&mut e, -100, f);
            if e.error != 0 { self.fail(2, &[b"cannot access ", &named(f), b": ", &sys::strerr(e.error)]); continue; }
            if e.kind == sys::S_IFDIR && !self.o.dir { dirs.push(e); } else { self.o.more(&mut e, -100, f, b""); self.link_error(&e, f); list.push(e); }
        }
        let any = !list.is_empty();
        if any { self.sort(&mut list); self.print(&mut list, &dirs); }
        self.sort(&mut dirs);
        let heads = self.o.recurse || !alone || any;
        let mut first = !any;
        for d in dirs { self.folder(d.name, heads, &mut first, true); }
    }
    fn link_error(&mut self, e: &Entry, path: &[u8]) { if let Some(m) = &e.more { if m.link_error != 0 { self.fail(if e.given { 2 } else { 1 }, &[b"cannot read symbolic link ", &named(path), b": ", &sys::strerr(m.link_error)]); } } }
    fn folder(&mut self, path: &[u8], heads: bool, first: &mut bool, given: bool) {
        let bad = if given { 2 } else { 1 };
        let fd = unsafe { sys::open(sys::cstr(path).as_ptr(), 0o200000 | sys::O_CLOEXEC, 0) };
        if fd < 0 { return self.fail(bad, &[b"cannot open directory ", &named(path), b": ", &sys::strerr(sys::errno())]); }
        let mut id = (0, 0);
        if self.o.recurse { if let Some(s) = sys::do_fstat(fd) { id = (s.dev, s.ino); if self.seen.contains(&id) { close(fd); return self.fail(2, &[path, b": not listing already-listed directory"]); } } }
        if heads {
            if !*first { self.put(b"\n"); }
            if self.o.dired { self.put(b"  "); }
            let mut q = vec![];
            quote_for(&self.o, path, &mut q);
            let at = self.at();
            if self.o.dired { self.dirs.extend([at, at + q.len()]); }
            self.link(path, b"", true);
            self.put(&q);
            self.link(path, b"", false);
            self.put(b":\n");
        }
        *first = false;
        self.here = path.to_vec();
        let raw = match sys::list(fd) { Ok(l) => l, Err((l, e)) => { self.fail(bad, &[b"reading directory ", &named(path), b": ", &sys::strerr(e)]); l } };
        // Everything that refers to it is gone before it is.
        let names: &'static [u8] = unsafe { &*(&raw[..] as *const [u8]) };
        let (mut list, stats) = (Vec::with_capacity(raw.len() / 40), self.stats());
        let o = &self.o;
        for (ino, t, n) in sys::entries(names) {
            let n = &n[..n.len() - 1];
            if n[0] == b'.' && (o.all == 0 || o.all == 1 && (n == b"." || n == b"..")) { continue; }
            if o.ignore.iter().any(|p| p.matches(n) && (n[0] != b'.' || p.dot())) || o.all == 0 && o.hide.iter().any(|p| p.matches(n)) { continue; }
            let mut e = Entry::new(n);
            (e.ino, e.kind) = (ino, (t as u32) << 12);
            list.push(e);
        }
        thread::each(&mut list, 500, &|e| {
            // The folder says enough about most, unless colour depends on more.
            let t = e.kind >> 12;
            if stats || t == 0 || o.inode && o.deref == 3 || (o.mark == 3 || o.colors.is_some()) && t == 8 || o.colors.is_some() && t == 4 { o.look(e, fd, e.name); }
            o.more(e, fd, e.name, path);
        });
        let mut blocks = 0;
        for e in &list {
            if e.error != 0 { let full = join(path, e.name); self.fail(1, &[b"cannot access ", &named(&full), b": ", &sys::strerr(e.error)]); }
            if e.more.is_some() { let full = join(path, e.name); self.link_error(e, &full); }
            blocks += e.st.blocks as u64;
        }
        close(fd);
        self.sort(&mut list);
        if self.o.format == Format::Long || self.o.blocks { let t = [if self.o.dired { &b"  "[..] } else { b"" }, b"total ", &human(blocks * 512, self.o.room), if self.o.zero { b"\0" } else { b"\n" }].concat(); self.put(&t); }
        self.print(&mut list, &[]);
        if !self.o.recurse { return; }
        self.seen.push(id);
        for e in &list { if e.kind == sys::S_IFDIR && e.name != b"." && e.name != b".." { let p = join(path, e.name); self.folder(&p, true, first, false); } }
        self.seen.pop();
    }
    fn sort(&mut self, v: &mut [Entry]) {
        let o = &self.o;
        let l = loc::cur(1);
        if o.sort != Sort::None || o.first {
            // Only plain names have a quick key.
            if l.iso && o.sort != Sort::Width && v.iter().all(|e| e.name.is_ascii()) { for e in v.iter_mut() { e.head = loc::head(e.name); } }
            if o.sort == Sort::Width { for e in v.iter_mut() { let mut q = vec![]; quote_for(o, e.name, &mut q); e.head = width(&q) as u128; } }
            let name = |a: &Entry, b: &Entry| if l.iso { a.head.cmp(&b.head).then_with(|| loc::compare(a.name, b.name, l)) } else { a.name.cmp(b.name) };
            let time = |e: &Entry| (e.st.time, e.st.ns);
            let dir = |e: &Entry| e.kind == sys::S_IFDIR || e.kind == 0o120000 && e.to.map_or_else(|| false, |m| m & sys::S_IFMT == sys::S_IFDIR);
            v.sort_by(|a, b| {
                if o.first { let c = dir(b).cmp(&dir(a)); if c != Ordering::Equal { return c; } }
                let c = match o.sort {
                    Sort::None => return Ordering::Equal, Sort::Name => name(a, b), Sort::Size => b.st.size.cmp(&a.st.size).then_with(|| name(a, b)), Sort::Time => time(b).cmp(&time(a)).then_with(|| name(a, b)),
                    Sort::Version => version(a.name, b.name).then_with(|| a.name.cmp(b.name)), Sort::Width => a.head.cmp(&b.head).then_with(|| if l.iso { loc::compare(a.name, b.name, l) } else { a.name.cmp(b.name) }),
                    Sort::Ext => { let x = |e: &'_ Entry| rt::memrchr(e.name, b'.').map_or(vec![], |k| e.name[k..].to_vec()); let (x, y) = (x(a), x(b)); (if l.iso { loc::compare(&x, &y, l) } else { x.cmp(&y) }).then_with(|| name(a, b)) }
                };
                if o.reverse { c.reverse() } else { c }
            });
        }
    }
    /// `also`: entries that aren't printed here but count for the width of the columns.
    fn print(&mut self, v: &mut [Entry], also: &[Entry]) {
        let mut q = vec![];
        for e in v.iter_mut() { q.clear(); quote_for(&self.o, e.name, &mut q); if q != e.name { e.quoted = q[..].into(); } }
        // Quoted names stand out by one column; the others make up for it.
        let pad = self.tty_quotes() && v.iter().any(|e| e.marked());
        let eol: &[u8] = if self.o.zero { b"\0" } else { b"\n" };
        let ino = if self.o.inode { v.iter().map(|e| digits(e.ino)).max().unwrap_or(0) } else { 0 };
        let blocks: Vec<Vec<u8>> = if self.o.blocks { v.iter().map(|e| if e.known { human(e.st.blocks as u64 * 512, self.o.room) } else { b"?".to_vec() }).collect() } else { vec![] };
        let room = blocks.iter().map(|b| b.len()).max().unwrap_or(0);
        if self.o.format == Format::Long { return self.long(v, also, ino, &blocks, room, pad, eol); }
        let cx = if self.o.context { v.iter().map(|e| e.context().len()).max().unwrap_or(0) } else { 0 };
        let grid = !matches!(self.o.format, Format::One | Format::Commas);
        // What stands before a name: its inode, size and context.
        let lead = |i: usize, e: &Entry, o: &Opts| {
            let mut t = vec![];
            let w = |n: usize| if o.format == Format::Commas { 0 } else { n };
            if o.inode { right(&mut t, if e.ino == 0 { b"?".to_vec() } else { e.ino.to_string().into_bytes() }, w(ino)); t.push(b' '); }
            if o.blocks { right(&mut t, blocks[i].clone(), w(room)); t.push(b' '); }
            if o.context { right(&mut t, e.context().to_vec(), w(cx)); t.push(b' '); }
            t
        };
        if !grid {
            let mut col = 0;
            for i in 0..v.len() {
                let t = lead(i, &v[i], &self.o);
                if self.o.format == Format::Commas {
                    let w = t.len() + self.wide(&v[i], false);
                    if i > 0 { if self.o.width < usize::MAX / 2 && col + 2 + w >= self.o.width { self.put(b",\n"); col = 0; } else { self.put(b", "); col += 2; } }
                    col += w;
                }
                self.put(&t);
                self.name(&v[i], pad && self.o.format == Format::One && false, None);
                if self.o.format == Format::One { self.put(eol); }
            }
            if self.o.format == Format::Commas && !v.is_empty() { self.put(eol); }
            return;
        }
        if v.is_empty() { return; }
        let leads: Vec<Vec<u8>> = v.iter().enumerate().map(|(i, e)| lead(i, e, &self.o)).collect();
        let w: Vec<usize> = v.iter().zip(&leads).map(|(e, t)| t.len() + self.wide(e, pad)).collect();
        let (n, down) = (v.len(), self.o.format == Format::Down);
        // As many columns as fit, each at least three wide.
        let most = (self.o.width / 3 + (self.o.width % 3 != 0) as usize).clamp(1, n);
        let (mut cols, mut size) = (1, vec![w.iter().max().unwrap() + 2]);
        for c in (1..=most).rev() {
            let rows = n.div_ceil(c);
            let mut s = vec![3usize; c];
            let mut total = 3 * c;
            let mut fits = true;
            for (i, x) in w.iter().enumerate() {
                let k = if down { i / rows } else { i % c };
                let x = x + if k == c - 1 { 0 } else { 2 };
                if x > s[k] { total += x - s[k]; s[k] = x; if total >= self.o.width { fits = false; break; } }
            }
            if fits { (cols, size) = (c, s); break; }
        }
        let rows = n.div_ceil(cols);
        for r in 0..rows {
            let mut col = 0;
            for k in 0..cols {
                let i = if down { k * rows + r } else { r * cols + k };
                if i >= n { break; }
                if k > 0 { let from = col - size[k - 1] + w[if down { i - rows } else { i - 1 }]; self.indent(from, col); }
                self.put(&leads[i]);
                self.name(&v[i], pad, Some(col));
                col += size[k];
            }
            self.put(eol);
        }
    }
    fn tty_quotes(&self) -> bool { matches!(self.o.style, Style::Shell | Style::ShellEscape) && self.o.format != Format::Commas && (self.o.format == Format::Long || self.o.format != Format::One && self.o.width < usize::MAX / 2) }
    fn indent(&mut self, mut from: usize, to: usize) { let t = self.o.tab; while from < to { if t != 0 && to / t > (from + 1) / t { self.put(b"\t"); from += t - from % t; } else { self.put(b" "); from += 1; } } }
    fn wide(&self, e: &Entry, pad: bool) -> usize { width(e.shown()) + (self.mark(e.kind, e.st.mode, e.known) != 0) as usize + (pad && !e.marked()) as usize }
    /// The sign after a name that tells its type.
    fn mark(&self, kind: u32, mode: u32, known: bool) -> u8 {
        let m = self.o.mark;
        if m == 0 { return 0; }
        match kind { sys::S_IFDIR => b'/', _ if m == 1 => 0, 0o120000 => b'@', sys::S_IFIFO => b'|', 0o140000 => b'=', sys::S_IFREG if m == 3 && known && mode & 0o111 != 0 => b'*', _ => 0 }
    }
    fn link(&mut self, path: &[u8], name: &[u8], on: bool) {
        if !self.o.hyper { return; }
        if !on { return self.put(b"\x1b]8;;\x1b\\"); }
        let mut b = [0u8; 4097];
        let full = join(path, name);
        let p = unsafe { sys::realpath(sys::cstr(&full).as_ptr(), b.as_mut_ptr()) };
        let p = if p.is_null() { full } else { unsafe { sys::from_c(p) } };
        let mut h = [0u8; 65];
        unsafe { sys::gethostname(h.as_mut_ptr(), 65) };
        let mut t = [&b"\x1b]8;;file://"[..], &h[..sys::find_byte(&h, 0).unwrap_or(64)], if p.first() == Some(&b'/') { b"" } else { b"/" }].concat();
        for c in p { if c.is_ascii_alphanumeric() || b"/-_.~".contains(&c) { t.push(c); } else { t.extend(format!("%{:02x}", c).bytes()); } }
        t.extend(b"\x1b\\");
        self.put(&t);
    }
    fn name(&mut self, e: &Entry, pad: bool, col: Option<usize>) {
        if pad && !e.marked() { self.put(b" "); }
        let color = self.o.colors.as_ref().map(|c| c.of(e, e.name, e.kind, e.st.mode, e.known));
        if self.o.hyper { let p = if e.given { e.name.to_vec() } else { join(&self.here.clone(), e.name) }; self.link(&p, b"", true); }
        self.paint(color, e.shown(), col.map(|c| (c, width(e.shown()))));
        self.link(e.name, b"", false);
        let m = self.mark(e.kind, e.st.mode, e.known);
        if m != 0 && !(self.o.format == Format::Long && e.kind == 0o120000) { self.put(&[m]); }
    }
    fn paint(&mut self, color: Option<Option<Vec<u8>>>, text: &[u8], at: Option<(usize, usize)>) {
        let Some(color) = color else { let from = self.at(); self.put(text); if self.o.dired { let to = self.at(); self.marks.extend([from, to]); } return };
        let code = color.filter(|c| !c.is_empty());
        if let Some(c) = &code {
            if !self.painted { self.painted = true; self.put(b"\x1b[0m"); }
            self.put(&[b"\x1b[", &c[..], b"m"].concat());
        }
        self.put(text);
        if code.is_some() {
            self.put(b"\x1b[0m");
            // A colour that ran over the end of the line would fill the next one.
            if let Some((c, w)) = at { if w > 0 && c / self.o.width != (c + w - 1) / self.o.width { self.put(b"\x1b[K"); } }
        }
    }
    fn long(&mut self, v: &[Entry], also: &[Entry], ino: usize, blocks: &[Vec<u8>], room: usize, pad: bool, eol: &[u8]) {
        let numeric = self.o.numeric;
        let max = |f: &mut dyn FnMut(&Entry) -> usize| v.iter().chain(also).map(|e| f(e)).max().unwrap_or(0);
        let q = |known: bool, s: Vec<u8>| if known { s } else { b"?".to_vec() };
        let links = max(&mut |e| if e.known { digits(e.st.nlink) } else { 1 });
        let names = &mut self.names;
        let wide = |t: &[u8]| width(t);
        let owner = max(&mut |e| if e.known { wide(names.user(e.st.uid, numeric)) } else { 1 });
        let group = max(&mut |e| if e.known { width(names.group(e.st.gid, numeric)) } else { 1 });
        let context = max(&mut |e| e.context().len());
        let dev = |e: &Entry| e.known && matches!(e.kind, 0o020000 | 0o060000);
        let (major, minor) = (|r: u64| (r >> 8 & 0xfff) | (r >> 32 & !0xfff), |r: u64| r & 0xff | r >> 12 & !0xff);
        let (mj, mn) = (max(&mut |e| if dev(e) { digits(major(e.st.rdev)) } else { 0 }), max(&mut |e| if dev(e) { digits(minor(e.st.rdev)) } else { 0 }));
        let sizes: Vec<Vec<u8>> = v.iter().map(|e| if dev(e) { vec![] } else { q(e.known, human(e.st.size.max(0) as u64, self.o.size)) }).collect();
        let size = sizes.iter().map(|s| s.len()).chain(also.iter().map(|e| human(e.st.size.max(0) as u64, self.o.size).len())).max().unwrap_or(0).max(if mj > 0 { mj + 2 + mn } else { 0 });
        let mj = if mj > 0 { size - 2 - mn } else { 0 };
        let marked = v.iter().any(|e| e.acl != 0);
        // What a time that can't be known looks like has a time's width.
        let blank = { let mut t = vec![]; stamp(&self.o.fresh, 0, 0, &mut t); width(&t) };
        let mut line = vec![];
        for (i, e) in v.iter().enumerate() {
            line.clear();
            if self.o.dired { line.extend(b"  "); }
            if self.o.inode { right(&mut line, if e.ino == 0 { b"?".to_vec() } else { e.ino.to_string().into_bytes() }, ino); line.push(b' '); }
            if self.o.blocks { right(&mut line, blocks[i].clone(), room); line.push(b' '); }
            perms(e, &mut line);
            if marked { line.push(if e.acl == 0 { b' ' } else { e.acl }); }
            line.push(b' ');
            right(&mut line, q(e.known, e.st.nlink.to_string().into_bytes()), links);
            line.push(b' ');
            for (on, w, k) in [(self.o.owner, owner, 0), (self.o.group, group, 1), (self.o.author, owner, 0)] {
                if !on { continue; }
                let t = if !e.known { b"?" } else if k == 0 { self.names.user(e.st.uid, numeric) } else { self.names.group(e.st.gid, numeric) };
                if numeric { right(&mut line, t.to_vec(), w); } else { line.extend_from_slice(t); line.resize(line.len() + w - width(t), b' '); }
                line.push(b' ');
            }
            if self.o.context { line.extend_from_slice(e.context()); line.resize(line.len() + context - e.context().len(), b' '); line.push(b' '); }
            if dev(e) { right(&mut line, major(e.st.rdev).to_string().into_bytes(), mj); line.extend(b", "); right(&mut line, minor(e.st.rdev).to_string().into_bytes(), mn); } else { right(&mut line, sizes[i].clone(), size); }
            line.push(b' ');
            let (t, ns) = (e.st.time, e.st.ns as i64);
            if e.known && ns >= 0 {
                // The year instead of the hour, for anything outside the last six months.
                if t > self.now { self.now = sys::now(0).sec; }
                stamp(if t > self.now - 31556952 / 2 && t <= self.now { &self.o.fresh } else { &self.o.old }, t, ns, &mut line);
            } else { right(&mut line, b"?".to_vec(), blank); }
            line.push(b' ');
            self.put(&line);
            self.name(e, pad, None);
            if let Some(l) = e.more.as_ref().and_then(|m| m.link.as_ref()) {
                self.put(b" -> ");
                let mut t = vec![];
                quote_for(&self.o, l, &mut t);
                let color = self.o.colors.as_ref().map(|c| match e.to { Some(m) => c.of(e, l, m & sys::S_IFMT, m, true), None if c.follows() => c.missing(), None => None });
                let d = core::mem::replace(&mut self.o.dired, false);
                self.paint(color, &t, None);
                self.o.dired = d;
                if let Some(m) = e.to { let m = self.mark(m & sys::S_IFMT, m, true); if m != 0 { self.put(&[m]); } }
            }
            self.put(eol);
        }
    }
    fn finish(&mut self) -> i32 {
        if self.o.dired {
            for (n, v) in [(&b"//DIRED//"[..], core::mem::take(&mut self.marks)), (b"//SUBDIRED//", core::mem::take(&mut self.dirs))] { if !v.is_empty() { let mut t = n.to_vec(); for x in v { t.extend(format!(" {}", x).bytes()); } t.push(b'\n'); self.put(&t); } }
            let s = STYLES.iter().find(|s| s.1 == self.o.style).unwrap().0;
            self.put(&[b"//DIRED-OPTIONS// --quoting-style=", s.as_bytes(), b"\n"].concat());
        }
        self.out.flush();
        self.status
    }
}
impl Entry {
    fn new(name: &'static [u8]) -> Entry { Entry { name, st: Info::default(), known: false, given: false, error: 0, acl: 0, kind: 0, to: None, ino: 0, more: None, quoted: Box::new([]), head: 0 } }
    fn shown(&self) -> &[u8] { if self.quoted.is_empty() { self.name } else { &self.quoted } }
    fn marked(&self) -> bool { !self.quoted.is_empty() && matches!(self.quoted[0], b'\'' | b'"') }
    fn context(&self) -> &[u8] { self.more.as_ref().map_or(b"", |m| &m.context) }
}
fn join(a: &[u8], b: &[u8]) -> Vec<u8> { if b.is_empty() { return a.to_vec(); } [a, if a.last() == Some(&b'/') { b"" } else { b"/" }, b].concat() }
fn digits(n: u64) -> usize { n.max(1).ilog10() as usize + 1 }
fn right(o: &mut Vec<u8>, s: Vec<u8>, w: usize) { o.resize(o.len() + w.saturating_sub(s.len()), b' '); o.extend(s); }
/// strftime with %N, nanoseconds.
fn stamp(f: &[u8], t: i64, ns: i64, o: &mut Vec<u8>) {
    let mut g = vec![];
    let f = if sys::find(f, b"%N").is_some() { let mut i = 0; while i < f.len() { if f[i] == b'%' && i + 1 < f.len() { if f[i + 1] == b'N' { g.extend(format!("{:09}", ns).bytes()); } else { g.extend(&f[i..i + 2]); } i += 2; } else { g.push(f[i]); i += 1; } } &g } else { f };
    time::strftime(f, &time::local(t), loc::cur(2).iso, o);
}
fn perms(e: &Entry, o: &mut Vec<u8>) {
    let m = e.st.mode;
    o.push(match e.kind { sys::S_IFREG => b'-', sys::S_IFDIR => b'd', 0o120000 => b'l', sys::S_IFIFO => b'p', 0o140000 => b's', 0o020000 => b'c', 0o060000 => b'b', _ => b'?' });
    if !e.known { o.extend(b"?????????"); return; }
    for (k, s, x) in [(6, 0o4000, b's'), (3, 0o2000, b's'), (0, 0o1000, b't')] {
        let b = m >> k & 7;
        o.push(if b & 4 != 0 { b'r' } else { b'-' });
        o.push(if b & 2 != 0 { b'w' } else { b'-' });
        o.push(match (b & 1 != 0, m & s != 0) { (true, true) => x, (false, true) => x.to_ascii_uppercase(), (true, false) => b'x', _ => b'-' });
    }
}
/// Columns a text takes on a terminal; none if it has control characters.
fn width(s: &[u8]) -> usize {
    if !loc::cur(0).utf8 { return s.iter().filter(|c| (32..127).contains(*c)).count(); }
    if s.is_ascii() { return if s.iter().all(|c| (32..127).contains(c)) { s.len() } else { 0 }; }
    let (mut i, mut w) = (0, 0);
    while i < s.len() {
        let (c, n) = loc::decode(s, i, true);
        i += n;
        if c < 32 || c == 127 { return 0; }
        w += match c { 0x300..=0x36F | 0x200B..=0x200F | 0xFE00..=0xFE0F | 0x20D0..=0x20FF | 0x591..=0x5BD | 0x64B..=0x65F => 0, 0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF | 0x4E00..=0xA4CF | 0xA960..=0xA97C | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F680..=0x1F6FF | 0x1F900..=0x1F9FF | 0x1FA70..=0x1FAFF | 0x20000..=0x3FFFD => 2, _ => 1 };
    }
    w
}

// ---- quoting ----
fn quote_for(o: &Opts, s: &[u8], out: &mut Vec<u8>) {
    let from = out.len();
    quote(s, o.style, out);
    // Control characters would disturb a terminal.
    if !o.control { let t = out.split_off(from); let u = loc::cur(0).utf8; let mut i = 0; while i < t.len() { let (c, n) = loc::decode(&t, i, u); if printable(c) { out.extend(&t[i..i + n]); } else { out.push(b'?'); } i += n; } }
}
fn printable(c: u32) -> bool { if c < 128 { (32..127).contains(&c) } else { loc::cur(0).utf8 && !(0xDC80..0xDD00).contains(&c) && loc::is(8, c) } }
pub fn quote(s: &[u8], style: Style, o: &mut Vec<u8>) {
    use Style::*;
    let utf8 = loc::cur(0).utf8;
    let name = |c: u8| match c { 7 => b'a', 8 => b'b', 9 => b't', 10 => b'n', 11 => b'v', 12 => b'f', 13 => b'r', _ => 0 };
    match style {
        Literal => o.extend_from_slice(s),
        Shell | ShellAlways | ShellEscape | ShellEscapeAlways => {
            let esc = matches!(style, ShellEscape | ShellEscapeAlways);
            let special = |i: usize, c: u8| match c { b'#' | b'~' => i == 0, b'{' | b'}' => s.len() == 1, b' ' | b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'?' | b'[' | b'^' | b'`' | b'|' | b'\\' | b'\'' => c != b'=' || true, 9..=13 | 0..=8 | 14..=31 | 127 => true, _ => false };
            let mut odd = false;
            let mut need = s.is_empty() || matches!(style, ShellAlways | ShellEscapeAlways);
            let mut i = 0;
            while i < s.len() { let (c, n) = loc::decode(s, i, utf8); if c < 128 { need |= special(i, c as u8) && (esc || c as u8 >= 32 || (9..=13).contains(&c)); } if !printable(c) { odd = true; if esc { need = true; } } i += n; }
            if !need { o.extend_from_slice(s); return; }
            // Double quotes are nicer around an apostrophe, if nothing else needs care.
            if s.contains(&b'\'') && !(odd && esc) && s.iter().all(|c| c.is_ascii_alphanumeric() || b" '#~%+,-./:@]_".contains(c)) { o.push(b'"'); o.extend_from_slice(s); o.push(b'"'); return; }
            o.push(b'\'');
            let (mut i, mut open) = (0, false);
            while i < s.len() {
                let (c, n) = loc::decode(s, i, utf8);
                if esc && !printable(c) {
                    if !open { o.extend(b"'$'"); open = true; }
                    for &b in &s[i..i + n] { let k = name(b); if k != 0 { o.extend([b'\\', k]); } else { o.extend(format!("\\{:03o}", b).bytes()); } }
                } else {
                    if open { o.extend(b"''"); open = false; }
                    if c == b'\'' as u32 { o.extend(b"'\\''"); } else { o.extend_from_slice(&s[i..i + n]); }
                }
                i += n;
            }
            o.push(b'\'');
        }
        C | Escape | Locale | Clocale => {
            let (a, b): (&[u8], &[u8]) = match style { C => (b"\"", b"\""), Escape => (b"", b""), Locale | Clocale if utf8 => ("\u{2018}".as_bytes(), "\u{2019}".as_bytes()), Clocale => (b"\"", b"\""), _ => (b"'", b"'") };
            o.extend_from_slice(a);
            let mut i = 0;
            while i < s.len() {
                let (c, n) = loc::decode(s, i, utf8);
                if c == b'\\' as u32 || style == Escape && c == 32 || !b.is_empty() && s[i..].starts_with(b) { o.push(b'\\'); o.extend_from_slice(&s[i..i + n]); }
                else if printable(c) { o.extend_from_slice(&s[i..i + n]); }
                else { for &b in &s[i..i + n] { let k = name(b); if k != 0 { o.extend([b'\\', k]); } else { o.extend(format!("\\{:03o}", b).bytes()); } } }
                i += n;
            }
            o.extend_from_slice(b);
        }
    }
}
/// Compares runs of digits as numbers, and what follows a name's last real part last.
fn version(a: &[u8], b: &[u8]) -> Ordering {
    if a == b { return Ordering::Equal; }
    for s in [&b""[..], b".", b".."] { if a == s { return Ordering::Less; } if b == s { return Ordering::Greater; } }
    match (a[0] == b'.', b[0] == b'.') { (true, false) => return Ordering::Less, (false, true) => return Ordering::Greater, _ => {} }
    // Extensions: (\.[A-Za-z~][A-Za-z0-9~]*)* at the end
    let stem = |s: &[u8]| { let mut e = s.len(); loop { let k = s[..e].iter().rposition(|c| !(c.is_ascii_alphanumeric() || *c == b'~')); match k { Some(k) if k > 0 && s[k] == b'.' && k + 1 < e && (s[k + 1].is_ascii_alphabetic() || s[k + 1] == b'~') => e = k, _ => return e } } };
    let (x, y) = (stem(a), stem(b));
    let r = parts(&a[..x], &b[..y]);
    if r != Ordering::Equal || x == a.len() && y == b.len() { r } else { parts(a, b) }
}
fn parts(a: &[u8], b: &[u8]) -> Ordering {
    let order = |s: &[u8], i: usize| -> i32 { match s.get(i) { None => -1, Some(c) if c.is_ascii_digit() => 0, Some(c) if c.is_ascii_alphabetic() => *c as i32, Some(b'~') => -2, Some(c) => *c as i32 + 256 } };
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        while i < a.len() && !a[i].is_ascii_digit() || j < b.len() && !b[j].is_ascii_digit() { let (x, y) = (order(a, i), order(b, j)); if x != y { return x.cmp(&y); } i += 1; j += 1; }
        while a.get(i) == Some(&b'0') { i += 1; }
        while b.get(j) == Some(&b'0') { j += 1; }
        let n = |s: &[u8], i: usize| s[i.min(s.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
        let (x, y) = (n(a, i), n(b, j));
        let c = x.cmp(&y).then_with(|| a[i..i + x].cmp(&b[j..j + y]));
        if c != Ordering::Equal { return c; }
        i += x;
        j += y;
    }
    Ordering::Equal
}

// ---- colours ----
/// Codes by the two letters that $LS_COLORS uses, and by the ends of names.
struct Colors { codes: Vec<([u8; 2], Vec<u8>)>, ends: Vec<(Vec<u8>, Vec<u8>)> }
impl Colors {
    fn new(v: Option<&[u8]>) -> Option<Colors> {
        let mut c = Colors { codes: vec![], ends: vec![] };
        for (k, x) in [(b"di", &b"01;34"[..]), (b"ln", b"01;36"), (b"pi", b"33"), (b"so", b"01;35"), (b"bd", b"01;33"), (b"cd", b"01;33"), (b"ex", b"01;32"), (b"do", b"01;35"), (b"su", b"37;41"), (b"sg", b"30;43"), (b"st", b"37;44"), (b"ow", b"34;42"), (b"tw", b"30;42")] { c.codes.push((*k, x.to_vec())); }
        let Some(v) = v else {
            // Without a list, only terminals known to have colours get any.
            let term = rt::getenv(b"TERM").unwrap_or(b"");
            let known = rt::getenv(b"COLORTERM").map_or(false, |c| !c.is_empty()) || [&b"xterm"[..], b"screen", b"tmux", b"rxvt", b"cons", b"linux", b"Eterm", b"ansi", b"cygwin", b"dtterm", b"gnome", b"hurd", b"jfbterm", b"konsole", b"kterm", b"mach-color", b"mlterm", b"putty", b"terminator", b"vt100", b"alacritty", b"foot", b"wezterm"].iter().any(|t| term.starts_with(t)) || term == b"st" || sys::find(term, b"color").is_some() || sys::find(term, b"direct").is_some();
            return if known { Some(c) } else { None };
        };
        for f in v.split(|c| *c == b':') {
            let Some(k) = sys::find_byte(f, b'=') else { if f.is_empty() { continue; } cli::say(&[b"unparsable value for LS_COLORS environment variable"]); return None };
            let (n, x) = (&f[..k], f[k + 1..].to_vec());
            if n.first() == Some(&b'*') { c.ends.push((n[1..].to_vec(), x)); } else if n.len() == 2 { let n = [n[0], n[1]]; c.codes.retain(|e| e.0 != n); c.codes.push((n, x)); }
        }
        Some(c)
    }
    /// The code for a kind, if there is one that does something.
    fn get(&self, k: &[u8; 2]) -> Option<Vec<u8>> { self.codes.iter().find(|e| e.0 == *k).map(|e| e.1.clone()).filter(|c| !matches!(&c[..], b"" | b"0" | b"00")) }
    fn follows(&self) -> bool { self.get(b"or").is_some() || self.target() || self.get(b"mi").is_some() }
    fn target(&self) -> bool { self.codes.iter().any(|c| &c.0 == b"ln" && c.1 == b"target") }
    /// The code for a kind, whatever it does.
    fn raw(&self, k: &[u8; 2]) -> Option<Vec<u8>> { self.codes.iter().find(|e| e.0 == *k).map(|e| e.1.clone()) }
    fn missing(&self) -> Option<Vec<u8>> { self.get(b"mi").or_else(|| self.get(b"or")) }
    fn of(&self, e: &Entry, name: &[u8], kind: u32, mode: u32, known: bool) -> Option<Vec<u8>> {
        if kind == 0 { return self.missing(); }
        let any = |k: &[&[u8; 2]]| k.iter().find_map(|k| self.get(k));
        match kind {
            sys::S_IFDIR => { let (t, w) = (mode & 0o1000 != 0, mode & 2 != 0); (if t && w { any(&[b"tw"]) } else { None }).or_else(|| if w { any(&[b"ow"]) } else { None }).or_else(|| if t { any(&[b"st"]) } else { None }).or_else(|| self.raw(b"di")) }
            0o120000 => {
                if e.to.is_none() { if let Some(c) = self.get(b"or") { return Some(c); } }
                if self.target() { return e.to.and_then(|m| self.of(e, name, m & sys::S_IFMT, m, true)); }
                self.raw(b"ln")
            }
            sys::S_IFIFO => self.raw(b"pi"), 0o140000 => self.raw(b"so"), 0o020000 => self.raw(b"cd"), 0o060000 => self.raw(b"bd"),
            _ => {
                if known {
                    if mode & 0o4000 != 0 { if let Some(c) = self.get(b"su") { return Some(c); } }
                    if mode & 0o2000 != 0 { if let Some(c) = self.get(b"sg") { return Some(c); } }
                    if mode & 0o111 != 0 { if let Some(c) = self.get(b"ex") { return Some(c); } }
                    if e.st.nlink > 1 { if let Some(c) = self.get(b"mh") { return Some(c); } }
                }
                // Case only matters if the list itself tells two apart by it.
                let low = |s: &[u8]| s.to_ascii_lowercase();
                self.ends.iter().rev().find(|x| name.ends_with(&x.0)).or_else(|| self.ends.iter().rev().find(|x| name.len() >= x.0.len() && low(&name[name.len() - x.0.len()..]) == low(&x.0) && !self.ends.iter().any(|y| y.0 != x.0 && low(&y.0) == low(&x.0) && y.1 != x.1))).map(|x| x.1.clone()).or_else(|| self.raw(b"fi"))
            }
        }
    }
}
