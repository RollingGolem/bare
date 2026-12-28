use crate::*;
use alloc::collections::BTreeMap;
use bare::{cli::{Long, Options, Out}, ids::Names, time};

mod format;
pub(super) mod fs;
use format::{Field, Part};
use fs::{File, Fs};

const HELP: &[u8] = br"Usage: stat [OPTION]... FILE...
Show file or file system metadata. FILE - denotes standard input.

  -L, --dereference       follow symbolic links
  -f, --file-system       show file system information
  -c, --format=FORMAT     use FORMAT for each file followed by a newline
      --printf=FORMAT     interpret backslash escapes, omit the final newline
  -t, --terse             use a compact single line per file
      --cached=MODE       default, always or never

File fields:
  %n name  %N quoted name and link target  %F type  %m mount point
  %a octal permissions  %A symbolic permissions  %f raw mode in hex
  %d %D device (decimal, hex)  %Hd %Ld major, minor  %i inode  %h links
  %r %R device type  %Hr %Lr major, minor  %t %T major, minor in hex
  %u %U user ID and name  %g %G group ID and name  %C security context
  %s size  %b blocks  %B block size  %o preferred I/O size
  %w birth  %x access  %y modification  %z change  %W %X %Y %Z epoch seconds

File system fields:
  %n name  %i ID  %l name length limit  %t %T type number and name
  %s preferred I/O size  %S block size  %b total blocks  %f free  %a available
  %c total inodes  %d free inodes
";
const LONG: &[Long] = &[
    Long("dereference", b'L' as u32, 0), Long("file-system", b'f' as u32, 0),
    Long("format", b'c' as u32, 1), Long("printf", 259, 1), Long("terse", b't' as u32, 0), Long("cached", 258, 1), Long("help", 256, 0), Long("version", 257, 0),
];
const FILE: &[u8] = b"  File: %N\n  Size: %-10s\tBlocks: %-10b IO Block: %-6o %F\nDevice: %Hd,%Ld\tInode: %-11i Links: %h\nAccess: (%04a/%A)  Uid: (%5u/%8U)   Gid: (%5g/%8G)\n";
const TIMES: &[u8] = b"Access: %x\nModify: %y\nChange: %z\n Birth: %w";
const TERSE: &[u8] = b"%n %s %b %f %u %g %D %i %h %t %T %X %Y %Z %W %o";
const FS: &[u8] = b"  File: \"%n\"\n    ID: %-8i Namelen: %-7l Type: %T\nBlock size: %-10s Fundamental block size: %S\nBlocks: Total: %-10b Free: %-10f Available: %a\nInodes: Total: %-10c Free: %d";

