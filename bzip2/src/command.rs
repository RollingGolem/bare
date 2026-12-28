use super::*;
use bare::{cli, fs};

type Arg = &'static [u8];
const RECOVER: &[u8] = b"\nYou can use the `bzip2recover' program to attempt to recover\ndata from undamaged sections of corrupted files.\n\n";
const TRAILING: &[u8] = b"trailing garbage after EOF ignored\n";

struct Options {
    names: Vec<Arg>, level: u8, test: bool, verbose: usize, quiet: bool,
}

pub fn main(args: &[Arg]) -> i32 {
    let tool = cli::base(args[0]);
    cli::set_name(tool);
    let Some(o) = parse(args, tool) else { cli::original(args) };
    o.run()
}

fn parse(args: &[Arg], tool: Arg) -> Option<Options> {
    if rt::getenv(b"BZIP2").is_some() || rt::getenv(b"BZIP").is_some() { return None; }
    let mut o = Options { names: Vec::new(), level: 9, test: false, verbose: 0, quiet: false };
    let mut action = if tool == b"bzip2" { b'z' } else { b'd' };
    let (mut stdout, mut force, mut small) = (false, false, false);
    let tail = &args[1..];
    let end = tail.iter().position(|&s| s == b"--").unwrap_or(tail.len());
    // bzip2 applies all short options first, then all long ones.
    for long in [false, true] {
        for &s in &tail[..end] {
            if !s.starts_with(b"-") {
                if !long { o.names.push(s); }
                continue;
            }
            if long != s.starts_with(b"--") { continue; }
            let flags: Arg = match s {
                b"--decompress" => b"d", b"--compress" => b"z", b"--test" => b"t",
                b"--stdout" => b"c", b"--keep" => b"k", b"--force" => b"f",
                b"--small" => b"s", b"--verbose" => b"v", b"--quiet" => b"q",
                b"--fast" => b"1", b"--best" => b"9", _ if long => return None,
                _ => &s[1..],
            };
            for &f in flags {
                match f {
                    b'd' | b'z' | b't' => action = f,
                    b'c' => stdout = true, b'f' => force = true, b's' => small = true,
                    b'q' => o.quiet = true, b'v' => o.verbose += 1,
                    b'1'..=b'9' => o.level = f - b'0', b'k' => (), _ => return None,
                }
            }
        }
    }
    o.names.extend(tail.get(end + 1..).unwrap_or_default().iter().copied().filter(|&s| s != b"--"));
    let stdin = o.names.is_empty();
    stdout |= tool == b"bzcat" && !stdin;
    o.test = action == b't';
    if o.test && stdout { cli::die(1, &[b"-c and -t cannot be used together."]); }
    if !stdin && !stdout && !o.test { return None; }
    if action == b'z' {
        if o.verbose > 0 || unsafe { sys::isatty(1) } != 0 { return None; }
        if small { o.level = o.level.min(2); }
    } else {
        if force && !o.test || small { return None; }
        o.level = 0;
    }
    if stdin && unsafe { sys::isatty(0) } != 0 || o.names.iter().any(|s| s.len() > 1000) { return None; }
    let output = sys::do_fstat(1)?;
    if stdin {
        let st = sys::do_fstat(0)?;
        if fs::kind(&st) == sys::S_IFREG && fs::id(&st) == fs::id(&output) { return None; }
    } else if fs::kind(&output) == sys::S_IFREG && !o.test {
        for name in &o.names {
            if sys::do_stat(name, true).is_some_and(|st| fs::id(&st) == fs::id(&output)) { return None; }
        }
    }
    Some(o)
}

