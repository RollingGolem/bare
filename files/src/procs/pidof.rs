// procps pidof matches the executable and the unjoined argument vector.
use super::*;

const HELP: &[u8] = b"
Usage:
 pidof [options] [program [...]]

Options:
 -s, --single-shot         return one PID only
 -c, --check-root          omit processes with different root
 -q,                       quiet mode, only set the exit code
 -w, --with-workers        show kernel workers too
 -x                        also find shells running the named scripts
 -o, --omit-pid <PID,...>  omit processes with PID
 -t, --lightweight         list threads too
 -S, --separator SEP       use SEP as separator put between PIDs
 -h, --help     display this help and exit
 -V, --version  output version information and exit

For more details see pidof(1).
";
const LONG: &[Long] = &[
    flag("check-root", b'c'), flag("single-shot", b's'), Long("omit-pid", b'o' as u32, 1),
    Long("separator", b'S' as u32, 1), flag("quiet", b'q'), flag("with-workers", b'w'),
    flag("lightweight", b't'), flag("help", b'h'), flag("version", b'V'),
];
fn usage() -> ! { let _ = sys::write_all(2, HELP); cli::exit(1) }
fn omit(arg: &[u8], ids: &mut Vec<u32>) {
    for s in arg.split(|c| b",;:".contains(c)).filter(|p| !p.is_empty()) {
        if s == b"%PPID" { ids.push(unsafe { rt::call(110, 0, 0, 0, 0, 0, 0) } as u32); continue; }
        let t = s.trim_ascii_start();
        let digits = if matches!(t.first(), Some(b'+' | b'-')) { &t[1..] } else { t };
        if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) {
            let v = digits.iter().try_fold(0u64, |n, c| n.checked_mul(10)?.checked_add((c - b'0') as u64));
            ids.push(v.map(|n| if t.starts_with(b"-") { n.wrapping_neg() } else { n }).unwrap_or(u64::MAX) as u32);
        } else { say(&[b"illegal omit pid value (", s, b")!\n"]); }
    }
}

pub(super) fn run(args: Args) -> i32 {
    let mut opts = Options::new(args, b"oS", b"", LONG, usage);
    let (mut single, mut quiet, mut workers, mut threads, mut scripts) = (false, false, false, false, false);
    let (mut root, mut ignored, mut sep) = (None, Vec::new(), &b" "[..]);
    while let Some((c, arg)) = opts.next() {
        match c as u8 {
            b's' => single = true,
            b'q' => quiet = true,
            b'w' => workers = true,
            b't' => threads = true,
            b'x' => scripts = true,
            b'c' => if unsafe { sys::geteuid() } == 0 { root = Some(bare::path::readlink(b"/proc/self/root").unwrap_or_default()); },
            b'S' => sep = arg.unwrap(),
            b'o' => omit(arg.unwrap(), &mut ignored),
            b'm' | b'n' => (),
            b'h' => { cli::write(HELP); return 0; }
            b'V' => return version(),
            b'?' => usage(),
            _ => opts.invalid(c),
        }
    }
    let mut names: Vec<_> = opts.free.into_iter().filter(|s| !s.is_empty()).map(|s| (s, cli::base(s), Vec::new())).collect();
    if names.is_empty() { return 1; }
    ignored.sort_unstable();
    let limit = if scripts { 2 * ARG_MAX } else { ARG_MAX };
    let mut line = Buf::new(limit);
    let mut comm = Buf::new(256);
    let mut exe = Vec::new();
    let mut found = false;
    visit(&processes(), threads, |p| {
        if !ignored.is_empty() && ignored.binary_search(&p.tid).is_ok() { return true; }
        if let Some(ref r) = root {
            read_link(&mut exe, p.path(b"root"));
            if exe != *r { return true; }
        }
        let raw = p.read_limit(b"cmdline", &mut line, limit).map_or(&[][..], |s| s.as_slice());
        let mut argv = raw.split(|&c| c == 0 || c == b'\n');
        let first = argv.next().unwrap_or_default();
        let arg = first.strip_prefix(b"-").unwrap_or(first);
        let base = cli::base(arg);
        let by_name = workers || arg.contains(&b' ');
        let cmd = if scripts || by_name { p.comm(&mut comm).unwrap_or_default() } else { &[] };
        let script = if scripts { argv.next().filter(|s| cli::base(s).starts_with(cmd)) } else { None };
        read_link(&mut exe, p.path(b"exe"));
        let bin = cli::base(&exe);
        for (name, leaf, hits) in &mut names {
            if *name == arg || *name == base || *leaf == arg || *name == bin || *name == exe ||
                by_name && *name == cmd || script.is_some_and(|s| *name == s || *name == cli::base(s) || *leaf == s) {
                found = true;
                if quiet { return false; }
                if single { hits.clear(); }
                hits.push(p.tid);
            }
        }
        true
    });
    if found && !quiet {
        let mut out = cli::Out::new();
        let mut between = &[][..];
        for (_, _, hits) in names {
            for pid in hits.into_iter().rev() {
                out.put(between);
                out.put(decimal(pid as u64, &mut [0; 20]));
                between = sep;
            }
        }
        out.put(b"\n");
        out.flush();
    }
    !found as i32
}