pub fn main(args: &[&'static [u8]]) -> i32 {
    if !date::english(b"LC_MESSAGES") || !date::english(b"LC_NUMERIC") { cli::original(args); }
    let mut o = Options::new(args, b"c", b"", LONG, usage1);
    let (mut fmt, mut printf, mut filesystem, mut follow, mut terse, mut flags) = (None, false, false, false, false, 0x800);
    while let Some((c, a)) = o.next() {
        match c {
            256 => { cli::write(HELP); return 0; }
            257 => return about(),
            258 => flags = [0x800, 0x2000, 0x4800][date::choice(b"--cached", a.unwrap(), &[&[b"default"], &[b"never"], &[b"always"]])],
            259 => { fmt = a; printf = true; }
            _ => match c as u8 {
                b'c' => { fmt = a; printf = false; } b'L' => follow = true, b'f' => filesystem = true, b't' => terse = true, _ => o.invalid(c),
            },
        }
    }
    if o.free.is_empty() { say(&[b"missing operand"]); usage1(); }
    let normal = fmt.is_none() && !terse;
    let default;
    let s = if let Some(f) = fmt { f } else if filesystem {
        if terse { &b"%n %i %l %t %s %S %b %f %a %c %d"[..] } else { FS }
    } else {
        let context = unsafe { sys::access(b"/sys/fs/selinux/enforce\0".as_ptr(), 0) } == 0;
        default = match (terse, context) {
            (true, false) => TERSE.to_vec(), (true, true) => [TERSE, b" %C"].concat(),
            (false, false) => [FILE, TIMES].concat(), (false, true) => [FILE, b"Context: %C\n", TIMES].concat(),
        };
        &default
    };
    let Some((parts, text, mask)) = format::parse(s, printf, filesystem) else { cli::original(args); };
    // Only a literal %N directive enables QUOTING_STYLE. %%N and %5N leave it alone.
    let quotes = fmt.is_some() && s.windows(2).enumerate().any(|(i, p)| {
        p == b"%N" && s[..i].iter().rev().take_while(|&&c| c == b'%').count() % 2 == 0
    });
    let style = if quotes { style() } else { (Style::Literal, false) };
    let mut r = Report { normal, follow, style, names: Names::default(), mounts: None, status: 0, tmp: vec![] };
    let mut out = Out::new();
    let mut path = vec![];
    for &name in &o.free {
        let (file, disk);
        if filesystem {
            if name == b"-" { say(&[b"using '-' to denote standard input does not work in file system mode"]); r.status = 1; continue; }
            match fs::statfs(name) {
                Ok(s) => { disk = Some(s); file = None; }
                Err(e) => { r.error(b"cannot read file system information for ", name, e); continue; }
            }
        } else {
            path.clear();
            path.extend_from_slice(name);
            path.push(0);
            let stdin = name == b"-";
            match fs::statx(&path, stdin, flags | if !follow && !stdin { 0x100 } else { 0 }, mask) {
                Ok(s) => { file = Some(s); disk = None; }
                Err(e) => {
                    if stdin { say(&[b"cannot stat standard input: ", &sys::strerr(e)]); r.status = 1; }
                    else { r.error(b"cannot statx ", name, e); }
                    continue;
                }
            }
        }
        let mut start = 0;
        for part in &parts {
            match *part {
                Part::Text(end) => { out.put(&text[start..end]); start = end; }
                Part::Escape(c) => {
                    if c == 0 { say(&[b"warning: backslash at end of format"]); out.put(b"\\"); }
                    else { say(&[b"warning: unrecognized escape '\\", &[c], b"'"]); out.put(&[c]); }
                }
                Part::Invalid(s) => { out.flush(); die(1, &[&date::quoted(s), b": invalid directive"]); }
                Part::Field(f) => {
                    if f.code == b'n' { f.text(&mut out.buf, name); }
                    else if let Some(s) = &disk { filesystem_field(&mut out.buf, f, s); }
                    else { r.file_field(&mut out.buf, f, name, &path, file.as_ref().unwrap()); }
                    if out.buf.len() >= 64 << 10 { out.flush(); }
                }
            }
        }
    }
    out.flush();
    r.status
}

fn filesystem_field(out: &mut Vec<u8>, f: Field, s: &Fs) {
    let n = match f.code {
        b'a' => s.avail, b'b' => s.blocks, b'c' => s.files, b'd' => s.ffree, b'f' => s.free,
        b'i' => return f.unsigned(out, s.id.rotate_left(32), 16), b'l' => s.name_len,
        b's' => s.size, b'S' => if s.unit == 0 { s.size } else { s.unit },
        b't' => return f.unsigned(out, s.kind, 16),
        b'T' => return if let Some(n) = fs::type_name(s.kind) { f.text(out, n); } else { f.text(out, format!("UNKNOWN (0x{:x})", s.kind).as_bytes()); },
        _ => return out.push(b'?'),
    };
    if matches!(f.code, b'a' | b'b' | b'd' | b'f') { f.signed(out, n as i64); } else { f.unsigned(out, n, 10); }
}

struct Report {
    normal: bool, follow: bool, style: (Style, bool), names: Names,
    mounts: Option<BTreeMap<(u64, u64), Vec<u8>>>, status: i32, tmp: Vec<u8>,
}

impl Report {
    fn error(&mut self, what: &[u8], name: &[u8], e: i32) {
        say(&[what, &named(name), b": ", &sys::strerr(e)]);
        self.status = 1;
    }
    fn file_field(&mut self, out: &mut Vec<u8>, f: Field, name: &[u8], path: &[u8], s: &File) {
        let mode = s.mode as u32;
        let kind = mode & sys::S_IFMT;
        let dev = |d: [u32; 2]| match f.part { b'H' => d[0] as u64, b'L' => d[1] as u64, _ => fs::device(d) };
        let n = match f.code {
            b'a' => return f.unsigned(out, (mode & 0o7777) as u64, 8),
            b'A' => { self.tmp.clear(); sys::perms(mode, true, &mut self.tmp); return f.text(out, &self.tmp); }
            b'b' => s.blocks, b'B' => 512,
            b'C' => {
                let mut label = [0u8; 4096];
                let n = unsafe { rt::call(if self.follow { 191 } else { 192 }, path.as_ptr() as usize, b"security.selinux\0".as_ptr() as usize, label.as_mut_ptr() as usize, label.len(), 0, 0) };
                if n < 0 { self.error(b"failed to get security context of ", name, -n as i32); return f.text(out, b"?"); }
                let l = &label[..n as usize]; return f.text(out, l.strip_suffix(b"\0").unwrap_or(l));
            }
            b'd' => dev(s.dev), b'D' => return f.unsigned(out, dev(s.dev), 16),
            b'f' => return f.unsigned(out, mode as u64, 16),
            b'F' => return f.text(out, match kind {
                sys::S_IFREG if s.size == 0 => b"regular empty file", sys::S_IFREG => b"regular file",
                sys::S_IFDIR => b"directory", sys::S_IFIFO => b"fifo", 0o120000 => b"symbolic link", 0o140000 => b"socket",
                0o020000 => b"character special file", 0o060000 => b"block special file", _ => b"weird file",
            }),
            b'g' => s.gid as u64, b'u' => s.uid as u64,
            b'G' => return f.text(out, if self.names.named(true, s.gid) { self.names.group(s.gid) } else { b"UNKNOWN" }),
            b'U' => return f.text(out, if self.names.named(false, s.uid) { self.names.user(s.uid) } else { b"UNKNOWN" }),
            b'h' if self.normal && matches!(kind, 0o020000 | 0o060000) => {
                out.extend(format!("{:<5} Device type: {},{}", s.links, s.rdev[0], s.rdev[1]).bytes()); return;
            }
            b'h' => s.links as u64, b'i' => s.ino,
            b'm' => {
                let key = if name != b"-" { (s.mount, dev(s.dev)) } else {
                    match fs::statx(path, false, 0, 0x1000) {
                        Ok(file) => (file.mount, dev(file.dev)),
                        Err(e) => { self.error(b"failed to canonicalize ", name, e); return f.text(out, b"?"); }
                    }
                };
                let m = self.mounts.get_or_insert_with(|| {
                    let b = sys::read_file(b"/proc/self/mountinfo").unwrap_or_default();
                    fs::mounts(&b).map(|m| ((m.id, m.mounted_dev()), m.point.into_owned())).collect()
                });
                let point = m.entry(key).or_insert_with(|| fs::boundary(name, self.follow, key.1).unwrap_or_else(|| b"?".to_vec()));
                return f.text(out, point);
            }
            b'N' => {
                self.quoted(out, f, name);
                if kind == 0o120000 {
                    let mut link = [0u8; 4096];
                    let n = unsafe { rt::call(89, path.as_ptr() as usize, link.as_mut_ptr() as usize, link.len(), 0, 0, 0) }; // readlink
                    if n < 0 { self.error(b"cannot read symbolic link ", name, -n as i32); return; }
                    out.extend(b" -> ");
                    self.quoted(out, f, &link[..n as usize]);
                    if f.extra_s { out.push(b's'); }
                }
                return;
            }
            b'o' => s.blksize as u64, b'r' => dev(s.rdev), b'R' => return f.unsigned(out, dev(s.rdev), 16),
            b's' => s.size, b't' | b'T' => return f.unsigned(out, s.rdev[(f.code == b'T') as usize] as u64, 16),
            b'w'..=b'z' | b'W'..=b'Z' => {
                let t = match f.code.to_ascii_lowercase() {
                    b'w' if s.mask & 0x800 == 0 => { if f.code == b'w' { return f.text(out, b"-"); } sys::Timespec::default() }
                    b'w' => s.birth, b'x' => s.atime, b'y' => s.mtime, _ => s.ctime,
                };
                if f.code.is_ascii_uppercase() { return f.seconds(out, t); }
                self.tmp.clear();
                if let Some(tm) = time::checked_local(t.sec) { time::nstrftime(b"%Y-%m-%d %T.%N %z", &tm, &time::C, t, &mut self.tmp); }
                else { self.tmp.extend(format!("{}.{:09}", t.sec, t.nsec).bytes()); }
                return f.text(out, &self.tmp);
            }
            _ => return out.push(b'?'),
        };
        f.unsigned(out, n, 10)
    }
    fn quoted(&mut self, out: &mut Vec<u8>, f: Field, s: &[u8]) {
        let (style, maybe) = self.style;
        if style == Style::Literal { return f.text(out, s); }
        self.tmp.clear();
        if style == Style::Escape {
            for (i, part) in s.split(|c| *c == b' ').enumerate() {
                if i != 0 { self.tmp.push(b' '); }
                quote(part, style, &mut self.tmp);
            }
        } else { quote(s, style, &mut self.tmp); }
        f.text(out, if maybe && self.tmp.len() == s.len() + 2 + s.iter().filter(|c| **c == b'\\').count() { s } else { &self.tmp });
    }
}

fn style() -> (Style, bool) {
    const STYLES: &[(&[u8], Style)] = &[
        (b"literal", Style::Literal), (b"shell", Style::Shell), (b"shell-always", Style::ShellAlways),
        (b"shell-escape", Style::ShellEscape), (b"shell-escape-always", Style::ShellEscapeAlways),
        (b"c", Style::C), (b"c-maybe", Style::C), (b"escape", Style::Escape), (b"locale", Style::Locale), (b"clocale", Style::Clocale),
    ];
    if let Some(s) = rt::getenv(b"QUOTING_STYLE") {
        let mut m = STYLES.iter().filter(|(name, _)| name.starts_with(s));
        if let Some(&(name, style)) = m.next() { if s == name || m.next().is_none() { return (style, name == b"c-maybe"); } }
        say(&[b"ignoring invalid value of environment variable QUOTING_STYLE: ", &date::quoted(s)]);
    }
    (Style::ShellEscapeAlways, false)
}
