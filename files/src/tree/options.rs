use super::*;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Sort { #[default] Name, Version, Size, Mtime, Ctime, None }
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Format { #[default] Text, Json, Xml, Html }
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Input { #[default] Disk, Paths, Tabs }

#[derive(Default)]
pub(super) struct Options {
    pub roots: Vec<Arg>, pub output: Option<Arg>, pub fd: i32, pub version: bool,
    pub all: bool, pub dirs: bool, pub follow: bool, pub rerun: bool, pub full: bool, pub xdev: bool, pub depth: usize,
    pub include: Vec<Arg>, pub exclude: Vec<Arg>, pub match_dirs: bool, pub nocase: bool, pub prune: bool,
    pub git: bool, pub info: bool, pub rules: Vec<(Arg, bool)>, pub limit: usize, pub condense: bool,
    pub question: bool, pub raw: bool, pub quote: bool, pub prot: bool, pub user: bool, pub group: bool,
    pub size: bool, pub human: bool, pub si: bool, pub du: bool, pub date: bool, pub changed: bool,
    pub timefmt: Option<Arg>, pub classify: bool, pub inodes: bool, pub device: bool, pub acl: bool, pub selinux: bool,
    pub sort: Sort, pub reverse: bool, pub first: i8, pub meta_first: bool,
    pub compact: bool, pub tty: bool, pub charset: Arg, pub ansi: bool, pub indent: usize, pub width: usize, pub gap: bool, pub no_report: bool, pub color: bool,
    pub format: Format, pub href: Arg, pub relative: bool, pub title: Arg, pub intro: Option<Arg>, pub outro: Option<Arg>, pub no_links: bool,
    pub hyperlink: bool, pub scheme: Arg, pub authority: Option<Arg>, pub input: Input, pub ff_links: bool,
}

const SORTS: &[u8] = b"name,version,size,mtime,ctime,none";
const VALUE: &[Arg] = &[b"--sort", b"--filelimit", b"--compress", b"--gitfile", b"--infofile",
    b"--charset", b"--timefmt", b"--hintro", b"--houtro", b"--scheme", b"--authority"];

fn number(mut s: &[u8], auto: bool) -> i32 {
    s = s.trim_ascii_start();
    let neg = s.first() == Some(&b'-');
    if neg || s.first() == Some(&b'+') { s = &s[1..]; }
    let base = if !auto || !s.starts_with(b"0") { 10 }
        else if s.starts_with(b"0x") || s.starts_with(b"0X") { s = &s[2..]; 16 }
        else if s.starts_with(b"0b") || s.starts_with(b"0B") { s = &s[2..]; 2 }
        else { 8 };
    let mut n = 0i64;
    for &c in s {
        let Some(d) = (c as char).to_digit(base) else { break };
        n = n.saturating_mul(base as i64).saturating_add(if neg { -(d as i64) } else { d as i64 });
    }
    n as i32
}

#[cold]
pub(super) fn fail(msg: &[&[u8]]) -> ! {
    let _ = sys::write_all(2, &[b"tree: ".as_slice(), &msg.concat()].concat());
    cli::exit(1)
}
#[cold]
fn invalid(name: &[u8], short: bool) -> ! {
    fail(&[b"Invalid argument ", if short { b"-" } else { b"" }, b"\x60", name, b"'.\n", USAGE])
}

impl Options {
    pub fn parse(args: &[Arg]) -> Self {
        let mut o = Self {
            depth: usize::MAX, indent: 4, width: 4, fd: 1, gap: true, title: b"Directory Tree", scheme: b"file://",
            charset: rt::getenv(b"TREE_CHARSET").unwrap_or(if loc::cur(0).utf8 { b"UTF-8" } else { b"" }),
            ..Default::default()
        };
        if let Some(n) = rt::getenv(b"STDDATA_FD") {
            let fd = number(n, false);
            let fd = if fd > 0 { fd } else { 3 };
            if matches!(unsafe { sys::fcntl(fd, 3, 0) } & 3, 1 | 2) {
                o.fd = fd; o.compact = true; o.indent = 0; o.format = Format::Json;
            }
        }
        let (mut toggle, mut rerun, mut force, mut no_color) = (false, false, false, false);
        let mut args_left = args.iter().skip(1).copied();
        while let Some(a) = args_left.next() {
            if a == b"--" { o.roots.extend(args_left); break; }
            if a.len() < 2 || a[0] != b'-' { o.roots.push(a); continue; }
            let set = |v: &mut bool| *v = !toggle || !*v;
            if a[1] == b'-' {
                if let Some(&k) = VALUE.iter().find(|k| a.starts_with(k)) {
                    let v = match a[k.len()..].strip_prefix(b"=") {
                        Some(b"") => fail(&[b"Missing argument to ", a, b"\n"]),
                        Some(v) => v,
                        None => args_left.next().unwrap_or_else(|| {
                            if k == b"--charset" { output::style::missing_charset() }
                            fail(&[b"Missing argument to ", k, b"\n"])
                        }),
                    };
                    match k {
                        b"--sort" => {
                            let Some(i) = SORTS.split(|c| *c == b',').position(|n| n.eq_ignore_ascii_case(v)) else {
                                let _ = sys::write_all(2, &[b"tree: Sort type '", v, b"' not valid, should be one of: "].concat());
                                let _ = sys::write_all(1, &[SORTS, b"\n"].concat());
                                cli::exit(1)
                            };
                            o.sort = [Sort::Name, Sort::Version, Sort::Size, Sort::Mtime, Sort::Ctime, Sort::None][i];
                        }
                        b"--filelimit" => o.limit = number(v, false).max(0) as usize,
                        b"--compress" => {
                            let n = number(v, false);
                            o.gap = n >= 0;
                            let n = n.unsigned_abs();
                            if n > 3 { o.indent = 0; }
                            o.width = 3 + o.gap as usize - if n > 3 { 0 } else { n.saturating_sub(1) as usize };
                            if o.indent != 0 { o.indent = o.width; }
                        }
                        b"--gitfile" | b"--infofile" => o.rules.push((v, k == b"--infofile")),
                        b"--charset" => o.charset = v,
                        b"--timefmt" => { o.date = true; o.timefmt = Some(v); }
                        b"--hintro" => o.intro = Some(v),
                        b"--houtro" => o.outro = Some(v),
                        b"--scheme" => if v.contains(&b':') { o.scheme = v; },
                        b"--authority" => o.authority = Some(v),
                        _ => unreachable!(),
                    }
                } else {
                    match a {
                        b"--help" => { let _ = sys::write_all(1, USAGE); let _ = sys::write_all(1, HELP); cli::exit(0); }
                        b"--version" => o.version = true,
                        b"--opt-toggle" => toggle = true,
                        b"--ignore-case" => set(&mut o.nocase),
                        b"--matchdirs" => set(&mut o.match_dirs),
                        b"--gitignore" => set(&mut o.git),
                        b"--info" => set(&mut o.info),
                        b"--prune" => set(&mut o.prune),
                        b"--condense" => set(&mut o.condense),
                        b"--metafirst" => set(&mut o.meta_first),
                        b"--noreport" => set(&mut o.no_report),
                        b"--si" => { set(&mut o.si); o.human = o.si; o.size = o.si; }
                        b"--du" => { set(&mut o.du); o.size = o.du; }
                        b"--inodes" => set(&mut o.inodes),
                        b"--device" => set(&mut o.device),
                        b"--acl" => { set(&mut o.acl); o.prot |= o.acl; }
                        b"--selinux" => set(&mut o.selinux),
                        b"--dirsfirst" => o.first = 1,
                        b"--filesfirst" => o.first = -1,
                        b"--nolinks" => set(&mut o.no_links),
                        b"--hyperlink" => set(&mut o.hyperlink),
                        b"--fromfile" => o.input = Input::Paths,
                        b"--fromtabfile" => o.input = Input::Tabs,
                        b"--fflinks" => set(&mut o.ff_links),
                        _ => invalid(a, false),
                    }
                }
                continue;
            }
            let mut rest = &a[1..];
            while let Some((&c, tail)) = rest.split_first() {
                rest = tail;
                match c {
                    b'L' | b'P' | b'I' | b'H' | b'T' | b'o' => {
                        let n = if c == b'L' { rest.iter().take_while(|c| c.is_ascii_digit()).count() } else { 0 };
                        let v = if n > 0 { let v = &rest[..n]; rest = &rest[n..]; v } else {
                            args_left.next().unwrap_or_else(|| fail(&[b"Missing argument to -", &[c], b" option.\n"]))
                        };
                        match c {
                            b'L' => {
                                let depth = number(v, true);
                                if depth < 1 { fail(&[b"Invalid level, must be greater than 0.\n"]); }
                                o.depth = depth as usize;
                            }
                            b'P' => o.include.push(v),
                            b'I' => o.exclude.push(v),
                            b'H' => {
                                o.relative |= v.starts_with(b"-");
                                o.href = v.strip_prefix(b"-").unwrap_or(v);
                                o.format = Format::Html;
                            }
                            b'T' => o.title = v,
                            _ => o.output = Some(v),
                        }
                    }
                    b'a' => set(&mut o.all),
                    b'd' => set(&mut o.dirs),
                    b'l' => set(&mut o.follow),
                    b'f' => set(&mut o.full),
                    b'x' => set(&mut o.xdev),
                    b'R' => set(&mut rerun),
                    b'q' => set(&mut o.question),
                    b'N' => set(&mut o.raw),
                    b'Q' => set(&mut o.quote),
                    b'p' => set(&mut o.prot),
                    b'u' => set(&mut o.user),
                    b'g' => set(&mut o.group),
                    b's' => set(&mut o.size),
                    b'h' => { set(&mut o.human); o.size = o.human; }
                    b'D' => set(&mut o.date),
                    b'F' => set(&mut o.classify),
                    b'v' => o.sort = Sort::Version,
                    b't' => o.sort = Sort::Mtime,
                    b'c' => { o.sort = Sort::Ctime; o.changed = true; }
                    b'U' => o.sort = Sort::None,
                    b'r' => set(&mut o.reverse),
                    b'i' => { o.compact = true; o.indent = if toggle && o.indent == 0 { o.width } else { 0 }; }
                    b'A' => set(&mut o.ansi),
                    b'S' => o.charset = b"IBM437",
                    b'n' => set(&mut no_color),
                    b'C' => set(&mut force),
                    b'X' => o.format = Format::Xml,
                    b'J' => o.format = Format::Json,
                    _ => invalid(&[c], true),
                }
            }
        }
        o.rerun = rerun && o.depth != usize::MAX;
        if o.roots.is_empty() { o.roots.push(b"."); }
        o.compact |= o.indent == 0;
        o.prune &= !o.dirs;
        let has = |k: &[u8]| rt::getenv(k).is_some();
        o.tty = o.output.is_none() && unsafe { sys::isatty(o.fd) != 0 };
        let colors = rt::getenv(b"TREE_COLORS").or_else(|| rt::getenv(b"LS_COLORS")).is_some_and(|s| !s.is_empty());
        o.color = if o.format == Format::Html { force } else { o.format == Format::Text && has(b"TERM") &&
            (force || !no_color && rt::getenv(b"NO_COLOR").is_none_or(|s| s.is_empty()) &&
                (has(b"CLICOLOR_FORCE") || o.tty && (colors || has(b"CLICOLOR")))) };
        o
    }
    pub fn eager(&self) -> bool { self.match_dirs || self.du || self.prune || self.condense || self.input != Input::Disk }
    pub fn metadata(&self) -> bool {
        self.prot || self.acl || self.size || self.user || self.group || self.date || self.inodes || self.device || self.selinux
    }
}

const USAGE: &[u8] = b"usage: tree [-acdfghilnpqrstuvxACDFJQNSUX] [-L level [-R]] [-H [-]baseHREF]
	[-T title] [-o filename] [-P pattern] [-I pattern] [--gitignore]
	[--gitfile[=]file] [--matchdirs] [--metafirst] [--ignore-case]
	[--nolinks] [--hintro[=]file] [--houtro[=]file] [--inodes] [--device]
	[--sort[=]name] [--dirsfirst] [--filesfirst] [--filelimit[=]#] [--si]
	[--du] [--prune] [--charset[=]X] [--timefmt[=]format] [--fromfile]
	[--fromtabfile] [--fflinks] [--info] [--infofile[=]file] [--noreport]
	[--hyperlink] [--scheme[=]schema] [--authority[=]host] [--opt-toggle]
	[--compress[=]#] [--condense] [--version] [--help] [--acl] [--selinux]
	[--] [directory ...]
";
const HELP: &[u8] = b"  ------- Listing options -------
  -a            All files are listed.
  -d            List directories only.
  -l            Follow symbolic links like directories.
  -f            Print the full path prefix for each file.
  -x            Stay on current filesystem only.
  -L level      Descend only level directories deep.
  -R            Rerun tree when max dir level reached.
  -P pattern    List only those files that match the pattern given.
  -I pattern    Do not list files that match the given pattern.
  --gitignore   Filter by using .gitignore files.
  --gitfile X   Explicitly read a gitignore file.
  --ignore-case Ignore case when pattern matching.
  --matchdirs   Include directory names in -P pattern matching.
  --metafirst   Print meta-data at the beginning of each line.
  --prune       Prune empty directories from the output.
  --info        Print information about files found in .info files.
  --infofile X  Explicitly read info file.
  --noreport    Turn off file/directory count at end of tree listing.
  --charset X   Use charset X for terminal/HTML and indentation line output.
  --filelimit # Do not descend dirs with more than # files in them.
  --condense    Condense directory singletons to a single line of output.
  -o filename   Output to file instead of stdout.
  ------- File options -------
  -q            Print non-printable characters as '?'.
  -N            Print non-printable characters as is.
  -Q            Quote filenames with double quotes.
  -p            Print the protections for each file.
  -u            Displays file owner or UID number.
  -g            Displays file group owner or GID number.
  -s            Print the size in bytes of each file.
  -h            Print the size in a more human readable way.
  --si          Like -h, but use in SI units (powers of 1000).
  --du          Compute size of directories by their contents.
  -D            Print the date of last modification or (-c) status change.
  --timefmt fmt Print and format time according to the format fmt.
  -F            Appends '/', '=', '*', '@', '|' or '>' as per ls -F.
  --inodes      Print inode number of each file.
  --device      Print device ID number to which each file belongs.
  --acl         Print permissions with a + if an ACL is present.
  --selinux     Print the selinux security label if present.
  ------- Sorting options -------
  -v            Sort files alphanumerically by version.
  -t            Sort files by last modification time.
  -c            Sort files by last status change time.
  -U            Leave files unsorted.
  -r            Reverse the order of the sort.
  --dirsfirst   List directories before files (-U disables).
  --filesfirst  List files before directories (-U disables).
  --sort X      Select sort: name,version,size,mtime,ctime,none.
  ------- Graphics options -------
  -i            Don't print indentation lines.
  -A            Print ANSI lines graphic indentation lines.
  -S            Print with CP437 (console) graphics indentation lines.
  -n            Turn colorization off always (-C overrides).
  -C            Turn colorization on always.
  --compress #  Compress indentation lines.
  ------- XML/HTML/JSON/HYPERLINK options -------
  -X            Prints out an XML representation of the tree.
  -J            Prints out an JSON representation of the tree.
  -H baseHREF   Prints out HTML format with baseHREF as top directory.
  -T string     Replace the default HTML title and H1 header with string.
  --nolinks     Turn off hyperlinks in HTML output.
  --hintro X    Use file X as the HTML intro.
  --houtro X    Use file X as the HTML outro.
  --hyperlink   Turn on OSC 8 terminal hyperlinks.
  --scheme X    Set OSC 8 hyperlink scheme, default file://
  --authority X Set OSC 8 hyperlink authority/hostname.
  ------- Input options -------
  --fromfile    Reads paths from files (.=stdin)
  --fromtabfile Reads trees from tab indented files (.=stdin)
  --fflinks     Process link information when using --fromfile.
  ------- Miscellaneous options -------
  --opt-toggle  Enable option toggling.
  --version     Print version and exit.
  --help        Print usage and this help message and exit.
  --            Options processing terminator.
";
