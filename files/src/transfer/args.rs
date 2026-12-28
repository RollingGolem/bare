use super::*;
use bare::cli::{Long, Options};

#[derive(Clone, Copy, PartialEq)]
pub enum Tool { Cp, Mv, Install }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Backup { #[default] Off, Simple, Existing, Numbered }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Update { #[default] All, Skip, Fail, Older }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Follow { #[default] Always, Args, Never }
#[derive(Clone, Copy, PartialEq, Default)]
pub enum When { #[default] Auto, Always, Never }

pub const MODE: u8 = 1;
pub const TIMES: u8 = 2;
pub const OWNER: u8 = 4;
pub const LINKS: u8 = 8;
pub const CONTEXT: u8 = 16;
pub const XATTR: u8 = 32;
const ALL: u8 = MODE | TIMES | OWNER | LINKS | CONTEXT | XATTR;
pub type Arg = &'static [u8];
#[derive(Default)]
pub struct Flags {
    pub mv: bool, pub install: bool, pub verbose: bool, pub debug: bool,
    pub force: bool, pub ask: bool, pub update: Update, pub remove: bool,
    pub backup: Backup, pub suffix: Arg, pub no_copy: bool, pub exchange: bool, pub invalid_backup: bool,
    pub target: Option<Arg>, pub direct: bool, pub parents: bool, pub strip_slashes: bool,
    pub recurse: bool, pub one_fs: bool, pub follow: Follow, pub hard: bool, pub symbolic: bool,
    pub keep: u8, pub archive: bool, pub no_mode: bool, pub require_xattr: bool, pub attrs_only: bool,
    pub reflink: When, pub sparse: When, pub dirs: bool, pub leading: bool, pub compare: bool,
    pub mode: u32, pub mode_bits: u32, pub uid: Option<u32>, pub gid: Option<u32>,
}
impl Flags {
    pub fn has(&self, mask: u8) -> bool { self.keep & mask != 0 }
    pub fn follows(&self, top: bool) -> bool { self.follow == Follow::Always || top && self.follow == Follow::Args }
    pub fn source(&self, p: Arg) -> Arg { if self.strip_slashes { trim(p) } else { p } }
}

const fn l(c: u8) -> u32 { c as u32 }
const HELP: u32 = 256;
const VERSION: u32 = 257;
const DEBUG: u32 = 258;
const STRIP_SLASHES: u32 = 259;
const HANDOFF: u32 = 260;
const EXCH: u32 = 261;
const NO_COPY: u32 = 262;
const ATTRS: u32 = 263;
const NO_PRESERVE: u32 = 264;
const PARENTS: u32 = 265;
const REFLINK: u32 = 266;
const REMOVE: u32 = 267;
const SPARSE: u32 = 268;
const BACKUPS: &[&[u8]] = &[b"none,off", b"simple,never", b"existing,nil", b"numbered,t"];
const ATTRIBUTES: &[&[u8]] = &[b"mode", b"timestamps", b"ownership", b"links", b"context", b"xattr", b"all"];

fn bad(m: &[&[u8]]) -> ! { say(m); usage1() }
fn choice(name: &[u8], arg: &[u8], list: &[&[u8]]) -> usize {
    let mut found = None;
    let mut ambiguous = false;
    for (i, item) in list.iter().enumerate() {
        for s in item.split(|c| *c == b',') {
            if s == arg { return i; }
            if s.starts_with(arg) { ambiguous |= found.is_some_and(|j| j != i); found = Some(i); }
        }
    }
    if let Some(i) = found.filter(|_| !ambiguous) { return i; }
    say(&[if ambiguous { b"ambiguous" } else { b"invalid" }, b" argument ", &cli::quote(arg), b" for ", &cli::quote(name)]);
    let mut m = b"Valid arguments are:\n".to_vec();
    for item in list {
        for (k, s) in item.split(|c| *c == b',').enumerate() {
            m.extend_from_slice(if k == 0 { b"  - " } else { b", " });
            m.extend(cli::quote(s));
        }
        m.push(b'\n');
    }
    let _ = sys::write_all(2, &m);
    usage1()
}

pub fn parse(args: &[Arg], tool: Tool) -> (Flags, Vec<Arg>, Option<Arg>) {
    let mut f = Flags { mv: tool == Tool::Mv, install: tool == Tool::Install, remove: tool == Tool::Install, mode: 0o755, mode_bits: 0o7777, ..Default::default() };
    let mut long = Vec::with_capacity(32);
    long.extend([Long("backup", l(b'b'), 2), Long("debug", DEBUG, 0)]);
    if !f.install { long.extend([Long("force", l(b'f'), 0), Long("interactive", l(b'i'), 0), Long("no-clobber", l(b'n'), 0)]); }
    let allowed: &[u8] = match tool {
        Tool::Cp => {
            long.extend([Long("archive", l(b'a'), 0), Long("attributes-only", ATTRS, 0), Long("copy-contents", HANDOFF, 0),
                Long("dereference", l(b'L'), 0), Long("no-dereference", l(b'P'), 0), Long("keep-directory-symlink", HANDOFF, 0),
                Long("link", l(b'l'), 0), Long("parents", PARENTS, 0), Long("preserve", l(b'p'), 2), Long("no-preserve", NO_PRESERVE, 1),
                Long("recursive", l(b'R'), 0), Long("remove-destination", REMOVE, 0), Long("reflink", REFLINK, 2), Long("sparse", SPARSE, 1),
                Long("one-file-system", l(b'x'), 0)]);
            b"abdfiHLPlnprRsStTuvxZ"
        }
        Tool::Mv => { long.extend([Long("exchange", EXCH, 0), Long("no-copy", NO_COPY, 0)]); b"bfinStTuvZ" }
        Tool::Install => {
            long.extend([Long("compare", l(b'C'), 0), Long("directory", l(b'd'), 0), Long("group", l(b'g'), 1),
                Long("mode", l(b'm'), 1), Long("owner", l(b'o'), 1), Long("preserve-timestamps", l(b'p'), 0),
                Long("strip", l(b's'), 0), Long("strip-program", HANDOFF, 1), Long("preserve-context", HANDOFF, 0)]);
            b"bcCdDgmopsStTvZ"
        }
    };
    if !f.install { long.extend([Long("strip-trailing-slashes", STRIP_SLASHES, 0), Long("update", l(b'u'), 2)]); }
    long.extend([Long("suffix", l(b'S'), 1), Long("target-directory", l(b't'), 1), Long("no-target-directory", l(b'T'), 0),
        Long("verbose", l(b'v'), 0), Long("context", l(b'Z'), if f.mv { 0 } else { 2 }), Long("help", HELP, 0), Long("version", VERSION, 0)]);
    if tool == Tool::Cp { long.push(Long("symbolic-link", l(b's'), 0)); }
    let mut opts = Options::new(args, if f.install { b"gmoSt" } else { b"St" }, b"", &long, usage1);
    let (mut backup, mut control, mut suffix, mut no_clobber, mut follow, mut mode) = (false, None, None, false, None, None);
    while let Some((code, a)) = opts.next() {
        let arg = a.unwrap_or_default();
        match code {
            HELP => { help(tool); cli::exit(0); }
            VERSION => cli::exit(crate::about()),
            HANDOFF => cli::original(args),
            DEBUG => { f.debug = true; f.verbose = true; }
            STRIP_SLASHES => f.strip_slashes = true,
            EXCH => f.exchange = true,
            NO_COPY => f.no_copy = true,
            ATTRS => f.attrs_only = true,
            PARENTS => f.parents = true,
            REMOVE => f.remove = true,
            REFLINK => f.reflink = [When::Auto, When::Always, When::Never][choice(b"--reflink", a.unwrap_or(b"always"), &[b"auto", b"always", b"never"])],
            SPARSE => f.sparse = [When::Never, When::Auto, When::Always][choice(b"--sparse", arg, &[b"never", b"auto", b"always"])],
            _ if code == NO_PRESERVE || code == l(b'p') && a.is_some() => {
                let on = code != NO_PRESERVE;
                for s in arg.split(|c| *c == b',') {
                    let i = choice(if on { b"--preserve" } else { b"--no-preserve" }, s, ATTRIBUTES);
                    let bit = if i == 6 { ALL } else { 1 << i };
                    if bit == CONTEXT && on { cli::original(args); }
                    if bit == XATTR { f.require_xattr = on; }
                    if bit & MODE != 0 { f.no_mode = !on; }
                    if on { f.keep |= bit; } else { f.keep &= !bit; }
                }
            }
            _ if !allowed.contains(&(code as u8)) => opts.invalid(code),
            _ => match code as u8 {
                b'v' => f.verbose = true,
                b'b' => { backup = true; if a.is_some() { control = a; } }
                b'S' => { backup = true; suffix = a; }
                b't' => { if f.target.is_some() { die(1, &[b"multiple target directories specified"]); } f.target = a; }
                b'T' => f.direct = true,
                b'f' => { f.force = true; if f.mv { no_clobber = false; f.ask = false; } }
                b'i' => { f.ask = true; no_clobber = false; if f.mv { f.force = false; } }
                b'n' => { no_clobber = true; f.ask = false; }
                b'u' => f.update = [Update::All, Update::Skip, Update::Fail, Update::Older][choice(b"--update", a.unwrap_or(b"older"), &[b"all", b"none", b"none-fail", b"older"])],
                b'a' => { f.recurse = true; f.archive = true; f.keep = ALL; follow = Some(Follow::Never); }
                b'd' if f.install => f.dirs = true,
                b'd' => { follow = Some(Follow::Never); f.keep |= LINKS; }
                b'p' => f.keep |= if f.install { TIMES } else { MODE | OWNER | TIMES },
                b'P' => follow = Some(Follow::Never),
                b'H' => follow = Some(Follow::Args),
                b'L' => follow = Some(Follow::Always),
                b'R' | b'r' => f.recurse = true,
                b'l' => f.hard = true,
                b's' if !f.install => f.symbolic = true,
                b'x' => f.one_fs = true,
                b'C' => f.compare = true,
                b'c' => {}
                b'D' => f.leading = true,
                b'm' => mode = a,
                b'o' | b'g' => {
                    if !arg.iter().all(u8::is_ascii_digit) || arg.starts_with(b"0") { cli::original(args); }
                    let Some(n) = core::str::from_utf8(arg).ok().and_then(|v| v.parse::<u32>().ok()) else { cli::original(args) };
                    if code == l(b'o') && n == unsafe { sys::getuid() } { f.uid = Some(n); }
                    else if code == l(b'g') && n == unsafe { sys::getgid() } { f.gid = Some(n); }
                    else { cli::original(args); }
                }
                _ => cli::original(args),
            }
        }
    }
    f.follow = follow.unwrap_or(if f.mv || f.recurse && !f.hard { Follow::Never } else { Follow::Always });
    if no_clobber { f.update = Update::Skip; }
    if f.hard && f.symbolic { bad(&[b"cannot make both hard and symbolic links"]); }
    if f.reflink == When::Always && f.sparse != When::Auto { bad(&[b"--reflink can be used only with --sparse=auto"]); }
    if f.sparse == When::Never { f.reflink = When::Never; }
    if backup {
        f.invalid_backup = f.exchange || matches!(f.update, Update::Skip | Update::Fail);
        if f.invalid_backup && !f.mv { bad(&[b"--backup is mutually exclusive with -n or --update=none-fail"]); }
        let explicit = control.filter(|v| !v.is_empty());
        let v = explicit.or_else(|| rt::getenv(b"VERSION_CONTROL")).filter(|v| !v.is_empty()).unwrap_or(b"existing");
        f.backup = [Backup::Off, Backup::Simple, Backup::Existing, Backup::Numbered][choice(if explicit.is_some() { b"backup type" } else { b"$VERSION_CONTROL" }, v, BACKUPS)];
        f.suffix = suffix.or_else(|| rt::getenv(b"SIMPLE_BACKUP_SUFFIX")).filter(|v| !v.is_empty()).unwrap_or(b"~");
        if f.suffix.contains(&b'/') { cli::original(args); }
    }
    if f.dirs && f.target.is_some() { die(1, &[b"target directory not allowed when installing a directory"]); }
    let v = opts.free;
    if v.is_empty() { bad(&[b"missing file operand"]); }
    if !f.dirs && f.target.is_none() && v.len() == 1 { bad(&[b"missing destination file operand after ", &named(v[0])]); }
    if f.direct && f.target.is_some() { die(1, &[b"cannot combine --target-directory (-t) and --no-target-directory (-T)"]); }
    if f.direct && v.len() > 2 { bad(&[b"extra operand ", &named(v[2])]); }
    (f, v, mode)
}

// install starts at mode zero and ignores the umask, including for omitted classes.
pub fn install_mode(s: &[u8], dir: bool) -> Option<(u32, u32)> {
    let octal = |s: &[u8]| u32::from_str_radix(core::str::from_utf8(s).ok()?, 8).ok().filter(|&n| n <= 0o7777);
    if s.first()?.is_ascii_digit() {
        let mode = octal(s)?;
        return Some((mode, if s.len() < 5 { 0o1777 | mode } else { 0o7777 }));
    }
    let (mut mode, mut mask) = (0, 0);
    for part in s.split(|c| *c == b',') {
        let k = part.iter().take_while(|c| b"ugoa".contains(c)).count();
        let who = part[..k].iter().fold(if k == 0 { 0o7777 } else { 0 }, |m, c| m | match c { b'u' => 0o4700, b'g' => 0o2070, b'o' => 0o1007, _ => 0o7777 });
        let mut r = &part[k..];
        if r.is_empty() { return None; }
        while let [op @ (b'+' | b'-' | b'='), x @ ..] = r {
            let n = x.iter().take_while(|c| !b"+-=".contains(c)).count();
            let mut bits = 0;
            let numeric = k == 0 && x.first().is_some_and(u8::is_ascii_digit);
            if numeric { bits = octal(x)?; }
            else {
                for c in &x[..n] {
                    let copy = |shift: u32| (mode >> shift & 7) * 0o111;
                    bits |= match c { b'r' => 0o444, b'w' => 0o222, b'x' => 0o111, b'X' => if dir || mode & 0o111 != 0 { 0o111 } else { 0 },
                        b't' => 0o1000, b's' => 0o6000, b'u' if n == 1 => copy(6), b'g' if n == 1 => copy(3), b'o' if n == 1 => copy(0), _ => return None };
                }
            }
            bits &= who;
            mask |= if *op != b'=' { bits } else if numeric { who } else { who & (0o1777 | bits) };
            match op { b'+' => mode |= bits, b'-' => mode &= !bits, _ => mode = mode & !who | bits }
            r = &x[n..];
        }
        if !r.is_empty() { return None; }
    }
    Some((mode, mask))
}

fn help(tool: Tool) {
    let name = cli::name();
    cli::write(&[b"Usage: ", name, b" [OPTION]... [-T] SOURCE DEST\n  or:  ", name, b" [OPTION]... SOURCE... DIRECTORY\n  or:  ", name, b" [OPTION]... -t DIRECTORY SOURCE...\n"].concat());
    cli::write(match tool {
        Tool::Cp => b"Copy files and directories.
  -a, --archive          -dR --preserve=all
  -R, -r, --recursive    include directories and their contents
  -x, --one-file-system  stay on the source file system
      --parents          keep the source path under DIRECTORY
  -H                     follow links named on the command line
  -L, --dereference      follow all source links
  -P, --no-dereference   follow none       -d  -P --preserve=links
      --keep-directory-symlink  follow existing destination directory links
  -l, --link             hard links        -s, --symbolic-link  symbolic links
  -p                     preserve mode, ownership and timestamps
      --preserve[=LIST], --no-preserve=LIST   comma-separated attributes
                         mode, ownership, timestamps, links, context, xattr, all
      --attributes-only  leave file data alone
      --copy-contents    read special files in recursive copies
      --remove-destination  remove existing files before opening
      --reflink[=WHEN]   clone data        --sparse=WHEN  create holes
                         WHEN is auto, always or never
",
        Tool::Mv => b"Rename or move files and directories.
      --exchange         swap source and destination
      --no-copy          require a rename
",
        Tool::Install => b"  or:  install [OPTION]... -d DIRECTORY...
Copy files and set their permissions.
  -d, --directory        create directories    -D  create leading directories
  -m, --mode=MODE        set permissions (default 755)
  -o, --owner=OWNER      set owner             -g, --group=GROUP  set group
  -C, --compare          skip copying unchanged files
  -p, --preserve-timestamps  keep access and modification times
  -s, --strip            strip symbols         --strip-program=PROGRAM
      --preserve-context keep the source security context
  -c                     ignored
",
    });
    if tool != Tool::Install {
        cli::write(b"  -i, --interactive      prompt before overwriting      -f, --force
  -n, --no-clobber       skip existing files
  -u, --update[=WHEN]    replace older files (all, none, none-fail, older)
      --strip-trailing-slashes  drop trailing slashes from SOURCE
");
    }
    cli::write(b"  -b, --backup[=CONTROL] none, simple, numbered or existing
  -S, --suffix=SUFFIX    backup suffix (default ~)
  -t, --target-directory=DIR  put all sources in DIR
  -T, --no-target-directory   use DEST itself
  -v, --verbose          show each action      --debug  include details
  -Z, --context");
    if tool != Tool::Mv { cli::write(b"[=CTX]"); }
    cli::write(b"       set security context\n      --help, --version\n");
}