impl Options {
    fn run(&self) -> i32 {
        let width = self.names.iter().map(|s| s.len()).max().unwrap_or(0).max(7);
        let stdin = self.names.is_empty();
        let mut status = 0;
        let mut decoder = decode::Decoder::default();
        let mut reason = if stdin { 25 } else { 0 };
        let mut names = self.names.iter().copied();
        for left in (0..self.names.len().max(1)).rev() {
            let name = names.next().unwrap_or(b"(stdin)");
            let file;
            let fd = if stdin { 0 } else {
                match fs::open(fs::CWD, name, sys::O_RDONLY, 0) {
                    Ok(f) if f.stat().is_ok_and(|st| fs::kind(&st) == sys::S_IFDIR) => {
                        cli::say(&[b"Input file ", name, b" is a directory."]);
                        status = status.max(1);
                        continue;
                    }
                    Ok(f) => { file = f; file.0 }
                    Err(e) => {
                        reason = e;
                        let what: Arg = if self.test { b"Can't open input " } else { b"Can't open input file " };
                        cli::say(&[what, name, b": ", &sys::strerr(e), b"."]);
                        status = status.max(1);
                        continue;
                    }
                }
            };
            if self.level != 0 {
                if let Some(suffix) = [b".bz2".as_slice(), b".bz", b".tbz2", b".tbz"].iter().find(|&&s| name.ends_with(s)) {
                    if !self.quiet { cli::say(&[b"Input file ", name, b" already has ", suffix, b" suffix."]); }
                    status = status.max(1);
                    continue;
                }
                if let Err(e) = encode::compress(Input { fd, range: None }, self.level) { return self.fatal(name, e, reason, left); }
                continue;
            }
            if self.verbose > 0 { note(&[&b"  "[..], name, b":", &vec![b' '; width + 1 - name.len()]].concat()); }
            let r = decoder.streams(Input { fd, range: None }, self.verbose, usize::MAX, &mut |_, b| {
                if self.test { Ok(()) } else { sys::write_all(1, b).map_err(Io) }
            });
            match r {
                Ok(_) => { if self.verbose >= 2 { note(b"\n    "); } }
                Err(e @ (Magic | Trailing | Short | Data)) if self.test => {
                    if self.verbose == 0 { note(&[cli::name(), b": ", name, b": "].concat()); }
                    note(match e {
                        Magic => b"bad magic number (file not created by bzip2)\n",
                        Short => b"file ends unexpectedly\n", Data => b"data integrity (CRC) error in data\n",
                        _ if self.quiet => b"", _ => TRAILING,
                    });
                    if e != Trailing { status = 2; continue; }
                }
                Err(Trailing) => if !self.quiet {
                    note(&[&b"\n"[..], cli::name(), b": ", name, b": ", TRAILING].concat());
                }
                Err(Magic) => {
                    if self.verbose > 0 { note(b"not a bzip2 file.\n"); }
                    else { cli::say(&[name, b" is not a bzip2 file."]); }
                    status = 2;
                    continue;
                }
                Err(e) => return self.fatal(name, e, reason, left),
            }
            if self.verbose > 0 { note(if self.test { b"ok\n" } else { b"done\n" }); }
        }
        if self.test && status == 2 && !self.quiet { note(RECOVER); }
        status
    }
    fn fatal(&self, name: Arg, e: Error, reason: i32, left: usize) -> i32 {
        let io = matches!(e, Io(_));
        if e != Short || !self.quiet {
            note(b"\n");
            match e {
                Short => {
                    cli::say(&[b"Compressed file ends unexpectedly;\n\tperhaps it is corrupted?  *Possible* reason follows."]);
                    cli::say(&[&sys::strerr(reason)]);
                }
                Io(n) => {
                    cli::say(&[b"I/O or other error, bailing out.  Possible reason follows."]);
                    cli::say(&[&sys::strerr(n)]);
                }
                _ => cli::say(&[b"Data integrity error when decompressing."]),
            }
        }
        if !self.quiet {
            note(&[&b"\tInput file = "[..], name, b", output file = (stdout)\n"].concat());
            if !io {
                note(b"\nIt is possible that the compressed file(s) have become corrupted.\nYou can use the -tvv option to test integrity of such files.\n");
                note(RECOVER);
            }
            if left != 0 {
                cli::say(&[b"WARNING: some files have not been processed:"]);
                cli::say(&[format!("   {} specified on command line, {left} not processed yet.\n", self.names.len()).as_bytes()]);
            }
        }
        if io { 1 } else { 2 }
    }
}
